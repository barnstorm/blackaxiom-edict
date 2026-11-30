//! The world: command intake, tick pipeline, reactions, queries, persistence.

use crate::domain;
use crate::module::{Batch, Module, ModuleContext, ModuleRegistry};
use crate::ops::{self, Op, COMMAND_TYPES, EMIT};
use crate::rules::Content;
use crate::state::{self, account_projection, bad, entity_projection, relationship_projection, State};
use nexus::message::{req, req_int, req_str};
use nexus::{
    cap, json, ErrorCode, Event, Frontier, Intent, NexusError, Observer, Provider, Receipt, Result, ServiceDescriptor, Status, Tick, Value,
};
use nexus::provider::{EventPage, ProjectionPage, ValidationResult};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug)]
pub struct WorldConfig {
    pub world_id: String,
    pub seed: u64,
    pub max_reaction_depth: u32,
    pub max_events_per_tick: usize,
    /// When non-empty, only these issuers may submit commands.
    pub authorised_issuers: BTreeSet<String>,
}

impl WorldConfig {
    pub fn new(world_id: &str, seed: u64) -> WorldConfig {
        WorldConfig {
            world_id: world_id.into(),
            seed,
            max_reaction_depth: 8,
            max_events_per_tick: 10_000,
            authorised_issuers: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickResult {
    pub tick: Tick,
    pub commands_executed: usize,
    pub events_committed: usize,
    pub reactions_deferred: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvanceResult {
    pub tick: Tick,
    pub steps: u64,
    /// False when the work limit stopped advancement before the target.
    pub complete: bool,
}

#[derive(Clone)]
pub struct World {
    cfg: WorldConfig,
    content: Content,
    state: State,
    journal: Vec<Event>,
    log: Vec<Intent>,
    tick_events: usize,
    modules: ModuleRegistry,
}

fn rev_string(r: u64) -> String {
    format!("r{r}")
}

impl World {
    pub fn create(cfg: WorldConfig, content: Content) -> Result<World> {
        nexus::QualifiedId::parse(&format!("edict:{}", cfg.world_id))?;
        let state = State::new(&cfg.world_id, cfg.seed);
        Ok(World { cfg, content, state, journal: Vec::new(),         log: Vec::new(), tick_events: 0, modules: ModuleRegistry::default() })
    }

    pub fn instance_id(&self) -> String {
        format!("edict:{}", self.cfg.world_id)
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn tick(&self) -> Tick {
        self.state.tick
    }

    pub fn revision(&self) -> String {
        rev_string(self.state.revision)
    }

    pub fn state_hash(&self) -> String {
        self.state.hash()
    }

    pub fn journal_hash(&self) -> String {
        json::hash(&Value::List(self.journal.iter().map(Event::to_value).collect()))
    }

    pub fn events(&self) -> &[Event] {
        &self.journal
    }

    /// Accepted commands in submission order, with resolved effective ticks, for replay.
    pub fn command_log(&self) -> &[Intent] {
        &self.log
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    // ---------------------------------------------------------------- commands

    pub fn submit_command(&mut self, intent: &Intent) -> Result<Receipt> {
        // Scheduling hints are excluded so a replayed (tick-resolved) command hashes like the original.
        let mut canonical = intent.clone();
        canonical.effective_tick = None;
        canonical.expected_revision = None;
        let hash = canonical.payload_hash();
        if let Some(st) = self.state.receipts.get(&intent.operation_id) {
            if st.payload_hash == hash {
                return Ok(st.receipt.clone());
            }
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{} reused with a different payload", intent.operation_id)));
        }
        if intent.operation_id.is_empty() {
            return Err(bad("operation_id must not be empty"));
        }
        match self.admit(intent) {
            Ok(tick) => {
                let r = Receipt::new(&intent.operation_id, Status::Queued);
                let mut logged = intent.clone();
                logged.effective_tick = Some(tick);
                logged.expected_revision = None;
                self.log.push(logged.clone());
                let seq = self.state.next_sched;
                self.state.next_sched += 1;
                self.state.scheduled.insert((tick, seq), logged);
                self.state.receipts.insert(intent.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: r.clone() });
                Ok(r)
            }
            Err(e) => {
                let r = Receipt::rejected(&intent.operation_id, &e);
                self.state.receipts.insert(intent.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: r.clone() });
                Ok(r)
            }
        }
    }

    fn admit(&self, intent: &Intent) -> Result<Tick> {
        if !self.cfg.authorised_issuers.is_empty() && !self.cfg.authorised_issuers.contains(&intent.issuer_id) {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("issuer {} is not authorised", intent.issuer_id)));
        }
        if intent.schema_version != 1 {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "unsupported command schema version"));
        }
        if !COMMAND_TYPES.contains(&intent.action_type.as_str()) && intent.action_type != EMIT {
            return Err(bad(&format!("unknown command type {:?}", intent.action_type)));
        }
        Op::parse(&intent.action_type, &intent.parameters)?;
        let tick = intent.effective_tick.unwrap_or(self.state.tick + 1);
        if tick <= self.state.tick {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("effective tick {tick} has passed (world at {})", self.state.tick)));
        }
        if let Some(r) = &intent.expected_revision {
            if *r != self.revision() {
                return Err(NexusError::new(ErrorCode::RevisionConflict, format!("expected {r}, world is at {}", self.revision())));
            }
        }
        Ok(tick)
    }

    pub fn command_status(&self, operation_id: &str) -> Result<Receipt> {
        self.state.receipts.get(operation_id).map(|s| s.receipt.clone()).ok_or_else(|| state::unknown(operation_id))
    }

    /// Cancels a command that is still queued.
    pub fn cancel_command(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        let key = self.state.scheduled.iter().find(|(_, i)| i.operation_id == operation_id).map(|(k, _)| *k);
        match key {
            Some(k) => {
                self.state.scheduled.remove(&k);
                self.log.retain(|i| i.operation_id != operation_id);
                let st = self.state.receipts.get_mut(operation_id).unwrap();
                st.receipt.status = Status::Cancelled;
                st.receipt.message = reason.to_string();
                Ok(st.receipt.clone())
            }
            None => {
                let r = self.command_status(operation_id)?;
                Err(NexusError::new(ErrorCode::InvalidTransition, format!("{operation_id} is {}", r.status.as_str())))
            }
        }
    }

    // ---------------------------------------------------------------- time

    pub fn step(&mut self) -> Result<TickResult> {
        let backup = (self.state.clone(), self.journal.len(), self.log.len());
        match self.step_inner() {
            Ok(r) => Ok(r),
            Err(e) => {
                self.state = backup.0;
                self.journal.truncate(backup.1);
                self.log.truncate(backup.2);
                Err(e)
            }
        }
    }

    pub fn advance_to(&mut self, target: Tick, work_limit: Option<u64>) -> Result<AdvanceResult> {
        if target < self.state.tick {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, "target tick is in the past"));
        }
        let mut steps = 0;
        while self.state.tick < target {
            if work_limit.map_or(false, |l| steps >= l) {
                return Ok(AdvanceResult { tick: self.state.tick, steps, complete: false });
            }
            self.step()?;
            steps += 1;
        }
        Ok(AdvanceResult { tick: self.state.tick, steps, complete: true })
    }

    fn step_inner(&mut self) -> Result<TickResult> {
        // Phase 1: clock.
        self.state.tick += 1;
        self.tick_events = 0;
        let mut queue: VecDeque<(String, u32)> = std::mem::take(&mut self.state.deferred).into_iter().map(|id| (id, 0)).collect();

        // Phase 2: maintenance (expiry, decay).
        let mut maint = domain::expire(&mut self.state);
        maint.extend(domain::decay(&mut self.state));
        if !maint.is_empty() {
            self.state.revision += 1;
            for e in self.commit(maint, &[], None, None)? {
                queue.push_back((e.event_id, 0));
            }
        }
        // Phases 2-3: due commands (scheduled work shares the same ordered queue).
        let tick = self.state.tick;
        let due: Vec<(Tick, u64)> = self.state.scheduled.range(..=(tick, u64::MAX)).map(|(k, _)| *k).collect();
        let mut executed = 0;
        for key in due {
            let intent = self.state.scheduled.remove(&key).unwrap();
            for e in self.execute(&intent)? {
                queue.push_back((e.event_id, 0));
            }
            executed += 1;
        }

        // Phase 5: module decision phase.
        for e in self.run_modules(&[], None, &mut |m, ctx| m.handle_phase(ctx, "decision"))? {
            queue.push_back((e.event_id, 0));
        }

        // Phase 8: reactions.
        let deferred = self.react(queue)?;

        // Phase 10: commit is implicit; state, journal and receipts are already consistent.
        Ok(TickResult { tick, commands_executed: executed, events_committed: self.tick_events, reactions_deferred: deferred })
    }

    fn execute(&mut self, intent: &Intent) -> Result<Vec<Event>> {
        let outcome = Op::parse(&intent.action_type, &intent.parameters)
            .and_then(|op| self.transact(&[op], &[], Some(intent.operation_id.clone()), intent.actor_ref.clone()));
        let mut receipt = Receipt::new(&intent.operation_id, Status::Completed);
        let events = match outcome {
            Ok(events) => {
                receipt.event_refs = events.iter().map(|e| e.event_id.clone()).collect();
                events
            }
            Err(e) if e.code == ErrorCode::Internal => return Err(e),
            Err(e) => {
                receipt.status = Status::Failed;
                receipt.code = Some(e.code);
                receipt.message = e.message;
                Vec::new()
            }
        };
        receipt.authority_revision = Some(self.revision());
        self.state.receipts.get_mut(&intent.operation_id).expect("receipt stored at submission").receipt = receipt;
        Ok(events)
    }

    fn transact(&mut self, ops: &[Op], causes: &[String], corr: Option<String>, actor: Option<String>) -> Result<Vec<Event>> {
        // Only multi-step commands can fail after mutating, so only they pay for a state backup.
        let needs_backup = ops.len() > 1
            || ops.iter().any(|o| matches!(o, Op::Domain { command, .. } if domain::MULTI_STEP.contains(&command.as_str())));
        let backup = needs_backup.then(|| self.state.clone());
        let mut pend = Vec::new();
        for op in ops {
            match ops::apply(&mut self.state, &self.content.resources, op) {
                Ok(p) => pend.extend(p),
                Err(e) => {
                    if let Some(b) = backup {
                        self.state = b;
                    }
                    return Err(e);
                }
            }
        }
        self.state.revision += 1;
        self.commit(pend, causes, corr, actor)
    }

    fn commit(&mut self, pend: Vec<ops::Pending>, causes: &[String], corr: Option<String>, actor: Option<String>) -> Result<Vec<Event>> {
        for c in causes {
            let n = c.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok());
            if !n.map_or(false, |n| n >= 1 && n < self.state.next_event_seq) {
                return Err(NexusError::new(ErrorCode::Internal, format!("invalid cause reference {c}")));
            }
        }
        let source = self.instance_id();
        let mut out = Vec::new();
        for p in pend {
            let seq = self.state.next_event_seq;
            self.state.next_event_seq += 1;
            let ev = Event {
                event_id: format!("event:{seq}"),
                source: source.clone(),
                sequence: seq,
                tick: self.state.tick,
                event_type: p.event_type,
                actor_id: actor.clone(),
                subject_ids: p.subjects,
                payload: p.payload,
                cause_event_ids: causes.to_vec(),
                correlation_id: corr.clone(),
                visibility: p.visibility,
                schema_version: 1,
            };
            self.journal.push(ev.clone());
            out.push(ev);
        }
        self.tick_events += out.len();
        Ok(out)
    }

    fn react(&mut self, mut queue: VecDeque<(String, u32)>) -> Result<usize> {
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        let mut deferred: Vec<String> = Vec::new();
        while let Some((eid, depth)) = queue.pop_front() {
            if self.tick_events >= self.cfg.max_events_per_tick {
                deferred.push(eid);
                deferred.extend(queue.drain(..).map(|(id, _)| id));
                break;
            }
            let seq: usize = eid.strip_prefix("event:").and_then(|n| n.parse().ok()).ok_or_else(|| internal("bad event id"))?;
            let ev = self.journal.get(seq - 1).cloned().ok_or_else(|| internal("missing event"))?;
            for ri in 0..self.content.rules.len() {
                let rule = &self.content.rules[ri];
                if rule.trigger != ev.event_type {
                    continue;
                }
                if rule.max_per_tick.map_or(false, |m| counts.get(&rule.id).copied().unwrap_or(0) >= m) {
                    continue;
                }
                let rule = rule.clone();
                let verdict = match &rule.condition {
                    None => Ok(true),
                    Some(c) => c
                        .eval(&mut self.state, Some(&ev))
                        .and_then(|v| v.as_bool().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "condition must be boolean"))),
                };
                match verdict {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        self.rule_failed(&rule.id, &ev, &e)?;
                        continue;
                    }
                }
                *counts.entry(rule.id.clone()).or_insert(0) += 1;
                let applied = rule
                    .effects
                    .iter()
                    .map(|f| f.instantiate(&mut self.state, &ev))
                    .collect::<Result<Vec<Op>>>()
                    .and_then(|ops| self.transact(&ops, &[ev.event_id.clone()], ev.correlation_id.clone(), None));
                match applied {
                    Ok(events) => {
                        for e in events {
                            if depth + 1 > self.cfg.max_reaction_depth {
                                deferred.push(e.event_id);
                            } else {
                                queue.push_back((e.event_id, depth + 1));
                            }
                        }
                    }
                    Err(e) if e.code == ErrorCode::Internal => return Err(e),
                    Err(e) => self.rule_failed(&rule.id, &ev, &e)?,
                }
            }
            if !self.modules.ordered.is_empty() && !ev.event_type.starts_with("module.") {
                let evc = ev.clone();
                let new = self.run_modules(&[ev.event_id.clone()], ev.correlation_id.clone(), &mut |m, ctx| m.handle_event(ctx, &evc))?;
                for e in new {
                    if depth + 1 > self.cfg.max_reaction_depth {
                        deferred.push(e.event_id);
                    } else {
                        queue.push_back((e.event_id, depth + 1));
                    }
                }
            }
        }
        let n = deferred.len();
        if n > 0 {
            let payload = Value::map([("deferred", (n as i64).into()), ("reason", "reaction limit".into())]);
            self.commit(
                vec![ops::Pending { event_type: "diagnostic.reactions_deferred".into(), subjects: vec![], payload, visibility: "public".into() }],
                &[],
                None,
                None,
            )?;
            self.state.deferred = deferred;
        }
        Ok(n)
    }

    fn rule_failed(&mut self, rule: &str, ev: &Event, e: &NexusError) -> Result<()> {
        let payload = Value::map([
            ("rule", rule.into()),
            ("code", e.code.as_str().into()),
            ("message", e.message.as_str().into()),
            ("event", ev.event_id.as_str().into()),
        ]);
        self.commit(
            vec![ops::Pending { event_type: "rule.failed".into(), subjects: vec![], payload, visibility: "public".into() }],
            &[ev.event_id.clone()],
            ev.correlation_id.clone(),
            None,
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- reads

    pub fn frontier(&self) -> Frontier {
        Frontier { revision: nexus::Revision(self.revision()), cursor: self.state.next_event_seq - 1, tick: self.state.tick }
    }

    /// Supported queries (`kind`): `entity`/`account` (`id`), `entities` (`type`, `include_archived`),
    /// `accounts` (`owner`), `balance` (`account`, `resource`), `relationships` (`from`, `to`, `relation`).
    /// Results are copies. Attributes prefixed `private.` are hidden from non-privileged observers.
    pub fn query(&self, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        let kind = req_str(query, "kind")?;
        let opt = |k: &str| query.get(k).and_then(Value::as_str);
        let privileged = observer.unrestricted;
        let mut items = Vec::new();
        match kind.as_str() {
            "entity" => {
                let id = req_str(query, "id")?;
                items.push(entity_projection(self.state.entities.get(&id).ok_or_else(|| state::unknown(&id))?, privileged));
            }
            "account" => {
                let id = req_str(query, "id")?;
                items.push(account_projection(self.state.accounts.get(&id).ok_or_else(|| state::unknown(&id))?));
            }
            "entities" => {
                let archived = query.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
                for e in self.state.entities.values() {
                    if (e.active || archived) && opt("type").map_or(true, |t| t == e.etype) {
                        items.push(entity_projection(e, privileged));
                    }
                }
            }
            "accounts" => {
                for a in self.state.accounts.values().filter(|a| opt("owner").map_or(true, |o| o == a.owner)) {
                    items.push(account_projection(a));
                }
            }
            "balance" => {
                let id = req_str(query, "account")?;
                let res = req_str(query, "resource")?;
                let a = self.state.accounts.get(&id).ok_or_else(|| state::unknown(&id))?;
                items.push(Value::map([("balance", a.balance(&res).into()), ("available", a.available(&res).into())]));
            }
            "relationships" => {
                for r in self.state.relationships.values() {
                    if opt("from").map_or(true, |f| f == r.from) && opt("to").map_or(true, |t| t == r.to) && opt("relation").map_or(true, |k| k == r.kind) {
                        items.push(relationship_projection(r));
                    }
                }
            }
            "route" => {
                let (from, to) = (req_str(query, "from")?, req_str(query, "to")?);
                if let Some((cost, path)) = domain::route(&self.state, &from, &to) {
                    items.push(Value::map([("cost", cost.into()), ("path", Value::List(path.into_iter().map(Value::from).collect()))]));
                }
            }
            "authorised" => {
                let (ind, action) = (req_str(query, "individual")?, req_str(query, "action")?);
                items.push(Value::map([("authorised", domain::authorised(&self.state, &ind, &action).into())]));
            }
            "records" => {
                let coll = req_str(query, "collection")?;
                for (id, r) in self.state.recs(&coll) {
                    if opt("id").map_or(false, |i| i != id) {
                        continue;
                    }
                    if let (Some(f), Some(v)) = (opt("field"), query.get("equals")) {
                        if r.get(f) != Some(v) {
                            continue;
                        }
                    }
                    if coll == "beliefs" && !privileged {
                        let holder = r.get("holder").and_then(Value::as_str).unwrap_or("");
                        if holder != observer.id && !observer.may_read(&format!("belief:{holder}")) {
                            continue;
                        }
                    }
                    items.push(r.clone());
                }
            }
            other => return Err(bad(&format!("unknown query kind {other:?}"))),
        }
        if let Some(Value::Int(l)) = query.get("limit") {
            items.truncate((*l).max(0) as usize);
        }
        Ok(ProjectionPage { frontier: self.frontier(), items })
    }

    pub fn read_events(&self, after: u64, limit: usize, observer: &Observer) -> Result<EventPage> {
        let head = self.state.next_event_seq - 1;
        if after > head {
            return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor {after} is beyond the journal head {head}")));
        }
        let slice = &self.journal[after as usize..];
        let slice = &slice[..slice.len().min(limit)];
        let events = slice.iter().filter(|e| observer.may_read(&e.visibility)).cloned().collect();
        Ok(EventPage { events, next_cursor: after + slice.len() as u64, frontier: self.frontier() })
    }

    // ---------------------------------------------------------------- persistence

    pub fn export_checkpoint(&self) -> Value {
        let mut body = BTreeMap::new();
        body.insert("format_version".to_string(), Value::Int(state::FORMAT_VERSION));
        body.insert("engine_version".into(), state::ENGINE_VERSION.into());
        body.insert("world_id".into(), self.cfg.world_id.as_str().into());
        body.insert("tick".into(), self.state.tick.into());
        body.insert("revision".into(), (self.state.revision as i64).into());
        body.insert("journal_cursor".into(), ((self.state.next_event_seq - 1) as i64).into());
        body.insert("content_hash".into(), self.content.manifest_hash().into());
        body.insert("state".into(), self.state.to_value());
        body.insert("state_hash".into(), self.state.hash().into());
        body.insert("journal".into(), Value::List(self.journal.iter().map(Event::to_value).collect()));
        let checksum = json::hash(&Value::Map(body.clone()));
        body.insert("checksum".into(), checksum.into());
        Value::Map(body)
    }

    pub fn restore(cfg: WorldConfig, content: Content, checkpoint: &Value) -> Result<World> {
        let incompatible = |m: &str| NexusError::new(ErrorCode::IncompatibleVersion, m);
        let mut body = checkpoint.as_map().ok_or_else(|| bad("checkpoint must be an object"))?.clone();
        let stored = match body.remove("checksum") {
            Some(Value::Str(s)) => s,
            _ => return Err(bad("checkpoint has no checksum")),
        };
        if json::hash(&Value::Map(body)) != stored {
            return Err(bad("checkpoint checksum mismatch"));
        }
        let version = req_int(checkpoint, "format_version")?;
        if version > state::FORMAT_VERSION || version < 1 {
            return Err(incompatible("unsupported checkpoint format"));
        }
        if req_str(checkpoint, "world_id")? != cfg.world_id {
            return Err(incompatible("checkpoint belongs to a different world"));
        }
        if req_str(checkpoint, "content_hash")? != content.manifest_hash() {
            return Err(incompatible("content manifest differs from the checkpoint"));
        }
        let mut state_value = req(checkpoint, "state")?.clone();
        if json::hash(&state_value) != req_str(checkpoint, "state_hash")? {
            return Err(bad("checkpoint state hash mismatch"));
        }
        for from in version..state::FORMAT_VERSION {
            migrate_state(from, &mut state_value)?;
        }
        let st = State::from_value(&state_value)?;
        let journal = req(checkpoint, "journal")?
            .as_list()
            .ok_or_else(|| bad("journal must be a list"))?
            .iter()
            .map(Event::from_value)
            .collect::<Result<Vec<_>>>()?;
        if journal.len() as u64 != st.next_event_seq - 1 || journal.iter().enumerate().any(|(i, e)| e.sequence != i as u64 + 1) {
            return Err(bad("journal does not match the state cursor"));
        }
        for e in &journal {
            for c in &e.cause_event_ids {
                let n = c.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok());
                if !n.map_or(false, |n| n < e.sequence) {
                    return Err(bad("journal contains a forward or invalid cause reference"));
                }
            }
        }
        Ok(World { cfg, content, state: st, journal, log: Vec::new(), tick_events: 0, modules: ModuleRegistry::default() })
    }

    /// Rebuilds a world from its configuration and accepted command log.
    pub fn replay(cfg: WorldConfig, content: Content, log: &[Intent], to_tick: Tick) -> Result<World> {
        World::replay_with(cfg, content, ModuleRegistry::default(), log, to_tick)
    }

    pub fn replay_with(cfg: WorldConfig, content: Content, modules: ModuleRegistry, log: &[Intent], to_tick: Tick) -> Result<World> {
        let mut w = World::create(cfg, content)?;
        w.attach_modules(modules)?;
        for i in log {
            let r = w.submit_command(i)?;
            if r.status == Status::Rejected {
                return Err(NexusError::new(ErrorCode::Internal, format!("replayed command {} rejected: {}", i.operation_id, r.message)));
            }
        }
        w.advance_to(to_tick, None)?;
        Ok(w)
    }

    /// Installs modules in dependency order. Modules with persisted state (after `restore`) have it restored,
    /// migrated if the schema is older; new modules are initialised. State is stored in `module_state`.
    pub fn attach_modules(&mut self, mut registry: ModuleRegistry) -> Result<()> {
        for l in registry.ordered.iter_mut() {
            let man = l.module.manifest();
            let saved = self.state.rec("module_state", &man.id).cloned();
            let init = match saved {
                Some(s) => {
                    let ver = s.get("version").and_then(Value::as_int).unwrap_or(0);
                    let mut data = s.get("state").cloned().unwrap_or(Value::Null);
                    if ver > man.state_schema_version {
                        return Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("module {} state is newer than supported", man.id)));
                    }
                    for v in ver..man.state_schema_version {
                        data = l.module.migrate_state(v, data)?;
                    }
                    l.module.restore_state(&data)?;
                    l.module.export_state()
                }
                None => {
                    let ctx = ModuleContext::new(&self.state, &man.id);
                    l.module.initialize(&ctx, &l.config)?
                }
            };
            let _ = init;
            self.save_module_state(&man.id, man.state_schema_version, l.module.export_state());
        }
        self.modules = registry;
        Ok(())
    }

    fn save_module_state(&mut self, id: &str, version: i64, data: Value) {
        self.state
            .records
            .entry("module_state".to_string())
            .or_default()
            .insert(id.to_string(), Value::map([("id", id.into()), ("version", version.into()), ("state", data)]));
    }

    /// Runs `f` for each module in order, applies the returned effects and returns the events committed.
    fn run_modules(
        &mut self,
        causes: &[String],
        corr: Option<String>,
        f: &mut dyn FnMut(&mut dyn Module, &ModuleContext) -> Result<Batch>,
    ) -> Result<Vec<Event>> {
        let mut registry = std::mem::take(&mut self.modules);
        let mut out = Vec::new();
        for l in registry.ordered.iter_mut() {
            let man = l.module.manifest();
            let batch = {
                let ctx = ModuleContext::new(&self.state, &man.id);
                f(l.module.as_mut(), &ctx)
            };
            let batch = match batch {
                Ok(b) => b,
                Err(e) => {
                    self.modules = registry;
                    return Err(NexusError::new(ErrorCode::Internal, format!("module {} failed: {}", man.id, e.message)));
                }
            };
            let mut failed = None;
            for fx in batch {
                if !man.operations.is_empty() && !man.operations.contains(&fx.command) {
                    failed = Some(NexusError::new(ErrorCode::NotAuthorised, format!("module {} may not run {}", man.id, fx.command)));
                } else {
                    let r = Op::parse(&fx.command, &fx.params).and_then(|op| self.transact(&[op], causes, corr.clone(), None));
                    match r {
                        Ok(ev) => out.extend(ev),
                        Err(e) if e.code == ErrorCode::Internal => {
                            self.modules = registry;
                            return Err(e);
                        }
                        Err(e) => failed = Some(e),
                    }
                }
                if let Some(e) = failed.take() {
                    let payload = Value::map([("module", man.id.as_str().into()), ("command", fx.command.as_str().into()), ("code", e.code.as_str().into()), ("message", e.message.as_str().into())]);
                    self.commit(
                        vec![ops::Pending { event_type: "module.effect_failed".into(), subjects: vec![], payload, visibility: "public".into() }],
                        causes,
                        corr.clone(),
                        None,
                    )?;
                }
            }
            self.save_module_state(&man.id, man.state_schema_version, l.module.export_state());
        }
        self.modules = registry;
        Ok(out)
    }
}

/// Registered checkpoint state migrations: each step upgrades `from` to `from + 1`.
fn migrate_state(from: i64, v: &mut Value) -> Result<()> {
    match from {
        1 => match v {
            Value::Map(m) => {
                m.entry("records".to_string()).or_insert_with(|| Value::Map(BTreeMap::new()));
                Ok(())
            }
            _ => Err(bad("state must be an object")),
        },
        other => Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("no migration from checkpoint format {other}"))),
    }
}

fn internal(m: &str) -> NexusError {
    NexusError::new(ErrorCode::Internal, m)
}

impl Provider for World {
    fn describe(&self) -> ServiceDescriptor {
        let id = self.instance_id();
        let mut d = ServiceDescriptor::new(&id, "edict", state::ENGINE_VERSION);
        d.authority_scopes = ["entities", "relationships", "ledger"].iter().map(|s| format!("{id}.{s}")).collect();
        d.schemas = COMMAND_TYPES.iter().map(|s| s.to_string()).chain([EMIT.to_string()]).collect();
        d.capabilities = [
            cap::STATE_QUERY,
            cap::HISTORY_READ,
            cap::ACTION_SUBMIT,
            cap::ACTION_STATUS,
            cap::ACTION_CANCEL,
            cap::CHECKPOINT_EXPORT,
            cap::CHECKPOINT_RESTORE,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        d
    }

    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(self.frontier())
    }

    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        if let Some(f) = frontier {
            if *f != self.frontier() {
                return Err(NexusError::new(ErrorCode::StaleCursor, "historical frontiers are not retained"));
            }
        }
        self.query(query, observer)
    }

    fn read_events(&self, after: nexus::Cursor, limit: usize, observer: &Observer) -> Result<EventPage> {
        World::read_events(self, after, limit, observer)
    }

    fn validate(&self, intent: &Intent) -> Result<ValidationResult> {
        let check = self.admit(intent).and_then(|_| {
            let op = Op::parse(&intent.action_type, &intent.parameters)?;
            let mut scratch = self.state.clone();
            ops::apply(&mut scratch, &self.content.resources, &op).map(|_| ())
        });
        Ok(match check {
            Ok(()) => ValidationResult::ok(),
            Err(e) => ValidationResult::fail(&e),
        })
    }

    fn submit(&mut self, intent: &Intent) -> Result<Receipt> {
        self.submit_command(intent)
    }

    fn status(&self, operation_id: &str) -> Result<Receipt> {
        self.command_status(operation_id)
    }

    fn cancel(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        self.cancel_command(operation_id, reason)
    }
}
