//! The world: command intake, tick pipeline, reactions, queries, persistence.

use crate::diagnostics::{DecisionTrace, RuleTrace};
use crate::compiled::Ctx;
use crate::domain;
use nexus::{Cell, Label};
use crate::module::{Batch, Module, ModuleContext, ModuleRegistry};
use crate::ops::{self, Op, COMMAND_TYPES, EMIT};
use crate::rules::Content;
use crate::state::{self, account_projection, bad, relationship_projection, Phase, State};
use nexus::message::{req, req_int, req_str};
use nexus::{
    cap, json, ErrorCode, Event, Frontier, Intent, NexusError, Observer, Provider, Receipt, Result, ServiceDescriptor, Status, Tick, Value,
};
use nexus::shared::Shared;
use nexus::provider::{EventPage, ProjectionPage, ValidationResult};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug)]
pub struct WorldConfig {
    pub world_id: String,
    pub seed: u64,
    pub max_reaction_depth: u32,
    pub max_events_per_tick: usize,
    /// When non-empty, only these issuers may submit commands.
    pub authorised_issuers: BTreeSet<String>,
    /// Enables non-authoritative decision traces (spec 27, AT-24). Never affects state hash.
    pub diagnostics_enabled: bool,
    /// Decision budget: maximum candidate actions evaluated per actor per tick (spec 14.4).
    pub max_candidates_per_decision: usize,
    /// Minimum score threshold for declarative autonomous action selection (spec 14.3).
    pub min_decision_score: i64,
    /// Domain profile controlling active modules (Addendum 01 §E2).
    pub profile: crate::ext::DomainProfile,
    /// Whether `advance_to` may cross ticks that have no due work (EDICT 26: "Apply periodic changes only when
    /// due"; BA-CAR-001 ED-02). A crossed tick is one at which every phase but the clock would commit nothing:
    /// no command, scheduled work, expiry, delivery, decay, interval rule, goal condition, decision, module or
    /// deferred reaction is due, and nothing that reads the clock or a random stream is evaluated. The state and
    /// the journal are those the reference path reaches; only the ticks executed differ (`AdvanceResult::executed`).
    /// `false` runs every tick: the reference path.
    pub sparse_advancement: bool,
    /// Whether `export_checkpoint` carries the whole accepted command log (`true`) or only the suffix after the
    /// checkpoint's tick (`false`, the default; BA-CAR-001 ED-04; EDICT 18, 23).
    pub checkpoint_full_log: bool,
    /// Spec 29.1: "Run invariant checks ... at configurable intervals in production." `Some(n)`: each executed tick
    /// whose number is a multiple of `n` runs [`World::check_invariants`] before it commits, and a tick that would
    /// leave a broken invariant is refused whole and rolled back. `None` (the default): the checks run only when
    /// asked; the conservation of declared resources is enforced at every commit whatever this says.
    pub invariant_check_interval: Option<Tick>,
    /// Addendum 01 E15: "Compare a reference rule evaluator with an optimized evaluator over the same inputs." `true`
    /// runs the reference evaluator: for each committed event the reaction phase scans every rule of the content in
    /// content order and fires those whose trigger is that event type (an event or a state-transition trigger).
    /// `false` (the default) is the optimized evaluator: the event-type index built once from the content
    /// ([`World::rules_triggered_by`]). Both give the same state, journal and rule traces (`tests/verification.rs`).
    pub reference_rule_evaluator: bool,
}

impl WorldConfig {
    pub fn new(world_id: &str, seed: u64) -> WorldConfig {
        WorldConfig {
            world_id: world_id.into(),
            seed,
            max_reaction_depth: 8,
            max_events_per_tick: 10_000,
            authorised_issuers: BTreeSet::new(),
            diagnostics_enabled: false,
            max_candidates_per_decision: 64,
            min_decision_score: 0,
            profile: crate::ext::DomainProfile::PersistentSociety,
            sparse_advancement: true,
            checkpoint_full_log: false,
            invariant_check_interval: None,
            reference_rule_evaluator: false,
        }
    }
}

/// Which events a journal read returns: NEXUS's one filter shape (spec 20's filtered journal query).
pub use nexus::EventFilter;

/// Autonomous intent collected at phase 6 and resolved in stable order at phase 7 (spec 15.1, 15.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutonomousIntent {
    pub intent_id: String,
    pub actor_id: String,
    pub action_id: String,
    pub parameters: Value,
    pub priority: i64,
    pub due_tick: Tick,
}

/// The phase of a content action's life its operations are built for (spec 14.2, 15.4): at the start of a
/// scheduled action only its reservations are taken; at the completion of one its command, effects and costs
/// apply and nothing is reserved; an immediate action does all of it in one transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionPhase {
    Start,
    Complete,
    Immediate,
}

/// Cancels a running scheduled action (spec 14.2 cancellation effects, 15.4).
pub const CANCEL_SCHEDULED_ACTION: &str = "core:cancel_scheduled_action";

/// The issuer of the ledger commands a contract reservation is made with (`nexus::ReservationProvider`).
pub const RESERVATION_ISSUER: &str = "reservation";

/// The holder of an actor's decision scope when nobody else is registered: EDICT's reference module (spec 14.3).
pub const REFERENCE_DECISION_MODULE: &str = "edict:reference";

/// Phase-6 decision-module hook (NEXUS §11 B1/B2, EDICT §14.3).
///
/// 'view' is the committed state at this phase as a read-only nexus::Provider (PhaseView), seen through
/// 'observer': a decision module uses observer-scoped information (EDICT §14) and may be any host callback,
/// decision library, ANIMUS agent or external decider (ED-A020), because it reads through the contract and never
/// through EDICT's own state. It returns autonomous intents; the resolver validates them against authoritative
/// state. A hook that tries to submit through the view is refused.
pub trait DecisionHook {
    fn collect(&mut self, view: &dyn Provider, observer: &Observer, tick: Tick, budget: usize) -> Result<Vec<AutonomousIntent>>;
    fn boxed_clone(&self) -> Box<dyn DecisionHook>;
    /// Called by the world when the tick in which the hook collected has committed: the collector's provisional
    /// decision state becomes permanent (NEXUS §11, I-07).
    fn committed(&mut self) -> Result<()> {
        Ok(())
    }

    /// Called by the world when that tick failed and was rolled back: the collector discards its provisional
    /// decision state (I-08). Nothing collected in that tick happened.
    fn failed(&mut self) -> Result<()> {
        Ok(())
    }
}

/// A phase-6 hook driven by any NEXUS decision collector (ANIMUS through its contract, a host callback, an
/// external decider): the collector reads the phase view through the contract, its intents are resolved in the
/// same tick, and its provisional state is committed when the tick commits or discarded when it fails.
pub struct CollectorHook<C: nexus::DecisionCollector> {
    collector: std::sync::Arc<std::sync::Mutex<C>>,
    tx: Option<String>,
    instance: String,
}

impl<C: nexus::DecisionCollector + 'static> CollectorHook<C> {
    pub fn new(collector: C, instance: &str) -> Self {
        CollectorHook { collector: std::sync::Arc::new(std::sync::Mutex::new(collector)), tx: None, instance: instance.to_string() }
    }

    /// Reads or inspects the collector. A world cloned from this one shares it; a branch installs its own hook.
    pub fn with_collector(&self, f: impl FnOnce(&mut C)) {
        if let Ok(mut c) = self.collector.lock() {
            f(&mut c);
        }
    }
}

impl<C: nexus::DecisionCollector + 'static> DecisionHook for CollectorHook<C> {
    fn collect(&mut self, view: &dyn Provider, observer: &Observer, tick: Tick, budget: usize) -> Result<Vec<AutonomousIntent>> {
        let tx = format!("{}:tx:{}", self.instance, tick);
        self.tx = Some(tx.clone());
        let mut c = self.collector.lock().map_err(|_| internal("decision collector lock poisoned"))?;
        let intents = c.collect_decisions(&tx, tick, view, observer, budget)?;
        drop(c);
        Ok(intents
            .into_iter()
            .map(|i| AutonomousIntent {
                intent_id: i.operation_id,
                actor_id: i.actor_ref.unwrap_or_default(),
                action_id: i.action_type,
                parameters: i.parameters,
                priority: 0,
                due_tick: i.effective_tick.unwrap_or(tick),
            })
            .collect())
    }

    fn committed(&mut self) -> Result<()> {
        match self.tx.take() {
            Some(tx) => match self.collector.lock() {
                Ok(mut c) => c.commit_decisions(&tx),
                Err(_) => Err(internal("decision collector lock poisoned")),
            },
            None => Ok(()),
        }
    }

    fn failed(&mut self) -> Result<()> {
        match self.tx.take() {
            Some(tx) => match self.collector.lock() {
                Ok(mut c) => c.abort_decisions(&tx),
                Err(_) => Err(internal("decision collector lock poisoned")),
            },
            None => Ok(()),
        }
    }

    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(CollectorHook { collector: self.collector.clone(), tx: None, instance: self.instance.clone() })
    }
}

/// The committed world at the decision phase, as a read-only nexus::Provider. Reads go through the same
/// observer-scoped queries as any provider; writes are refused.
pub struct PhaseView<'a>(pub &'a World);

impl Provider for PhaseView<'_> {
    fn describe(&self) -> ServiceDescriptor {
        let mut d = ServiceDescriptor::new(&self.0.instance_id(), "edict", "phase_view");
        d.capabilities = [cap::STATE_QUERY, cap::HISTORY_READ].iter().map(|s| s.to_string()).collect();
        d
    }

    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(self.0.frontier())
    }

    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        self.0.query_at(frontier, query, observer)
    }

    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, filter: &nexus::EventFilter, observer: &Observer, limit: usize) -> Result<EventPage> {
        World::read_events(self.0, scope, after, through, filter, observer, limit)
    }

    fn validate(&self, _intent: &Intent) -> Result<ValidationResult> {
        Err(NexusError::new(ErrorCode::Unsupported, "a phase view is read-only; return intents for the resolver"))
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
    /// The ticks the clock moved: those executed and those crossed by sparse advancement.
    pub steps: u64,
    /// False when the work limit stopped advancement before the target.
    pub complete: bool,
    /// The ticks that ran the tick's phases. The others were crossed: ticks with no due work (`WorldConfig::sparse_advancement`).
    /// Equal to `steps` on the reference path.
    pub executed: u64,
}

/// The command type a procedure boundary is logged under: one accepted input holding the boundary's requests
/// (`requests`), its work limit (`work_limit`) and the revision it started from (`revision_before`), at the tick
/// it shared (`World::resolve_boundary`; Addendum 01 E12.3: "Record ordered accepted inputs").
pub const RESOLVE_BOUNDARY: &str = "core:resolve_boundary";

/// Settlement steps a procedure boundary takes when its request names no work limit.
pub const DEFAULT_BOUNDARY_WORK: u64 = 1024;

/// What a procedure boundary did (`World::resolve_boundary`; Addendum 01 E12.1: "Result and continuation status").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundaryResult {
    /// The tick the boundary shared: the clock did not move.
    pub tick: Tick,
    pub revision_before: u64,
    pub revision: u64,
    /// One receipt per request, in order.
    pub receipts: Vec<Receipt>,
    /// The events the boundary committed, in sequence order.
    pub events: Vec<String>,
    /// The settlement steps taken (a reveal, a resolution, a step advance, a close).
    pub steps: u64,
    /// False when the work limit stopped settlement with a step still to take: the continuation is the windows'
    /// state, and the next boundary takes it up.
    pub complete: bool,
    /// The windows still open, which wait for an actor or for the next boundary.
    pub waiting: Vec<String>,
}

fn boundary_log_entry(requests: &[Intent], work_limit: Option<u64>, tick: Tick, revision_before: u64) -> Intent {
    Intent {
        operation_id: format!("boundary:r{revision_before}"),
        issuer_id: "edict:boundary".into(),
        actor_ref: None,
        action_type: RESOLVE_BOUNDARY.into(),
        schema_version: 1,
        effective_tick: Some(tick),
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: Value::map([
            ("requests", Value::List(requests.iter().map(Intent::to_value).collect())),
            ("work_limit", work_limit.map_or(Value::Null, |l| (l as i64).into())),
            ("revision_before", (revision_before as i64).into()),
        ]),
    }
}

/// The accepted inputs other than a command or a boundary that a world records in its command log, so that a
/// reconstruction of a past frontier and a replay from a checkpoint re-execute them (EDICT 20: "Re-execute accepted
/// input commands from a known checkpoint to reproduce state"; Addendum 01 E12.3: "Record ordered accepted inputs,
/// selected provider outputs, external results, and any nondeterministic input to the resolver."). Each is the
/// engine's own record of its log, not a command a host submits: `submit_command` refuses them as unknown types.
///
/// - [`CANCEL_COMMAND`]: a queued command cancelled (`World::cancel_command`): `operation_id`, `reason`.
/// - [`DECISION_OUTPUTS`]: the intents a decision hook returned at phase 6 of a tick (`intents`), a provider's
///   selected outputs. A reconstruction or a replay installs no hook and contacts no decider: it resolves these.
/// - [`HOST_TRIGGER`]: an explicit host trigger (spec 16.1, `World::trigger_host_rules`) that committed: `trigger`,
///   `payload`, `revision_before`.
/// - [`SCHEDULE_WORK`]: work a host scheduled between ticks (`World::schedule_work`): `due_tick`, `phase`,
///   `priority`, `intent`.
/// - [`RESERVATION_HELD`] and [`RESERVATION_DROPPED`]: the record of a hold a contract reservation keeps beside its
///   ledger command (`nexus::ReservationProvider`): `reservation` (the record) or `reservation_id`.
///
/// An input made between ticks is logged at the tick the world stood at (`effective_tick`), like a boundary: the
/// frontier of that tick is the state its tick left, before the input, and each replay of one already applied
/// changes nothing.
pub const CANCEL_COMMAND: &str = "core:cancel_command";
const ACK_RECEIPTS: &str = "core:ack_receipts";
pub const DECISION_OUTPUTS: &str = "core:decision_outputs";
pub const HOST_TRIGGER: &str = "core:trigger_host_rules";
pub const SCHEDULE_WORK: &str = "core:schedule_work";
pub const RESERVATION_HELD: &str = "core:reservation_held";
pub const RESERVATION_DROPPED: &str = "core:reservation_dropped";
/// - [`DECISION_LEASE`]: a decision lease granted or transferred (ED-A020): `lease` (scope, holder, epoch, active),
///   which the command fence reads at admission and at commit.
pub const DECISION_LEASE: &str = "core:decision_lease";
/// - [`REFUSED_COMMAND`]: a command refused at admission (`intent`): its rejection receipt is state, so a replay
///   submits it again and expects the same refusal.
pub const REFUSED_COMMAND: &str = "core:refused_command";

/// Inputs made between two ticks, at the tick the world stood at: a checkpoint of that tick may have been taken
/// before or after one, so a suffix keeps them and their replay is guarded.
fn between_ticks(action_type: &str) -> bool {
    matches!(
        action_type,
        RESOLVE_BOUNDARY
            | ACK_RECEIPTS
            | CANCEL_COMMAND
            | HOST_TRIGGER
            | SCHEDULE_WORK
            | RESERVATION_HELD
            | RESERVATION_DROPPED
            | DECISION_LEASE
            | REFUSED_COMMAND
            | nexus::contract::REGISTER_DECISION_PROVIDER_ACTION
            | nexus::contract::REVOKE_DECISION_PROVIDER_ACTION
    )
}

/// Whether a log entry is in the suffix of a checkpoint at `tick`: what that checkpoint's state may not hold yet.
fn in_suffix(i: &Intent, tick: Tick) -> bool {
    match i.effective_tick {
        None => true,
        Some(t) => t > tick || (t == tick && between_ticks(&i.action_type)),
    }
}

fn autonomous_to_value(a: &AutonomousIntent) -> Value {
    Value::map([
        ("intent_id", a.intent_id.as_str().into()),
        ("actor_id", a.actor_id.as_str().into()),
        ("action_id", a.action_id.as_str().into()),
        ("parameters", a.parameters.clone()),
        ("priority", a.priority.into()),
        ("due_tick", a.due_tick.into()),
    ])
}

fn autonomous_from_value(v: &Value) -> Result<AutonomousIntent> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| bad(&format!("a recorded decision has no {k}")));
    Ok(AutonomousIntent {
        intent_id: text("intent_id")?,
        actor_id: text("actor_id")?,
        action_id: text("action_id")?,
        parameters: v.get("parameters").cloned().unwrap_or_else(|| Value::map([])),
        priority: v.get("priority").and_then(Value::as_int).unwrap_or(0),
        due_tick: v.get("due_tick").and_then(Value::as_int).unwrap_or(0),
    })
}

/// Where an injected fault strikes a commitment point ([`World::inject_fault`]): before its events are committed
/// (its state change applied, its events not yet in the journal), or after (its events committed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    Before,
    After,
}

/// Causal lineage entry returned alongside a historical query (`World::query_at`; EDICT 20; BA-CAR-001 ED-04.T1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineageRef {
    pub event_id: String,
    pub sequence: u64,
    pub tick: Tick,
    pub event_type: String,
    pub cause_event_ids: Vec<String>,
    pub correlation_id: Option<String>,
}

/// A run of a world's committed events: `events[i]` is the event of sequence `base + i + 1`.
#[derive(Clone, Copy)]
struct JournalView<'a> {
    events: &'a [Shared<Event>],
    base: usize,
}

impl<'a> JournalView<'a> {
    /// The events after cursor `after` through cursor `end`, if this run holds them all.
    fn range(&self, after: u64, end: u64) -> Option<&'a [Shared<Event>]> {
        let lo = (after as usize).checked_sub(self.base)?;
        let hi = (end as usize).checked_sub(self.base)?;
        self.events.get(lo..hi)
    }
}

/// What the ledger events of a run of the journal record for one conserved resource (EDICT 12.2; spec 29.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LedgerSums {
    /// Produced, less consumed, less expired.
    net: i64,
    consumed: i64,
    expired: i64,
}

/// `sums` (what the journal before `journal` recorded, per resource) with the ledger events of `journal` added, for
/// each resource `content` declares `conserved` or with a `conserved_total`. `Err` names an overflow.
fn ledger_sums(content: &Content, journal: &[Shared<Event>], mut sums: BTreeMap<String, LedgerSums>) -> std::result::Result<BTreeMap<String, LedgerSums>, String> {
    for (res, def) in &content.resource_defs {
        if !def.conserved && def.conserved_total.is_none() {
            continue;
        }
        let sum = sums.entry(res.clone()).or_default();
        for e in journal {
            if e.payload.get("resource").and_then(Value::as_str) != Some(res.as_str()) {
                continue;
            }
            let qty = e.payload.get("quantity").and_then(Value::as_int).unwrap_or(0);
            match e.event_type.as_str() {
                "resource.produced" => {
                    sum.net = sum.net.checked_add(qty).ok_or_else(|| format!("conservation produced overflow for {res}"))?;
                }
                "resource.consumed" => {
                    sum.net = sum.net.checked_sub(qty).ok_or_else(|| format!("conservation consumed underflow for {res}"))?;
                    sum.consumed = sum.consumed.saturating_add(qty);
                }
                "resource.expired" => {
                    sum.net = sum.net.checked_sub(qty).ok_or_else(|| format!("conservation expired underflow for {res}"))?;
                    sum.expired = sum.expired.checked_add(qty).ok_or_else(|| format!("conservation expired overflow for {res}"))?;
                }
                _ => {}
            }
        }
    }
    Ok(sums)
}

/// A checkpoint a world keeps for its historical queries (BA-CAR-001 ED-04.T3): the state of its frontier, shared,
/// and how much of the world's journal and accepted-input log it had. The journal and the log are the world's own and
/// only grow between units of work (a failed unit takes back only what it added), so their prefix at the checkpoint is
/// still there: the checkpoint does not keep another copy of them, as an exported checkpoint does.
#[derive(Clone)]
struct HistoryPoint {
    state: std::sync::Arc<State>,
    journal_len: usize,
    log_len: usize,
    /// The decision leases the world held then (E12.3: the checkpoint holds the decision authority epochs).
    leases: Vec<nexus::Lease>,
    /// What the ledger events of the journal to `journal_len` record for each conserved resource: a reconstruction
    /// from this checkpoint, which holds only the events after it, checks conservation against them and the events it
    /// commits (spec 29.1; [`World::check_invariants`]).
    ledger: std::result::Result<BTreeMap<String, LedgerSums>, String>,
}

/// A decision lease as a checkpoint envelope carries it (`decision_leases`; Addendum 01 E12.3).
fn lease_value(l: &nexus::Lease) -> Value {
    Value::map([("scope", l.scope.as_str().into()), ("holder", l.holder.as_str().into()), ("epoch", (l.epoch as i64).into()), ("active", l.active.into())])
}

fn lease_from_value(v: &Value) -> Result<nexus::Lease> {
    Ok(nexus::Lease {
        scope: v.get("scope").and_then(Value::as_str).ok_or_else(|| bad("a decision lease has no scope"))?.to_string(),
        holder: v.get("holder").and_then(Value::as_str).ok_or_else(|| bad("a decision lease has no holder"))?.to_string(),
        epoch: v.get("epoch").and_then(Value::as_int).filter(|e| *e >= 1).ok_or_else(|| bad("a decision lease has no epoch"))? as u64,
        active: v.get("active").and_then(Value::as_bool).ok_or_else(|| bad("a decision lease has no active flag"))?,
    })
}

/// What a world retains for its historical queries (BA-CAR-001 ED-04.T3): the recorded checkpoints, and the journal
/// and its bytes. Measured, not state. Bytes are canonical JSON bytes.
/// - `checkpoint_bytes`: what the checkpoints' states would weigh if each kept its own copy of everything (the sum of
///   their canonical JSON), as exported checkpoints do.
/// - `retained_bytes`: what they retain, each shared part once: for each checkpoint, its state without the receipt
///   index, and the receipts in its index's own head; and each receipt segment the checkpoints share
///   (`state::Receipts`), once. (Record collections the states share are counted for each checkpoint all the same:
///   an upper bound.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryFootprint {
    pub checkpoints: usize,
    pub checkpoint_bytes: usize,
    pub retained_bytes: usize,
    pub journal_events: usize,
    pub journal_bytes: usize,
}

/// An index of the journal for lineage (BA-CAR-001 ED-04.T3): the events naming each subject, and the events naming
/// each event as a cause, so a query's lineage is found from its subjects and not by scanning the journal. Kept as
/// events are committed, and taken back with them by a rollback; a restored world's index is built from its journal
/// when first read. Derived from the journal, never state.
#[derive(Default)]
struct LineageIndex {
    len: usize,
    by_subject: std::collections::HashMap<String, Vec<u64>>,
    effects: std::collections::HashMap<u64, Vec<u64>>,
}

impl LineageIndex {
    fn push(&mut self, e: &Event) {
        for s in &e.subject_ids {
            self.by_subject.entry(s.clone()).or_default().push(e.sequence);
        }
        for c in &e.cause_event_ids {
            if let Some(n) = c.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok()) {
                self.effects.entry(n).or_default().push(e.sequence);
            }
        }
        self.len += 1;
    }

    fn extend(&mut self, journal: &[Shared<Event>]) {
        for e in &journal[self.len.min(journal.len())..] {
            self.push(e);
        }
    }

    /// Takes back the entries of `journal[len..]`, the newest first: each is the last of its lists.
    fn pop_to(&mut self, journal: &[Shared<Event>], len: usize) {
        if self.len <= len {
            return;
        }
        for e in journal[len..self.len].iter().rev() {
            for s in &e.subject_ids {
                if let Some(v) = self.by_subject.get_mut(s) {
                    v.pop();
                }
            }
            for c in &e.cause_event_ids {
                if let Some(v) = c.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok()).and_then(|n| self.effects.get_mut(&n)) {
                    v.pop();
                }
            }
        }
        self.len = len;
    }
}

/// Result of querying authoritative state at a recorded frontier (`World::query_at`; BA-CAR-001 ED-04.T1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoricalQueryResult {
    pub tick: Tick,
    pub revision: u64,
    /// The frontier's event cursor: the sequence of the last event it holds (its journal is the world's to there).
    pub cursor: u64,
    pub state_hash: String,
    pub page: ProjectionPage,
    pub lineage: Vec<LineageRef>,
}

pub struct World {
    cfg: WorldConfig,
    content: Content,
    state: State,
    journal: Vec<Shared<Event>>,
    log: Vec<Intent>,
    /// The tick the world was at when it accepted each entry of `log`, in the same order: what a reconstruction of
    /// a past frontier needs to know which commands the world already held there (`query_at_frontier`).
    log_accepted: Vec<Tick>,
    tick_events: usize,
    modules: ModuleRegistry,
    traces: Vec<DecisionTrace>,
    /// Non-authoritative rule evaluation traces (diagnostics only; never part of the state hash).
    rule_traces: Vec<RuleTrace>,
    decision_hook: Option<Box<dyn DecisionHook>>,
    /// What the decision module may see at phase 6 (EDICT §14: observer-scoped information). Unrestricted until a
    /// composition sets the scope of the decision authority it registered (ED-A020).
    decision_observer: Observer,
    current_phase: u8,
    /// Addendum 01: decision authority leases (ED-A020).
    decision_leases: nexus::LeaseManager,
    /// The rules each event type triggers, by their position in the content (spec 16.3: reactions in stable
    /// order for each committed event). Built once from the content, which does not change under a world: a tick
    /// that commits hundreds of events no longer scans every rule for each of them.
    rules_by_event: RuleIndex,
    /// The idle-tick answers of the content (`ContentFlags`), computed with the rule index at load.
    flags: ContentFlags,
    /// The scheduled and host-trigger rules (`TriggerIndex`), built with the event index at load.
    triggers: TriggerIndex,
    /// The stabilization rules that watch an entity type's attribute: (entity type, attribute) -> the rules'
    /// positions in the content. Built with the rule indexes at load; what routes a changed cell to the rules
    /// whose conditions read it.
    stab_watch: BTreeMap<(Label, Label), Vec<usize>>,
    /// How many stabilization conditions this world has evaluated (a diagnostics counter, never state).
    stabilization_evals: u64,
    /// Checkpoints recorded for historical reconstruction (`record_checkpoint`, `query_at`; BA-CAR-001 ED-04).
    /// Keyed by the checkpoint's tick and whether inputs had already been accepted at that tick when it was taken
    /// (1) or not (0): only one taken before any (0) is the frontier of its tick; one taken after them holds what came
    /// after that frontier and serves only the frontiers after it. Each keeps the state of its frontier and how much
    /// of the journal and the log it had, not an export of them ([`HistoryPoint`]; ED-04.T3).
    history_checkpoints: BTreeMap<(Tick, u8), HistoryPoint>,
    /// One exact provider view for work spanning a clock boundary.
    pinned: Option<Box<World>>,
    retention_ticks: Option<u64>,
    /// Cached reconstruction and hash for arbitrary historical queries, independent of the pin.
    history_cache: std::cell::RefCell<Option<(Tick, Box<World>, String)>>,
    /// The journal's lineage index ([`LineageIndex`]).
    lineage_index: std::cell::RefCell<LineageIndex>,
    /// Compacted saves and historical reconstructions hold a journal suffix: `journal` then holds
    /// the events after the first `journal_base`, and `prior_events` the earlier ones a tick may read (the events of
    /// deferred reactions, the acceptance of each pending operation, the creation or vacancy of each office). Zero and
    /// empty with a full journal (`World::restore_point`; BA-CAR-001 ED-04.T3).
    journal_base: usize,
    prior_events: BTreeMap<u64, Shared<Event>>,
    /// For either kind of suffix, what the ledger events of the first `journal_base` events recorded
    /// ([`HistoryPoint::ledger`]); empty in every other world.
    ledger_base: std::result::Result<BTreeMap<String, LedgerSums>, String>,
    /// Tick at which this world was restored from a checkpoint, if any (`None` when created from genesis).
    restored_from_tick: Option<Tick>,
    /// Decision outputs a replay or a reconstruction read from a log ([`DECISION_OUTPUTS`]), by the tick whose
    /// phase 6 collected them: that phase resolves them in place of asking a hook. Empty in a live world.
    recorded_decisions: BTreeMap<Tick, Vec<AutonomousIntent>>,
    /// An armed fault ([`Self::inject_fault`]) and the commitment points the current or last unit passed. Diagnostics
    /// for fault-injection tests (spec 29.2), never state: not hashed, not checkpointed.
    fault: Option<(u64, FaultPoint)>,
    commit_points: u64,
    /// The committed revision and event cursor a tick left unchanged: the last executed tick committed nothing, and
    /// nothing has been committed since. Only then may `advance_to` cross ticks (`Self::settled`). Not state: a
    /// restored world has none and runs its first tick.
    settled: Option<(u64, u64)>,
}

impl Clone for World {
    fn clone(&self) -> World {
        self.copy_world(false)
    }
}

impl World {
    // A provider view shares the state tables but never copies the growing
    // journal, command stream, modules, checkpoints or diagnostic traces.
    fn copy_world(&self, view: bool) -> World {
        World {
            cfg: self.cfg.clone(),
            content: self.content.clone(),
            state: self.state.clone(),
            journal: if view { Default::default() } else { self.journal.clone() },
            log: if view { Default::default() } else { self.log.clone() },
            log_accepted: if view { Default::default() } else { self.log_accepted.clone() },
            tick_events: self.tick_events,
            modules: if view { Default::default() } else { self.modules.clone() },
            traces: if view { Default::default() } else { self.traces.clone() },
            rule_traces: if view { Default::default() } else { self.rule_traces.clone() },
            decision_hook: if view { None } else { self.decision_hook.as_ref().map(|h| h.boxed_clone()) },
            decision_observer: self.decision_observer.clone(),
            current_phase: self.current_phase,
            decision_leases: self.decision_leases.clone(),
            rules_by_event: self.rules_by_event.clone(),
            triggers: self.triggers.clone(),
            stab_watch: self.stab_watch.clone(),
            stabilization_evals: self.stabilization_evals,
            flags: self.flags.clone(),
            history_checkpoints: if view { Default::default() } else { self.history_checkpoints.clone() },
            pinned: if view { None } else { self.pinned.clone() },
            retention_ticks: self.retention_ticks,
            history_cache: std::cell::RefCell::new(None),
            lineage_index: std::cell::RefCell::new(LineageIndex::default()),
            journal_base: self.journal_base,
            prior_events: if view { Default::default() } else { self.prior_events.clone() },
            ledger_base: self.ledger_base.clone(),
            restored_from_tick: self.restored_from_tick,
            recorded_decisions: if view { Default::default() } else { self.recorded_decisions.clone() },
            fault: self.fault,
            commit_points: self.commit_points,
            settled: self.settled,
        }
    }
}

/// Whether a committed event of `event_type` triggers `rule` at the reaction phase: an event trigger or a
/// state-transition trigger naming that type (the reference evaluator's test, made of each rule for each event).
fn triggers_on(rule: &crate::rules::Rule, event_type: &str) -> bool {
    match &rule.trigger_kind {
        crate::rules::RuleTrigger::Event(t) => t == event_type,
        crate::rules::RuleTrigger::StateTransition { event_type: t } => t == event_type,
        _ => false,
    }
}

/// Event type -> the positions of the rules it triggers (an event trigger or a state-transition trigger), in
/// content order.
/// The rules filed under the key they watch (NEXUS hooks): an event rule and a state-transition rule under the
/// key of their event type, in content order. Reacting to an event is one lookup of its type's key.
type RuleIndex = nexus::KeyMap<nexus::hook::HookKey, std::sync::Arc<[usize]>>;

/// What the idle-tick checks ask of content that never changes while a world runs: computed once at load, so
/// `World::due_every_tick` reads answers and walks no content list.
#[derive(Clone, Default)]
struct ContentFlags {
    /// An action with target selection: a candidate per matching record, decided against state alone.
    action_selects_targets: bool,
    /// A projection or an end condition that reads an event field or draws: its value is not the same between
    /// ticks in which nothing else happens.
    projection_or_condition_reads_event: bool,
    /// A content invariant that reads the tick or draws: it can stop holding at a tick nothing else happens in.
    invariant_reads_tick: bool,
    /// A content invariant that draws from a random stream: a transaction that fails must put the counters back
    /// (Addendum 01 ED-A014), so the stream backup is needed even when the rule or action of its own draws
    /// nothing.
    invariant_draws: bool,
    /// A tick-boundary stabilization rule whose condition or effect argument reads the tick or draws.
    stabilization_reads_tick: bool,
}

fn content_flags(content: &Content) -> ContentFlags {
    ContentFlags {
        action_selects_targets: content.actions.iter().any(|a| a.targets.is_some()),
        projection_or_condition_reads_event: content.projections.iter().any(|p| p.expr.depends_on_event())
            || content.conditions.iter().any(|c| c.when.depends_on_event()),
        invariant_reads_tick: content.invariants.iter().any(|i| i.condition.depends_on_tick()),
        invariant_draws: content.invariants.iter().any(|i| i.condition.expr().draws()),
        stabilization_reads_tick: content.stabilization.iter().any(|r| {
            r.boundary.applies_at(crate::general::Boundary::Tick)
                && (r.condition.depends_on_tick() || r.effects.iter().any(|f| f.args.values().any(|x| x.depends_on_tick())))
        }),
    }
}

fn index_rules(content: &Content, labels: &nexus::Labels) -> RuleIndex {
    let mut index: nexus::KeyMap<nexus::hook::HookKey, Vec<usize>> = Default::default();
    for (ri, rule) in content.rules.iter().enumerate() {
        match &rule.trigger_kind {
            crate::rules::RuleTrigger::Event(t) | crate::rules::RuleTrigger::StateTransition { event_type: t } => {
                index.entry(nexus::hook::HookKey::event(labels.intern(t))).or_default().push(ri)
            }
            _ => {}
        }
    }
    index.into_iter().map(|(key, rules)| (key, rules.into())).collect()
}

/// The rules a scheduled or a host trigger fires, by their position in the content, in content order: the same
/// shape as [`RuleIndex`] for the triggers that are not events. A tick's scheduled rules and a host trigger's
/// rules are one lookup, not a walk of every rule. Built at load, and rebuilt when a world joins a wire's label
/// space.
#[derive(Clone, Default)]
struct TriggerIndex {
    scheduled: std::sync::Arc<[usize]>,
    host: nexus::KeyMap<Label, std::sync::Arc<[usize]>>,
}

fn index_stabilization_watch(content: &Content, labels: &nexus::Labels) -> BTreeMap<(Label, Label), Vec<usize>> {
    let mut index: BTreeMap<(Label, Label), Vec<usize>> = BTreeMap::new();
    for (pos, rule) in content.stabilization.iter().enumerate() {
        let Some(fields) = &rule.watches else { continue };
        let t = labels.intern(&rule.entity_type);
        for field in fields {
            index.entry((t, labels.intern(field))).or_insert_with(Vec::new).push(pos);
        }
    }
    index
}

fn index_triggers(content: &Content, labels: &nexus::Labels) -> TriggerIndex {
    let mut scheduled = Vec::new();
    let mut host: nexus::KeyMap<Label, Vec<usize>> = Default::default();
    for (ri, rule) in content.rules.iter().enumerate() {
        match &rule.trigger_kind {
            crate::rules::RuleTrigger::Scheduled { .. } => scheduled.push(ri),
            crate::rules::RuleTrigger::Host(n) => host.entry(labels.intern(n)).or_default().push(ri),
            _ => {}
        }
    }
    TriggerIndex { scheduled: scheduled.into(), host: host.into_iter().map(|(key, rules)| (key, rules.into())).collect() }
}

/// The observer policy of an event only those present saw (NEXUS 8). Its payload lists them in `witnesses`
/// (world individual ids) and says where in `witnessed_at`. The name and the rule are NEXUS's; the engine uses them.
pub use nexus::provider::WITNESSED;
/// The observer policy every observer may read. It is the visibility of an event that names no other.
pub const PUBLIC: &str = nexus::provider::PUBLIC_POLICY;

/// Whether `observer` may read `event`: NEXUS's one rule (policy held, or witnessed and named).
pub use nexus::provider::event_readable;

fn rev_string(r: u64) -> String {
    format!("r{r}")
}

/// The string field `k` of a record value, or the empty string.
fn s_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

impl World {
    /// How many stabilization conditions this world has evaluated since it was made: a diagnostics measure,
    /// never state. What the sparse-work check reads (a watched rule's evaluations follow the changed cells, a
    /// fallback rule's the population).
    pub fn stabilization_evaluations(&self) -> u64 {
        self.stabilization_evals
    }

    /// The ids of the rules an event of this type triggers, in content order (what the reaction phase fires for it).
    pub fn rules_triggered_by(&self, event_type: &str) -> Vec<String> {
        self.rules_watching(event_type).map(|ix| ix.iter().map(|&ri| self.content.rules[ri].id.clone()).collect()).unwrap_or_default()
    }

    /// The rules filed under the key of the event type `event_type`: found by the type's label.
    fn rules_watching(&self, event_type: &str) -> Option<&std::sync::Arc<[usize]>> {
        self.rules_by_event.get(&nexus::hook::HookKey::event(self.state.label(event_type)?))
    }

    pub fn create(cfg: WorldConfig, content: Content) -> Result<World> {
        Self::create_in(cfg, content, nexus::Labels::default())
    }

    /// A new world whose names are numbered in `labels`: the label space a composition shares between its engines
    /// (NEXUS), so that a label in a message means the same row here as where it was written. The content is
    /// compiled for that space here, once (`Content::compile`).
    pub fn create_in(cfg: WorldConfig, mut content: Content, labels: nexus::Labels) -> Result<World> {
        nexus::QualifiedId::parse(&format!("edict:{}", cfg.world_id))?;
        let mut state = State::new_in(&cfg.world_id, cfg.seed, labels);
        content.compile(&state.labels);
        state.lay_out(&content.entity_types);
        let rules_by_event = index_rules(&content, &state.labels);
        let triggers = index_triggers(&content, &state.labels);
        let stab_watch = index_stabilization_watch(&content, &state.labels);
        let flags = content_flags(&content);
        Ok(World {
            cfg,
            content,
            state,
            journal: Vec::new(),
            log: Vec::new(),
            log_accepted: Vec::new(),
            tick_events: 0,
            modules: ModuleRegistry::default(),
            traces: Vec::new(),
            rule_traces: Vec::new(),
            decision_hook: None,
            decision_observer: Observer::unrestricted("edict:decision"),
            current_phase: 0,
            decision_leases: nexus::LeaseManager::new(),
            rules_by_event,
            triggers,
            stab_watch,
            stabilization_evals: 0,
            flags,
            history_checkpoints: BTreeMap::new(),
            pinned: None,
            retention_ticks: None,
            history_cache: std::cell::RefCell::new(None),
            lineage_index: std::cell::RefCell::new(LineageIndex::default()),
            journal_base: 0,
            prior_events: BTreeMap::new(),
            ledger_base: Ok(BTreeMap::new()),
            restored_from_tick: None,
            recorded_decisions: BTreeMap::new(),
            fault: None,
            commit_points: 0,
            settled: None,
        })
    }

    // ---------------------------------------------------------------- Addendum 01: general-purpose state
    //
    // Collections, active rule instances, procedure windows and pending operations are state, changed only by the
    // commands of `crate::general` through the transaction manager (ED-A004): a command queued for a tick, a rule
    // or action effect, or a request at a procedure boundary (`Self::resolve_boundary`). What follows reads them.

    /// The current incarnation of a record (E3.3): 1 until a collection it enters renews it.
    pub fn incarnation_of(&self, entity_id: &str) -> u64 {
        crate::ext::incarnation_of(&self.state, entity_id)
    }

    /// Whether `entity_id` is still the incarnation a reference names (E3.3, ED-AT-05).
    pub fn validate_incarnation(&self, entity_id: &str, expected: u64) -> Result<()> {
        crate::ext::validate_incarnation(&self.state, entity_id, expected)
    }

    /// The active rule instances, in the order they were activated (`core:activate_rule`; E4.2).
    pub fn active_rules(&self) -> Vec<crate::ext::ActiveRule> {
        crate::general::active_rules(&self.state)
    }

    /// A derived value: `base_value` with the active rule instances that modify `field` of `entity_id` applied in
    /// precedence order (E4.3). Nothing is stored; a deactivated rule or an inactive source no longer counts.
    pub fn compute_derived(&self, entity_id: &str, field: &str, base_value: i64) -> i64 {
        crate::ext::compute_derived(&self.state, entity_id, field, base_value, &self.active_rules())
    }

    /// A cost after the active cost modifiers, or the restriction that forbids the operation (E5.2 stages 3-4).
    pub fn evaluate_cost(&self, op_type: &str, actor: Option<&str>, base_cost: i64) -> Result<i64> {
        crate::ext::evaluate_cost_and_restrictions(&self.state, op_type, actor, base_cost, &self.active_rules())
    }

    /// A proposed event after the active replacement and prevention rules (E5.3).
    pub fn resolve_proposed(&self, proposal: crate::ext::ProposedEvent) -> crate::ext::ProposedEvent {
        crate::ext::resolve_proposed_event(&self.state, proposal, &self.active_rules())
    }

    /// `read_windows` (E12.1): the procedure windows, each as `observer` may read it (windows are public).
    pub fn read_windows(&self, _observer: &Observer) -> Vec<Value> {
        self.state.recs(crate::general::WINDOWS).map(|(_, w)| w.clone()).collect()
    }

    /// `read_pending_operations` (E12.1): the pending operations, a concealed declaration showing `observer` who
    /// declared it and nothing of what, unless the observer is its actor (E8).
    pub fn read_pending_operations(&self, observer: &Observer) -> Vec<Value> {
        self.state.recs(crate::general::PENDING).map(|(_, o)| crate::general::pending_view(o, observer)).collect()
    }

    /// A collection instance as `observer` may see it (E3.2): in full under its definition's policy, else what the
    /// definition shows others (its size, or its members in canonical order), else `NOT_AUTHORISED` without
    /// saying whether it exists.
    pub fn read_collection(&self, id: &str, observer: &Observer) -> Result<Value> {
        crate::general::collection_view(&self.state, &self.content, id, observer)
            .ok_or_else(|| NexusError::new(ErrorCode::NotAuthorised, format!("{id} is not readable by {}", observer.id)))
    }

    /// `resolve_boundary` (Addendum 01 E7.2, E12.1): a procedure boundary between ticks. The clock does not move
    /// (ED-A017: "Several operation boundaries may share a logical tick"); the committed revision and the event
    /// sequence increase. One atomic unit:
    /// 1. each request, in order, is admitted like a command (issuer, schema, epoch, expected revision, an actor
    ///    acting for itself) and applied at once through the transaction manager; it must be one of
    ///    [`crate::general::BOUNDARY_COMMANDS`]. Each gets its receipt; a rejected or failed request changes
    ///    nothing and does not stop the others (ED-AT-18). An identical retry returns the recorded receipt;
    /// 2. every open window then settles, as far as `work_limit` settlement steps allow: concealed declarations
    ///    are revealed when every actor has declared or passed, the next pending operation resolves in the
    ///    procedure's order (revalidated first: its targets' incarnations and its class's resume condition), a
    ///    step with nothing pending advances, and a window past its last step closes;
    /// 3. after the requests and after each settlement step, the stabilization rules declared for the procedure
    ///    boundary run to quiescence and the reactions to what was committed are processed (E5.2 stages 8-9);
    /// 4. the content invariants are checked at the end.
    ///
    /// A stabilization that does not settle within its limit, a broken invariant or an internal error aborts the
    /// whole unit: state, journal, streams and receipts are as they were (ED-A027). The boundary is logged as one
    /// accepted input (`core:resolve_boundary` with its requests and limit) so a replay reproduces it at its tick.
    /// A world whose content declares no procedure refuses it with `MISSING_CAPABILITY`.
    pub fn resolve_boundary(&mut self, requests: &[Intent], work_limit: Option<u64>) -> Result<BoundaryResult> {
        if self.content.procedures.is_empty() {
            return Err(NexusError::new(ErrorCode::MissingCapability, "this world's content declares no procedure: there is no procedure boundary"));
        }
        self.commit_points = 0;
        let backup = (self.state.clone(), self.journal.len(), self.modules.clone(), self.rule_traces.len(), self.tick_events, self.current_phase);
        let revision_before = self.state.revision;
        let first_event = self.state.next_event_seq;
        match self.boundary_inner(requests, work_limit) {
            Ok((receipts, steps, complete)) => {
                let events: Vec<String> = (first_event..self.state.next_event_seq).map(|n| format!("event:{n}")).collect();
                if self.state.revision != revision_before || !requests.is_empty() {
                    self.log.push(boundary_log_entry(requests, work_limit, self.state.tick, revision_before));
                    self.log_accepted.push(self.state.tick);
                }
                self.settled = None;
                self.current_phase = backup.5;
                self.tick_events = backup.4;
                let waiting = self.state.recs(crate::general::WINDOWS).filter(|(_, w)| s_of(w, "status") == "open").map(|(k, _)| k.to_string()).collect();
                Ok(BoundaryResult { tick: self.state.tick, revision_before, revision: self.state.revision, receipts, events, steps, complete, waiting })
            }
            Err(e) => {
                self.state = backup.0;
                self.truncate_journal(backup.1);
                self.modules = backup.2;
                self.rule_traces.truncate(backup.3);
                self.tick_events = backup.4;
                self.current_phase = backup.5;
                Err(e)
            }
        }
    }

    fn boundary_inner(&mut self, requests: &[Intent], work_limit: Option<u64>) -> Result<(Vec<Receipt>, u64, bool)> {
        self.tick_events = 0;
        self.current_phase = 0;
        let mut queue: VecDeque<(u64, u32)> = VecDeque::new();
        let mut receipts = Vec::new();
        for r in requests {
            let hash = r.payload_hash();
            if let Some(st) = self.state.receipts.get(&r.operation_id) {
                receipts.push(if st.payload_hash == hash {
                    st.receipt.clone()
                } else {
                    Receipt::rejected(&r.operation_id, &NexusError::new(ErrorCode::DuplicateConflict, format!("{} reused with a different payload", r.operation_id)))
                });
                continue;
            }
            if let Err(e) = self.check_retired(&r.operation_id) {
                receipts.push(Receipt::rejected(&r.operation_id, &e));
                continue;
            }
            let receipt = match self.admit_boundary(r) {
                Err(e) => Receipt::rejected(&r.operation_id, &e),
                Ok(actor) => {
                    let outcome = self.causes_of(&r.parameters).and_then(|causes| {
                        let op = Op::parse(&r.action_type, &r.parameters)?;
                        self.transact(&[op], &causes, Some(r.operation_id.clone()), actor, domain::REASON_COMMAND)
                    });
                    let mut receipt = Receipt::new(&r.operation_id, Status::Completed);
                    match outcome {
                        Ok(events) => {
                            receipt.event_refs = events.iter().map(|e| e.event_id.clone()).collect();
                            queue.extend(events.into_iter().map(|e| (e.sequence, 0)));
                        }
                        Err(e) if e.code == ErrorCode::Internal => return Err(e),
                        Err(e) => {
                            receipt.status = Status::Failed;
                            receipt.code = Some(e.code);
                            receipt.message = e.message;
                        }
                    }
                    receipt.authority_revision = Some(self.revision());
                    receipt
                }
            };
            self.state.receipts.insert(r.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: receipt.clone() });
            receipts.push(receipt);
        }
        self.settle_unit(crate::general::Boundary::Procedure, queue)?;
        let limit = work_limit.unwrap_or(DEFAULT_BOUNDARY_WORK);
        let mut steps = 0u64;
        let mut complete = true;
        'settle: loop {
            let open: Vec<String> = self.state.recs(crate::general::WINDOWS).filter(|(_, w)| s_of(w, "status") == "open").map(|(k, _)| k.to_string()).collect();
            for wid in open {
                let next = crate::general::settlement(&self.state, &self.content, &wid)?;
                if next == crate::general::Settlement::Wait {
                    continue;
                }
                if steps >= limit {
                    complete = false;
                    break 'settle;
                }
                let events = self.settle_window(&wid, next)?;
                steps += 1;
                self.settle_unit(crate::general::Boundary::Procedure, events.into_iter().map(|e| (e, 0)).collect())?;
                continue 'settle;
            }
            break;
        }
        self.check_content_invariants()?;
        Ok((receipts, steps, complete))
    }

    /// Admits a request at a procedure boundary: what [`Self::admit`] checks of a command, except that it applies
    /// now (an effective tick, if named, is this one), and an actor named by the request acts for itself.
    fn admit_boundary(&self, r: &Intent) -> Result<Option<String>> {
        if !crate::general::BOUNDARY_COMMANDS.contains(&r.action_type.as_str()) {
            return Err(bad(&format!("a procedure boundary accepts {}, not {}", crate::general::BOUNDARY_COMMANDS.join(", "), r.action_type)));
        }
        if !self.cfg.authorised_issuers.is_empty() && !self.cfg.authorised_issuers.contains(&r.issuer_id) {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("issuer {} is not authorised", r.issuer_id)));
        }
        if r.schema_version != 1 {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "unsupported command schema version"));
        }
        if let Some(t) = r.effective_tick {
            if t != self.state.tick {
                return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("a boundary request applies at tick {}, not {t}", self.state.tick)));
            }
        }
        if let Some(rev) = r.expected_revisions.get(&self.instance_id()) {
            if rev != &self.revision() {
                return Err(NexusError::new(ErrorCode::RevisionConflict, format!("expected {rev}, world is at {}", self.revision())));
            }
        }
        let named = r.parameters.get("actor").and_then(Value::as_str).filter(|s| !s.is_empty());
        if let (Some(by), Some(named)) = (r.actor_ref.as_deref(), named) {
            if by != named {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{by} cannot act as {named}")));
            }
        }
        self.lease_fence(r)?;
        Op::parse(&r.action_type, &r.parameters)?;
        Ok(r.actor_ref.clone().or_else(|| named.map(str::to_string)))
    }

    /// Takes one settlement step of an open window and commits it; returns the events committed.
    fn settle_window(&mut self, wid: &str, next: crate::general::Settlement) -> Result<Vec<u64>> {
        use crate::general::Settlement;
        let corr = Some(wid.to_string());
        let pend = match next {
            Settlement::Wait => return Ok(Vec::new()),
            Settlement::Reveal(ids) => crate::general::reveal(&mut self.state, wid, &ids),
            Settlement::Advance(step) => crate::general::advance(&mut self.state, wid, &step),
            Settlement::Close => crate::general::close(&mut self.state, &self.content, wid, "closed", "procedure_complete")?,
            Settlement::Resolve(id) => return self.resolve_pending(wid, &id),
        };
        self.state.revision += 1;
        Ok(self.commit(pend, &[], corr, None)?.into_iter().map(|e| e.sequence).collect())
    }

    /// Resolves one pending operation (E7.1): revalidated, then its operation (a content action or a command) runs
    /// as the operation's actor in a transaction of its own. Completed with the events it committed, or failed with
    /// why: a failed operation changes nothing, and its paid cost stays paid (E5.2). Its outcome is caused by the
    /// event that accepted or revealed it.
    fn resolve_pending(&mut self, wid: &str, id: &str) -> Result<Vec<u64>> {
        let op = self.state.rec(crate::general::PENDING, id).cloned().ok_or_else(|| state::unknown(id))?;
        let actor = s_of(&op, "actor").to_string();
        let action = s_of(&op, "definition").to_string();
        let params = op.get("parameters").cloned().unwrap_or_else(|| Value::Map(BTreeMap::new().into()));
        let cause: Vec<String> = Self::latest_event(&self.journal, &self.prior_events, |e| {
            matches!(e.event_type.as_str(), "operation.accepted" | "operation.revealed") && e.subject_ids.first().map(String::as_str) == Some(id)
        })
        .into_iter()
        .collect();
        let outcome = crate::general::revalidate(&mut self.state, &self.content, id).and_then(|_| match self.content.action(&action).cloned() {
            Some(mut act) => {
                std::sync::Arc::make_mut(&mut act).required_capabilities.clear();
                let ai = AutonomousIntent { intent_id: id.to_string(), actor_id: actor.clone(), action_id: action.clone(), parameters: params.clone(), priority: 0, due_tick: self.state.tick };
                let draws = act.draws || self.flags.invariant_draws;
                self.with_streams_restored_on_failure(draws, |w| w.content_action_ops(&act, &ai).and_then(|ops| w.transact(&ops, &cause, Some(id.to_string()), Some(actor.clone()), domain::REASON_COMMAND)))
            }
            None => Op::parse(&action, &params).and_then(|o| self.transact(&[o], &cause, Some(id.to_string()), Some(actor.clone()), domain::REASON_COMMAND)),
        });
        if let Err(e) = &outcome {
            if e.code == ErrorCode::Internal {
                return Err(e.clone());
            }
        }
        let mut committed: Vec<u64> = outcome.as_ref().map(|evs| evs.iter().map(|e| e.sequence).collect()).unwrap_or_default();
        let mut pend = crate::general::finish(&mut self.state, &self.content, id, outcome.map(|evs| evs.into_iter().map(|e| e.event_id.clone()).collect()))?;
        pend.extend(crate::general::after_resolution(&mut self.state, &self.content, wid)?);
        self.state.revision += 1;
        committed.extend(self.commit(pend, &cause, Some(id.to_string()), Some(actor))?.into_iter().map(|e| e.sequence));
        Ok(committed)
    }

    /// The end of a unit's resolution (E5.2 stages 8-9; E6): the stabilization rules declared for `at` run until
    /// none applies, and the reactions to what was committed (and to what stabilization commits) are processed,
    /// until neither has work. Bounded: the stabilization limits of each rule, and the reaction limits.
    fn settle_unit(&mut self, at: crate::general::Boundary, mut queue: VecDeque<(u64, u32)>) -> Result<()> {
        loop {
            if !queue.is_empty() {
                self.react(std::mem::take(&mut queue))?;
            }
            let stabilized = self.stabilize(at)?;
            if stabilized.is_empty() {
                return Ok(());
            }
            queue.extend(stabilized.into_iter().map(|e| (e, 0)));
        }
    }

    /// Runs the stabilization rules declared for boundary `at` to quiescence (ED-A015). Each round evaluates every
    /// condition from one snapshot, takes the lowest group with a rule that applies, and applies that group's
    /// effects for each entity it applies to in one transaction, with a `stabilization.applied` event for each;
    /// then every condition is evaluated again. A rule that applies in more rounds than its `max_iterations`
    /// is `WORK_LIMIT_REACHED`, and the caller aborts the unit (ED-A027: no partial mandatory result).
    /// Routes a stretch of the changed-cell log: the entries a rule of this boundary watches become that rule's
    /// waiting pairs; the entries only another boundary's rules watch are kept, for the log to give them. An
    /// entry nothing watches is dropped.
    fn route_changed(&self, log: Vec<(Label, Label)>, local_of: &[Option<usize>]) -> (BTreeMap<usize, BTreeSet<Label>>, Vec<(Label, Label)>) {
        let mut due: BTreeMap<usize, BTreeSet<Label>> = BTreeMap::new();
        let mut keep = Vec::new();
        for (subject, field) in log {
            let Some(etype) = self.state.entities.get(subject).map(|e| e.etype) else { continue };
            let positions: Vec<usize> = self.stab_watch.get(&(etype, field)).into_iter().flatten().cloned().collect();
            if positions.is_empty() {
                continue;
            }
            let mut kept = false;
            for pos in &positions {
                match local_of.get(*pos).copied().flatten() {
                    Some(local) => {
                        due.entry(local).or_default().insert(subject);
                    }
                    None => {
                        kept = true;
                    }
                }
            }
            if kept {
                keep.push((subject, field));
            }
        }
        (due, keep)
    }
    fn stabilize(&mut self, at: crate::general::Boundary) -> Result<Vec<u64>> {
        // The rules of this boundary, shared (as every rule and action definition is), not copied per call.
        let rules: Vec<std::sync::Arc<crate::general::StabilizationRule>> = self.content.stabilization.iter().filter(|r| r.boundary.applies_at(at)).cloned().collect();
        if rules.is_empty() {
            return Ok(Vec::new());
        }
        // The content position of each rule of this boundary: what routes a changed cell to the rules of this
        // boundary alone, leaving the entries bound for another boundary in the log for it.
        let local_of: Vec<Option<usize>> = self.content.stabilization.iter().map(|r| rules.iter().position(|x| std::sync::Arc::ptr_eq(x, r))).collect();
        let mut rounds: BTreeMap<String, i64> = BTreeMap::new();
        let mut committed = Vec::new();
        // The pairs waiting to be evaluated: the cells changed since the last quiescence, routed to the rules of
        // this boundary that watch them (the entries bound for another boundary stay in the log for it). A pair
        // leaves the waiting set when it is evaluated and its condition is false; a pair that applied returns to
        // it, as the rounds that follow re-evaluate what applied (a rule that never settles reaches its
        // `max_iterations` and aborts the unit, ED-A027). A pair of a rule the group order has not reached yet
        // stays where it is.
        let log = std::mem::take(&mut self.state.changed_cells);
        let (mut pending, keep) = self.route_changed(log, &local_of);
        self.state.changed_cells = keep;
        loop {
            // One snapshot: no effect is applied until every condition is evaluated. A condition that draws draws
            // from the world's stream, as any rule condition does, and the unit's rollback puts the draw back.
            // The marks made since the last round -- this round's effects are the next round's due -- join the
            // waiting pairs. Every subject of a rule whose condition reads what the watcher cannot see is
            // evaluated, as it always was. The binding a subject is evaluated against is the one its effects are
            // applied with.
            let log = std::mem::take(&mut self.state.changed_cells);
            let (fresh, keep) = self.route_changed(log, &local_of);
            self.state.changed_cells = keep;
            for (r, ids) in fresh {
                pending.entry(r).or_default().extend(ids);
            }
            // The binding carries the subject as a slot beside its event, so a condition compiled for its rule's
            // declared type reads the entity's columns straight from the population (crate::compiled).
            let entity_slot = self.state.intern("entity");
            let mut group: Option<(i64, Vec<(usize, Label, std::sync::Arc<str>, Event)>)> = None;
            for (ri, r) in rules.iter().enumerate() {
                if group.as_ref().is_some_and(|(g, _)| r.group > *g) {
                    break;
                }
                let Some(t) = self.state.label(&r.entity_type) else { continue };
                // Every subject of the type for a fallback rule; the routed ones, in canonical order, for a
                // watched one.
                let subjects: Vec<(Label, std::sync::Arc<str>)> = if r.watches.is_none() {
                    self.state.entities_of(t).into_iter().filter(|e| e.active).map(|e| (e.id, self.state.name(e.id))).collect()
                } else {
                    // The waiting pairs of this rule, taken out of the waiting set: a false verdict leaves them,
                    // a true one returns them with the apply. In canonical order.
                    let mut ids: Vec<Label> = pending.remove(&ri).unwrap_or_default().into_iter().collect();
                    {
                        let space = self.state.labels.read();
                        ids.sort_by_key(|l| space.rank(*l));
                    }
                    ids.into_iter().filter_map(|id| self.state.entities.get(id).filter(|e| e.active).map(|e| (id, self.state.name(e.id)))).collect()
                };
                for (who_id, who) in subjects {
                    let b = crate::general::binding(self.state.tick, "stabilization", Value::map([("entity", (&*who).into()), ("rule", r.id.as_str().into())]), vec![who.to_string()]);
                    let slots = [(entity_slot, Cell::Label(who_id))];
                    let ctx = Ctx { event: Some(&b), slots: &slots };
                    self.stabilization_evals += 1;
                    if r.condition.run(&mut self.state, &ctx).map_err(|e| NexusError::new(e.code, format!("stabilization {}: {}", r.id, e.message)))? == Cell::Bool(true) {
                        group.get_or_insert_with(|| (r.group, Vec::new())).1.push((ri, who_id, who, b));
                    }
                }
            }
            let Some((_, applies)) = group else { return Ok(committed) };
            // What applied returns to the waiting set: the rounds that follow re-evaluate it, as stabilization
            // always has (a rule that keeps applying reaches its max_iterations and aborts the unit).
            for (ri, who_id, _, _) in &applies {
                pending.entry(*ri).or_default().insert(*who_id);
            }
            let mut ops = Vec::new();
            for (ri, _, who, b) in &applies {
                let r = &rules[*ri];
                let round = rounds.entry(r.id.clone()).or_insert(0);
                if *round >= r.max_iterations {
                    return Err(NexusError::new(
                        ErrorCode::WorkLimitReached,
                        format!("stabilization {} still applies after {} rounds; the unit is aborted and nothing of it is committed", r.id, r.max_iterations),
                    ));
                }
                for f in &r.effects {
                    ops.push(f.instantiate(&mut self.state, b).map_err(|e| NexusError::new(e.code, format!("stabilization {}: {}", r.id, e.message)))?);
                }
                ops.push(Op::Emit {
                    event_type: "stabilization.applied".into(),
                    payload: Value::map([("rule", r.id.as_str().into()), ("entity", (&**who).into()), ("round", (*round + 1).into())]),
                    subjects: vec![(**who).to_string()],
                    visibility: PUBLIC.into(),
                });
            }
            for (ri, _, _, _) in &applies {
                *rounds.get_mut(&rules[*ri].id).unwrap() += 1;
            }
            // A failed mandatory effect fails the unit.
            let evs = self.transact(&ops, &[], None, None, domain::REASON_RULE)?;
            committed.extend(evs.into_iter().map(|e| e.sequence));
        }
    }

    /// The content invariants hold now (Addendum 01 E6), evaluated on a copy so nothing is drawn or written.
    fn check_content_invariants(&self) -> Result<()> {
        if self.content.invariants.is_empty() {
            return Ok(());
        }
        crate::general::check_content_invariants(&mut self.state.clone(), &self.content)
    }

    /// Registers a decision provider for `scope`, rejecting overlapping authority (E9, ED-A020).
    pub fn register_decision_provider(&mut self, scope: &str, provider_id: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.grant(scope, provider_id)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Registers a decision or execution provider for the disjoint operation partition `(scope, operation)` (E9,
    /// ED-A020; NEXUS 7, 9). Coexists with a whole-actor lease on `scope` and with other partitions of `scope`.
    pub fn register_decision_provider_scoped(&mut self, scope: &str, operation: &str, provider_id: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.grant_scoped(scope, operation, provider_id)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Transfers decision authority at a safe boundary, revoking old epoch and granting a higher epoch (ED-AT-24).
    pub fn transfer_decision_authority(&mut self, scope: &str, new_provider_id: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.transfer(scope, new_provider_id)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Transfers authority for the disjoint operation partition `(scope, operation)` at a safe boundary, revoking the
    /// old epoch and granting a strictly higher epoch (ED-A020, ED-AT-24, I-14).
    pub fn transfer_decision_authority_scoped(&mut self, scope: &str, operation: &str, new_provider_id: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.transfer_scoped(scope, operation, new_provider_id)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Revokes the active whole-actor decision lease for `scope` (I-14).
    pub fn revoke_decision_provider(&mut self, scope: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.revoke(scope)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Revokes the active partitioned lease for `(scope, operation)` (ED-A020, I-14). Once revoked, stale epochs
    /// cannot commit and the operation returns to the actor's active whole-actor authority if one stands.
    pub fn revoke_decision_provider_scoped(&mut self, scope: &str, operation: &str) -> Result<nexus::Lease> {
        let lease = self.decision_leases.revoke_scoped(scope, operation)?;
        self.log_lease(&lease);
        Ok(lease)
    }

    /// Records a lease the world granted, transferred or revoked as an accepted input ([`DECISION_LEASE`]).
    fn log_lease(&mut self, lease: &nexus::Lease) {
        let tick = self.state.tick;
        let v = Value::map([
            ("scope", lease.scope.as_str().into()),
            ("holder", lease.holder.as_str().into()),
            ("epoch", (lease.epoch as i64).into()),
            ("active", lease.active.into()),
        ]);
        self.log_input(DECISION_LEASE, Value::map([("lease", v)]), tick, tick);
    }

    /// The command fence of a leased actor or operation partition (NEXUS 9: "Validate an execution epoch at the actual
    /// commit boundary, not only at dispatch"; AUTH-005; ED-A020; I-14; Addendum 01 E7.2, E5.2 stage 1): looks up the
    /// effective lease for `(actor, fence_action)` (an active operation partition first, an active whole-actor lease
    /// second, then any revoked partition or whole-actor lease so stale epochs stay fenced). For procedure-boundary
    /// commands (`core:pass_window`, `core:submit_operation`, ...), the acting actor is `actor_ref` or
    /// `parameters.actor`, and `core:submit_operation` also respects an operation partition on its inner `operation`
    /// when `core:submit_operation` itself has no active partition. Checked at `admit`, `execute`, and
    /// `admit_boundary`, so an epoch a transfer or revocation ended commits nothing.
    fn lease_fence(&self, intent: &Intent) -> Result<()> {
        let is_boundary = crate::general::BOUNDARY_COMMANDS.contains(&intent.action_type.as_str());
        let named = is_boundary
            .then(|| intent.parameters.get("actor").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .flatten();
        if let (Some(by), Some(named)) = (intent.actor_ref.as_deref(), named) {
            if by != named {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{by} cannot act as {named}")));
            }
        }
        let Some(actor) = intent.actor_ref.as_deref().or(named) else { return Ok(()) };
        let fence_action = if intent.action_type == "core:submit_operation"
            && !self.decision_leases.current_scoped(actor, &intent.action_type).is_some_and(|l| l.active)
        {
            intent
                .parameters
                .get("operation")
                .and_then(Value::as_str)
                .filter(|op| !op.is_empty() && self.decision_leases.current_scoped(actor, op).is_some())
                .unwrap_or(&intent.action_type)
        } else {
            &intent.action_type
        };
        let Some(lease) = self.decision_leases.effective(actor, fence_action) else { return Ok(()) };
        // A reservation taken or given back through the contract (nexus::ReservationProvider) is made under the
        // lease epoch the caller holds for the actor, whoever the holder is: the reservation carries the epoch and
        // not the holder (NEXUS 13), so the fence checks the epoch of the actor's lease and that it is active.
        if intent.issuer_id == RESERVATION_ISSUER {
            match intent.execution_epoch {
                Some(epoch) if lease.epoch == epoch && lease.active => return Ok(()),
                Some(epoch) => {
                    return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{} is decided by {} at epoch {}; a reservation under epoch {epoch} is refused", lease.scope, lease.holder, lease.epoch)));
                }
                None => return Err(NexusError::new(ErrorCode::NotAuthorised, format!("a reservation for {} carries no lease epoch", lease.scope))),
            }
        }
        match intent.execution_epoch {
            Some(epoch) => self.decision_leases.validate(&lease.scope, &intent.issuer_id, epoch),
            None if lease.active && lease.holder != intent.issuer_id => Err(NexusError::new(
                ErrorCode::NotAuthorised,
                format!("{} is decided by {} at epoch {}; a command for it from {} carries no execution epoch", lease.scope, lease.holder, lease.epoch, intent.issuer_id),
            )),
            None => Ok(()),
        }
    }

    /// Whether the reference decision module stands down for `actor` as a whole: another authority holds the
    /// whole-actor lease and no active operation partition is explicitly assigned to the reference module.
    fn reference_stands_down_for_actor(&self, actor: &str) -> bool {
        self.decision_leases.current(actor).is_some_and(|l| l.active && l.holder != REFERENCE_DECISION_MODULE)
            && !self.decision_leases.partitions_of(actor).any(|l| l.active && l.holder == REFERENCE_DECISION_MODULE)
    }

    /// Whether another active authority holds the effective lease for `(actor, action_id)` (ED-A020): the reference
    /// decision module stands down for the whole actor when another holds its whole scope, and for a scoped lease
    /// only for the operations in that scope.
    fn reference_stands_down_for(&self, actor: &str, action_id: &str) -> bool {
        self.decision_leases.effective(actor, action_id).is_some_and(|l| l.active && l.holder != REFERENCE_DECISION_MODULE)
    }

    pub fn validate_decision_epoch(&self, scope: &str, provider_id: &str, epoch: u64) -> Result<()> {
        self.decision_leases.validate(scope, provider_id, epoch)
    }

    pub fn validate_decision_epoch_scoped(&self, scope: &str, operation: &str, provider_id: &str, epoch: u64) -> Result<()> {
        self.decision_leases.validate_scoped(scope, operation, provider_id, epoch)
    }

    /// Detaches the decision hook, so the reference decision module decides alone.
    pub fn clear_decision_hook(&mut self) {
        self.decision_hook = None;
    }

    pub fn set_decision_hook(&mut self, hook: Box<dyn DecisionHook>) {
        self.decision_hook = Some(hook);
    }

    /// Parses `{scope, provider, operations?}` for `core:register_decision_provider` and
    /// `core:revoke_decision_provider`. Absent or null `operations` means the whole actor; otherwise a non-empty list
    /// of non-empty operation names accepted by [`nexus::LeaseManager::scoped_key`], deduplicated in order.
    fn parse_decision_provider_params(intent: &Intent) -> Result<(String, String, Option<Vec<String>>)> {
        let text = |k: &str| intent.parameters.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let (Some(scope), Some(provider)) = (text("scope"), text("provider")) else {
            return Err(NexusError::new(ErrorCode::InvalidSchema, "a decision provider command names a scope and a provider"));
        };
        if scope.contains(nexus::provider::LEASE_SCOPE_SEP) {
            return Err(NexusError::new(
                ErrorCode::InvalidSchema,
                format!("decision provider scope must not contain '{}'", nexus::provider::LEASE_SCOPE_SEP),
            ));
        }
        let operations = match intent.parameters.get("operations") {
            None | Some(Value::Null) => None,
            Some(Value::List(list)) if !list.is_empty() => {
                let mut seen = BTreeSet::new();
                let mut ops = Vec::with_capacity(list.len());
                for entry in list {
                    let op = entry
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "operations must be a non-empty list of operation names"))?;
                    nexus::LeaseManager::scoped_key(&scope, op)?;
                    if seen.insert(op.to_string()) {
                        ops.push(op.to_string());
                    }
                }
                Some(ops)
            }
            Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "operations must be a non-empty list of operation names")),
        };
        Ok((scope, provider, operations))
    }

    fn is_decision_provider_command(action_type: &str) -> bool {
        action_type == nexus::contract::REGISTER_DECISION_PROVIDER_ACTION
            || action_type == nexus::contract::REVOKE_DECISION_PROVIDER_ACTION
    }

    /// Read-only pre-check for `core:register_decision_provider {scope, provider, operations?}`: shared by
    /// `submit_command` and `Provider::validate`.
    fn check_register_decision_provider(&self, intent: &Intent) -> Result<(String, String, Option<Vec<String>>)> {
        let (scope, provider, operations) = Self::parse_decision_provider_params(intent)?;
        if !self.cfg.profile.supports_society() {
            return Err(NexusError::new(ErrorCode::MissingCapability, format!("profile {} does not activate society command {}", self.cfg.profile.as_str(), intent.action_type)));
        }
        if self.state.rec("individuals", &scope).is_none()
            && self.state.rec("institutions", &scope).is_none()
            && self.state.entity(&scope).is_none()
        {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("{scope} is not an individual, institution or entity of this world")));
        }
        match &operations {
            None => {
                if let Some(l) = self.decision_leases.current(&scope) {
                    if l.active && l.holder != provider {
                        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{scope} is decided by {} at epoch {}; a transfer is a boundary's work", l.holder, l.epoch)));
                    }
                }
            }
            Some(ops) => {
                for op in ops {
                    if let Some(l) = self.decision_leases.current_scoped(&scope, op) {
                        if l.active && l.holder != provider {
                            return Err(NexusError::new(
                                ErrorCode::DuplicateConflict,
                                format!("{} is decided by {} at epoch {}; a transfer is a boundary's work", l.scope, l.holder, l.epoch),
                            ));
                        }
                    }
                }
            }
        }
        Ok((scope, provider, operations))
    }

    /// Read-only pre-check for `core:revoke_decision_provider {scope, provider, operations?}`: shared by
    /// `submit_command` and `Provider::validate`.
    fn check_revoke_decision_provider(&self, intent: &Intent) -> Result<(String, String, Option<Vec<String>>)> {
        let (scope, provider, operations) = Self::parse_decision_provider_params(intent)?;
        if !self.cfg.profile.supports_society() {
            return Err(NexusError::new(ErrorCode::MissingCapability, format!("profile {} does not activate society command {}", self.cfg.profile.as_str(), intent.action_type)));
        }
        let check = |lease: Option<&nexus::Lease>, label: &str| -> Result<()> {
            match lease {
                None => Err(NexusError::new(ErrorCode::UnknownReference, format!("no lease for {label}"))),
                Some(l) if !l.active => Err(NexusError::new(ErrorCode::InvalidTransition, format!("lease for {} is already revoked", l.scope))),
                Some(l) if l.holder != provider => Err(NexusError::new(ErrorCode::NotAuthorised, format!("{} is held by {}, not {provider}", l.scope, l.holder))),
                Some(_) => Ok(()),
            }
        };
        match &operations {
            None => check(self.decision_leases.current(&scope), &scope)?,
            Some(ops) => {
                for op in ops {
                    let key = nexus::LeaseManager::scoped_key(&scope, op)?;
                    check(self.decision_leases.current_scoped(&scope, op), &key)?;
                }
            }
        }
        Ok((scope, provider, operations))
    }

    /// `core:register_decision_provider {scope, provider, operations?}`: who holds decision or partitioned execution
    /// authority over an actor, registered at the world through the contract (ED-A020; AUTH-005; NEXUS 7, 14).
    /// Absent or null `operations` registers the whole actor; a non-empty list establishes disjoint operation
    /// partitions (`scope#op`) all-or-nothing. Answered at once (`Completed`) with `"epoch:<n>"` in
    /// `authority_revision` (when all granted/held operations share one epoch, including on idempotent calls) and
    /// `details.epochs` for partitioned calls. Refuses another active holder with `DuplicateConflict`.
    fn register_decision_provider_command(&mut self, intent: &Intent) -> Result<Receipt> {
        let (scope, provider, operations) = self.check_register_decision_provider(intent)?;
        match operations {
            None => {
                let epoch = match self.decision_leases.current(&scope) {
                    Some(l) if l.active && l.holder == provider => l.epoch,
                    _ => self.decision_leases.grant(&scope, &provider)?.epoch,
                };
                let mut r = Receipt::new(&intent.operation_id, Status::Completed);
                r.authority_revision = Some(format!("epoch:{epoch}"));
                Ok(r)
            }
            Some(ops) => {
                let mut epochs = BTreeMap::new();
                for op in &ops {
                    let epoch = match self.decision_leases.current_scoped(&scope, op) {
                        Some(l) if l.active && l.holder == provider => l.epoch,
                        _ => self.decision_leases.grant_scoped(&scope, op, &provider)?.epoch,
                    };
                    epochs.insert(op.into(), Value::Int(epoch as i64));
                }
                let mut r = Receipt::new(&intent.operation_id, Status::Completed);
                let mut distinct = epochs.values().filter_map(Value::as_int);
                if let Some(first) = distinct.next() {
                    if distinct.all(|e| e == first) {
                        r.authority_revision = Some(format!("epoch:{first}"));
                    }
                }
                r.details = Value::map([("epochs", Value::Map(epochs.into()))]);
                Ok(r)
            }
        }
    }

    /// `core:revoke_decision_provider {scope, provider, operations?}`: revokes an active whole-actor or partitioned
    /// decision lease held by `provider` (ED-A020; NEXUS 7, 9, I-14). All-or-nothing pre-check: refuses another
    /// active holder (`NotAuthorised`), an already-revoked lease (`InvalidTransition`), or a missing lease
    /// (`UnknownReference`).
    fn revoke_decision_provider_command(&mut self, intent: &Intent) -> Result<Receipt> {
        let (scope, _provider, operations) = self.check_revoke_decision_provider(intent)?;
        match operations {
            None => {
                self.decision_leases.revoke(&scope)?;
            }
            Some(ops) => {
                for op in &ops {
                    self.decision_leases.revoke_scoped(&scope, op)?;
                }
            }
        }
        Ok(Receipt::new(&intent.operation_id, Status::Completed))
    }

    /// Sets what the decision module may see at phase 6: an observer scoped to the authority registered for it.
    pub fn set_decision_observer(&mut self, observer: Observer) {
        self.decision_observer = observer;
    }

    pub fn decision_observer(&self) -> &Observer {
        &self.decision_observer
    }

    pub fn decision_traces(&self) -> &[DecisionTrace] {
        &self.traces
    }

    /// Rule evaluation traces recorded while `diagnostics_enabled` is set: which rule was considered for
    /// which triggering event, and whether it fired, was skipped, or failed. Never affects the state hash.
    pub fn rule_traces(&self) -> &[RuleTrace] {
        &self.rule_traces
    }

    fn trace_rule(&mut self, rule_id: &str, ev: &Event, outcome: &str, message: &str, events: &[Shared<Event>]) {
        if self.cfg.diagnostics_enabled {
            self.rule_traces.push(RuleTrace {
                tick: self.state.tick,
                rule_id: rule_id.to_string(),
                trigger_event_id: ev.event_id.clone(),
                trigger_type: ev.event_type.clone(),
                outcome: outcome.to_string(),
                message: message.to_string(),
                event_ids: events.iter().map(|e| e.event_id.clone()).collect(),
            });
        }
    }

    /// A copy of this world that shares nothing with it but a decision collector a hook was built on
    /// ([`CollectorHook`]): state, random streams, receipts, journal and log are the copy's own. An analysis
    /// branch, which also drops the live hook, keeps its baseline and stands in for external tasks, is
    /// [`World::create_branch`] (NEXUS branch.clone; Addendum 01 E10.1).
    pub fn branch_clone(&self) -> World {
        self.clone()
    }

    /// The world a branch runs: this one, or its reconstruction at a recorded tick, with no live decision hook,
    /// optionally reseeded (`crate::branch`).
    pub(crate) fn branch_world(&self, at: Option<Tick>, seed: Option<u64>, issuer: &str) -> Result<World> {
        let mut w = match at {
            Some(t) if t != self.state.tick => self.reconstruct(t, true)?,
            _ => self.clone(),
        };
        w.detach_for_branch(seed, issuer);
        Ok(w)
    }

    /// Makes this world a branch's: no live decision hook, its own streams when a seed is given, and the branch's
    /// issuer admitted where issuers are restricted. The history it holds is a copy of its source's, so a past
    /// frontier of the branch is answered as the source would answer it; a reseeded branch records its baseline,
    /// because the ticks after it no longer follow from the world's first seed.
    pub(crate) fn detach_for_branch(&mut self, seed: Option<u64>, issuer: &str) {
        self.decision_hook = None;
        *self.history_cache.borrow_mut() = None;
        self.settled = None;
        if let Some(seed) = seed {
            self.state.seed = seed;
            self.state.rng.clear();
            self.record_checkpoint();
        }
        if !self.cfg.authorised_issuers.is_empty() {
            self.cfg.authorised_issuers.insert(issuer.to_string());
        }
    }

    /// A copy of the installed modules, each with its own state (a branch attaches them to its own world).
    pub(crate) fn modules_clone(&self) -> ModuleRegistry {
        self.modules.clone()
    }

    /// Whether a live decision hook is installed (a branch reports its absence).
    pub fn has_decision_hook(&self) -> bool {
        self.decision_hook.is_some()
    }

    pub fn config(&self) -> &WorldConfig {
        &self.cfg
    }

    /// Closes the world and returns a final summary envelope (spec 21).
    pub fn close(self) -> Value {
        Value::map([
            ("world_id", self.cfg.world_id.as_str().into()),
            ("tick", self.state.tick.into()),
            ("revision", self.revision().as_str().into()),
            ("state_hash", self.state.hash().as_str().into()),
            ("events", (self.journal.len() as i64).into()),
        ])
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
        json::hash(&Value::List(self.journal.iter().map(|e| e.to_value()).collect()))
    }

    pub fn events(&self) -> &[Shared<Event>] {
        &self.journal
    }

    /// Accepted commands in submission order, with resolved effective ticks, for replay.
    pub fn command_log(&self) -> &[Intent] {
        &self.log
    }

    /// The accepted inputs a checkpoint at `tick` may not hold yet (the suffix after a checkpoint cursor): those
    /// whose effective tick is after it, and those made between ticks at it (a boundary, a cancellation, a host
    /// trigger, scheduled work, a reservation's record), whose replay is guarded against one already applied.
    pub fn command_log_after(&self, tick: Tick) -> Vec<Intent> {
        self.log.iter().filter(|i| in_suffix(i, tick)).cloned().collect()
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    /// A content projection's value as of the last completed tick (Unknown before the first).
    pub fn projection(&self, id: &str) -> Value {
        self.state.rec("projections", id).and_then(|p| p.get("value")).cloned().unwrap_or(Value::Unknown)
    }

    /// The terminal conditions that hold at the end of the last completed tick, in definition order.
    pub fn terminal_conditions(&self) -> Vec<String> {
        self.content
            .conditions
            .iter()
            .filter(|c| c.terminal && self.state.rec("conditions", &c.id).and_then(|r| r.get("met")) == Some(&Value::Bool(true)))
            .map(|c| c.id.clone())
            .collect()
    }

    /// Phase 9 (spec 9, 25): evaluates content projections in order, then content conditions. A projection that
    /// cannot be evaluated (an unknown input, a type mismatch) is stored as Unknown; a condition that is not true
    /// counts as not met.
    fn update_projections(&mut self) -> Result<()> {
        if self.content.projections.is_empty() && self.content.conditions.is_empty() {
            return Ok(());
        }
        let tick = self.state.tick;
        let mut changed = false;
        // The definitions are borrowed, not copied per tick: the list and the state are disjoint fields of the
        // same world.
        let content = &self.content;
        let state = &mut self.state;
        for p in &content.projections {
            let v = p.expr.eval(state, None).unwrap_or(Value::Unknown);
            match state.rec("projections", &p.id) {
                Some(old) if old.get("value") == Some(&v) => {}
                Some(_) => {
                    state.update("projections", &p.id, vec![("value", v), ("tick", tick.into())]);
                    changed = true;
                }
                None => {
                    state.put_new("projections", &p.id, "projection", vec![("value", v), ("tick", tick.into())]);
                    changed = true;
                }
            }
        }
        let mut pending = Vec::new();
        let state = &mut self.state;
        for c in &content.conditions {
            let met = c.when.eval(state, None).map_or(false, |v| v == Value::Bool(true));
            let was = state.rec("conditions", &c.id).and_then(|r| r.get("met")) == Some(&Value::Bool(true));
            if met == was {
                continue;
            }
            if state.rec("conditions", &c.id).is_some() {
                state.update("conditions", &c.id, vec![("met", met.into()), ("since", tick.into())]);
            } else {
                state.put_new("conditions", &c.id, "condition", vec![("met", met.into()), ("since", tick.into()), ("terminal", c.terminal.into())]);
            }
            changed = true;
            pending.push(ops::Pending {
                event_type: if met { "world.condition_met" } else { "world.condition_cleared" }.into(),
                subjects: vec![c.id.clone()],
                payload: Value::map([("condition", c.id.as_str().into()), ("terminal", c.terminal.into())]),
                visibility: "public".into(),
            });
        }
        if changed {
            self.state.revision += 1;
        }
        if !pending.is_empty() {
            self.commit(pending, &[], None, None)?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- commands

    pub fn submit_command(&mut self, intent: &Intent) -> Result<Receipt> {
        // The tick and the expected revisions are preconditions, not payload (NEXUS 9): a replayed command hashes like the original.
        let hash = intent.payload_hash();
        if let Some(st) = self.state.receipts.get(&intent.operation_id) {
            if st.payload_hash == hash {
                return Ok(st.receipt.clone());
            }
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{} reused with a different payload", intent.operation_id)));
        }
        self.check_retired(&intent.operation_id)?;
        if intent.operation_id.is_empty() {
            return Err(bad("operation_id must not be empty"));
        }
        // All commands, including synchronous decision-provider lease commands (ED-A020; EDICT 21.1; NEXUS 9),
        // go through admit (authorised_issuers, schema_version, profile, lease_fence, schema, revision) and record
        // their idempotency receipt under operation_id (AT-04, AT-05, ED-A023).
        let outcome = if Self::is_decision_provider_command(&intent.action_type) {
            self.admit(intent).and_then(|tick| {
                let r = if intent.action_type == nexus::contract::REGISTER_DECISION_PROVIDER_ACTION {
                    self.register_decision_provider_command(intent)?
                } else {
                    self.revoke_decision_provider_command(intent)?
                };
                Ok((tick, r, true))
            })
        } else {
            self.admit(intent).map(|tick| (tick, Receipt::new(&intent.operation_id, Status::Queued), false))
        };
        match outcome {
            Ok((tick, r, synchronous)) => {
                let mut logged = intent.clone();
                logged.effective_tick = Some(tick);
                self.log.push(logged.clone());
                self.log_accepted.push(self.state.tick);
                if !synchronous {
                    let seq = self.state.next_sched;
                    self.state.next_sched += 1;
                    self.state.scheduled.insert((tick, seq), std::sync::Arc::new(logged));
                }
                self.state.receipts.insert(intent.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: r.clone() });
                Ok(r)
            }
            Err(e) => {
                let r = Receipt::rejected(&intent.operation_id, &e);
                self.state.receipts.insert(intent.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: r.clone() });
                let tick = self.state.tick;
                self.log_input(REFUSED_COMMAND, Value::map([("intent", intent.to_value())]), tick, tick);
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
        if !self.cfg.profile.supports_society() && crate::domain::is_command(&intent.action_type) {
            return Err(NexusError::new(
                ErrorCode::MissingCapability,
                format!("profile {} does not activate society command {}", self.cfg.profile.as_str(), intent.action_type),
            ));
        }
        self.lease_fence(intent)?;
        // A host command names a core command, or a content action (spec 14.2): the host reporting what happened
        // in its own simulation (a raid's outcome) through a game-defined action, checked and applied atomically.
        let is_action = self.content.action(&intent.action_type).is_some();
        if !is_action {
            if !COMMAND_TYPES.contains(&intent.action_type.as_str()) && intent.action_type != EMIT {
                return Err(bad(&format!("unknown command type {:?}", intent.action_type)));
            }
            Op::parse(&intent.action_type, &intent.parameters)?;
        }
        self.causes_of(&intent.parameters)?;
        let tick = if Self::is_decision_provider_command(&intent.action_type) {
            let t = intent.effective_tick.unwrap_or(self.state.tick);
            if t != self.state.tick {
                return Err(NexusError::new(
                    ErrorCode::PreconditionFailed,
                    format!("{} applies at tick {}, not {t}", intent.action_type, self.state.tick),
                ));
            }
            t
        } else {
            let t = intent.effective_tick.unwrap_or(self.state.tick + 1);
            if t <= self.state.tick {
                return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("effective tick {t} has passed (world at {})", self.state.tick)));
            }
            t
        };
        // The revision this world is expected at, by its instance id (NEXUS 9); another authority's is not ours to check.
        if let Some(r) = intent.expected_revisions.get(&self.instance_id()) {
            if r != &self.revision() {
                return Err(NexusError::new(ErrorCode::RevisionConflict, format!("expected {r}, world is at {}", self.revision())));
            }
        }
        Ok(tick)
    }

    /// The owner of a numbered operation stream confirms delivery of these
    /// terminal answers and promises never to issue missing lower numbers.
    /// Keep the last `keep` acknowledged answers in delivery order. Unacknowledged
    /// receipts (even below the watermark) keep their exact retry semantics.
    /// Once closed, a number can never be executed again, even after restore.
    pub fn acknowledge_receipts(&mut self, ids: &[String], keep: usize) -> Result<()> {
        self.acknowledge_receipts_with_pending(ids, keep, &[])
    }

    /// As above, except that the producer supplies the complete set of
    /// allocated numbers it has yet to submit (e.g. work held by an executor).
    /// Keep supplying those ids until submitted or intentionally abandoned.
    pub fn acknowledge_receipts_with_pending(&mut self, ids: &[String], keep: usize, pending: &[String]) -> Result<()> {
        let count = i64::try_from(keep).map_err(|_| bad("receipt window too large"))?;
        let mut accepted = Vec::new();
        for id in ids {
            if state::receipt_sequence(id).is_none() { return Err(bad("expected a numbered operation id")); }
            if self.state.receipts.retired(id) { continue; }
            let st = self.state.receipts.get(id).ok_or_else(|| state::unknown(id))?;
            if !st.receipt.status.is_terminal() {
                return Err(NexusError::new(ErrorCode::PreconditionFailed, "receipt is still in flight"));
            }
            accepted.push(id.clone());
        }
        if accepted.is_empty() && self.state.receipts.recent_len() <= keep { return Ok(()); }
        self.state.receipts.acknowledge(&accepted, keep, pending);
        let tick = self.state.tick;
        self.log_input(ACK_RECEIPTS, Value::map([
            ("ids", Value::List(accepted.into_iter().map(Value::from).collect())),
            ("pending", Value::List(pending.iter().map(|id| id.as_str().into()).collect())),
            ("keep", count.into()),
        ]), tick, tick);
        Ok(())
    }

    fn check_retired(&self, id: &str) -> Result<()> {
        if self.state.receipts.retired(id) {
            return Err(NexusError::new(ErrorCode::StaleCursor, format!("receipt for {id} is outside the acknowledged retry window")));
        }
        Ok(())
    }

    pub fn command_status(&self, operation_id: &str) -> Result<Receipt> {
        self.check_retired(operation_id)?;
        self.state.receipts.get(operation_id).map(|s| s.receipt.clone()).ok_or_else(|| state::unknown(operation_id))
    }

    /// Arms a fault for the next unit of work: a tick (`step`), a procedure boundary (`resolve_boundary`) or an
    /// explicit host trigger. The unit fails with `INTERNAL` at its `at`-th commitment point (counted from 1: each
    /// transaction that commits events), before or after that point commits, and the fault disarms. The unit is
    /// then refused whole: nothing it did stays committed (spec 17: "If a tick fails, restore its initial state and
    /// random stream positions."; Addendum 01 E15: "Test fault injection before and after each commitment
    /// boundary."; spec 29.2: "Use fault injection to test rollback and checkpoint recovery."). Diagnostics only: the
    /// fault is not state, and a unit that has fewer points than `at` passes and leaves it armed.
    pub fn inject_fault(&mut self, at: u64, point: FaultPoint) {
        self.fault = Some((at.max(1), point));
    }

    /// Whether a fault is armed ([`Self::inject_fault`]).
    pub fn fault_armed(&self) -> bool {
        self.fault.is_some()
    }

    /// The commitment points the last unit of work passed (a tick, a boundary or a host trigger): how many points a
    /// fault-injection test has to strike.
    pub fn commit_points(&self) -> u64 {
        self.commit_points
    }

    /// Counts a commitment point and fails it when an armed fault names it.
    fn fault_at(&mut self, point: FaultPoint) -> Result<()> {
        if point == FaultPoint::Before {
            self.commit_points += 1;
        }
        if let Some((at, p)) = self.fault {
            if at == self.commit_points && p == point {
                self.fault = None;
                let when = if point == FaultPoint::Before { "before" } else { "after" };
                return Err(NexusError::new(ErrorCode::Internal, format!("injected fault {when} commitment point {at}")));
            }
        }
        Ok(())
    }

    /// Records an accepted input other than a command in the log ([`CANCEL_COMMAND`] and the others), accepted at
    /// `accepted` and taking effect at `effective`.
    fn log_input(&mut self, action_type: &str, parameters: Value, accepted: Tick, effective: Tick) {
        self.log.push(Intent {
            operation_id: format!("input:{}", self.log.len()),
            issuer_id: "edict:log".into(),
            actor_ref: None,
            action_type: action_type.into(),
            schema_version: 1,
            effective_tick: Some(effective),
            expected_revisions: Default::default(),
            execution_epoch: None,
            parameters,
        });
        self.log_accepted.push(accepted);
    }

    /// Cancels a command that is still queued. The command stays in the log, and the cancellation is logged after
    /// it ([`CANCEL_COMMAND`]): the frontiers before the cancellation held the command queued, and their
    /// reconstruction holds it too.
    ///
    /// Under [`nexus::contract::WITHDRAW_REASON`] (a coordinator cancelling an operation of a tick that did not
    /// commit; NEXUS 9, 11, I-08) the operation is withdrawn: answered `cancelled`, then forgotten. Its receipt and
    /// payload hash leave the index, so `status` answers `UNKNOWN_REFERENCE` and the same id submitted again is a new
    /// operation, which the agency restored by the abort offers again. Any other reason keeps the `cancelled` receipt,
    /// and a repeat of the id is answered with it (spec 21.1).
    pub fn cancel_command(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        let key = self.state.scheduled.iter().find(|(_, i)| i.operation_id == operation_id).map(|(k, _)| *k);
        match key {
            Some(k) => {
                self.state.scheduled.remove(&k);
                let tick = self.state.tick;
                self.log_input(CANCEL_COMMAND, Value::map([("operation_id", operation_id.into()), ("reason", reason.into())]), tick, tick);
                if reason == nexus::contract::WITHDRAW_REASON {
                    let mut r = self.state.receipts.remove(operation_id).map(|st| st.receipt).unwrap_or_else(|| Receipt::new(operation_id, Status::Queued));
                    r.status = Status::Cancelled;
                    r.message = reason.to_string();
                    return Ok(r);
                }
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

    /// Schedules work for a specific `(due_tick, phase, priority)` (spec 17, AT-20).
    /// If `due_tick == current tick` and `phase` has already passed (or the tick already completed),
    /// the work is automatically scheduled for `due_tick + 1`.
    pub fn schedule_work(&mut self, due_tick: Tick, phase: Phase, priority: i64, intent: Intent) -> Result<Receipt> {
        if let Some(st) = self.state.receipts.get(&intent.operation_id) {
            if st.payload_hash == intent.payload_hash() { return Ok(st.receipt.clone()); }
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{} reused with a different payload", intent.operation_id)));
        }
        self.check_retired(&intent.operation_id)?;
        if due_tick < self.state.tick {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("due_tick {due_tick} is in the past")));
        }
        Op::parse(&intent.action_type, &intent.parameters)?;
        let effective_tick = if due_tick == self.state.tick && (self.current_phase == 0 || (phase as u8) <= self.current_phase) {
            due_tick + 1
        } else {
            due_tick
        };
        let hash = intent.payload_hash();
        let r = Receipt::new(&intent.operation_id, Status::Queued);
        if self.current_phase == 0 {
            let tick = self.state.tick;
            let params = Value::map([("due_tick", due_tick.into()), ("phase", (phase as u8 as i64).into()), ("priority", priority.into()), ("intent", intent.to_value())]);
            self.log_input(SCHEDULE_WORK, params, tick, tick);
        }
        let seq = self.state.next_sched;
        self.state.next_sched += 1;
        let mut stored = intent;
        stored.effective_tick = Some(effective_tick);
        self.state.phase_work.insert((effective_tick, phase as u8, priority, seq), std::sync::Arc::new(stored));
        self.state.receipts.insert(r.operation_id.clone(), state::StoredReceipt { payload_hash: hash, receipt: r.clone() });
        Ok(r)
    }

    // ---------------------------------------------------------------- time

    pub fn step(&mut self) -> Result<TickResult> {
        self.state.dims_refresh();
        self.commit_points = 0;
        let backup = (self.state.clone(), self.journal.len(), self.log.len(), self.modules.clone(), self.traces.len(), self.rule_traces.len(), self.recorded_decisions.clone());
        let before = (self.state.revision, self.state.next_event_seq);
        let checked = self.cfg.invariant_check_interval.filter(|n| *n > 0);
        match self.step_inner().and_then(|r| match checked {
            // Spec 29.1: at the configured interval, the tick commits only if every invariant holds after it.
            Some(n) if self.state.tick % n == 0 => self.check_invariants().map(|_| r).map_err(|e| NexusError::new(e.code, format!("tick {} refused by the invariant checks: {}", self.state.tick, e.message))),
            _ => Ok(r),
        }) {
            Ok(r) => {
                // A tick that committed nothing leaves the next tick the same state to read (`Self::settled`).
                let after = (self.state.revision, self.state.next_event_seq);
                self.settled = (before == after).then_some(after);
                if let Some(mut hook) = self.decision_hook.take() {
                    let res = hook.committed();
                    self.decision_hook = Some(hook);
                    res?;
                }
                Ok(r)
            }
            Err(e) => {
                if let Some(mut hook) = self.decision_hook.take() {
                    let _ = hook.failed();
                    self.decision_hook = Some(hook);
                }
                self.state = backup.0;
                self.truncate_journal(backup.1);
                self.log.truncate(backup.2);
                self.log_accepted.truncate(backup.2);
                self.modules = backup.3;
                self.traces.truncate(backup.4);
                self.rule_traces.truncate(backup.5);
                self.recorded_decisions = backup.6;
                self.current_phase = 0;
                Err(e)
            }
        }
    }

    /// Advances to `target`, tick by tick or, with `WorldConfig::sparse_advancement`, across ticks that have no due
    /// work (EDICT 17 `advance_to`; EDICT 26). The next tick at which work is due is the tick after this one when
    /// the last tick committed something ([`Self::settled`]) or anything is due every tick
    /// ([`Self::due_every_tick`]); else the earliest scheduled due tick
    /// ([`Self::next_scheduled_due`]); else none. When the next due tick is beyond the tick after this one, the
    /// clock crosses the idle ticks up to the tick before it (or up to the target); otherwise the next tick runs.
    /// The work limit bounds the ticks the clock moves, crossed or executed, as before.
    pub fn advance_to(&mut self, target: Tick, work_limit: Option<u64>) -> Result<AdvanceResult> {
        if target < self.state.tick {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, "target tick is in the past"));
        }
        let mut steps = 0u64;
        let mut executed = 0u64;
        while self.state.tick < target {
            let remaining = work_limit.map(|l| l.saturating_sub(steps));
            if remaining == Some(0) {
                return Ok(AdvanceResult { tick: self.state.tick, steps, complete: false, executed });
            }
            let due = if self.cfg.sparse_advancement && self.settled() && !self.due_every_tick() { self.next_scheduled_due() } else { Some(self.state.tick + 1) };
            let cross_to = match due {
                Some(t) if t > self.state.tick + 1 => Some((t - 1).min(target)),
                None => Some(target),
                _ => None,
            }
            .map(|to| remaining.map_or(to, |r| to.min(self.state.tick + r as Tick)));
            match cross_to {
                Some(to) => {
                    steps += (to - self.state.tick) as u64;
                    self.cross_idle_ticks(to);
                }
                None => {
                    self.step()?;
                    steps += 1;
                    executed += 1;
                }
            }
        }
        Ok(AdvanceResult { tick: self.state.tick, steps, complete: true, executed })
    }

    /// Whether the last executed tick committed nothing and nothing was committed since: the revision and the
    /// event cursor are those that tick left as it found them. What a tick changes in its late phases (a
    /// resolution, a reaction, a projection) is read by the earlier phases of the next tick, and that work has no
    /// due tick: a goal a reaction completed, a delivery a reaction queued without delay, a commitment created
    /// overdue, a projection that reads one defined after it. So the tick after a tick that committed something
    /// always runs, and a crossing starts only from a state the tick before it has already read and left alone.
    /// After such a tick the next one differs only in what reads the clock, and each of those has a due tick
    /// ([`Self::next_scheduled_due`]) or forbids crossing ([`Self::due_every_tick`]).
    fn settled(&self) -> bool {
        self.settled == Some((self.state.revision, self.state.next_event_seq))
    }

    /// Moves the clock to `to` across ticks that have no due work. Each crossed tick would have committed nothing
    /// and moved the clock alone, as the reference path leaves it: the state is the last executed tick's with its
    /// clock moved, the journal and the streams are untouched, and no event was counted at this tick.
    fn cross_idle_ticks(&mut self, to: Tick) {
        self.state.tick = to;
        self.tick_events = 0;
        self.current_phase = 0;
    }

    /// Whether work is due at the very next tick whatever the schedules say: the parts of a tick that act on the
    /// state alone, which a crossed tick would omit. Each is a part whose next-tick work cannot be read off a
    /// schedule:
    /// - a decision module, which must be asked every tick;
    /// - deferred reactions, which the next tick's reaction phase processes;
    /// - a module that needs every tick (`Module::needs_every_tick`, the default);
    /// - decay in progress: each tick moves a relationship one step toward its initial value and commits an event
    ///   for it, so crossing ticks would keep the value (the combined step equals the per-tick steps) but not the
    ///   events;
    /// - a vacant office with an appointment procedure, which the next decision phase may fill or ask about (a
    ///   candidate can appear in the resolution or reaction phase of the tick just ended);
    /// - an active goal with a condition, a projection or an end-of-tick condition that reads an event field or
    ///   draws a random value: it is evaluated every tick, and its value or its draw is not the same between ticks;
    /// - a declarative decision: an actor with an active goal has an action whose precondition holds now
    ///   ([`Self::decision_idle`]).
    fn due_every_tick(&self) -> bool {
        if self.decision_hook.is_some() || !self.state.deferred.is_empty() || self.modules.ordered.iter().any(|l| l.module.needs_every_tick()) {
            return true;
        }
        // An action with target selection is a candidate per matching record, read off the state at the decision
        // phase alone: the reference path is the only one that can tell which ticks would choose one.
        if self.flags.action_selects_targets {
            return true;
        }
        // A deferred intent (spec 15.3) is resolved again at the next tick.
        if self.state.recs("deferred_intents").next().is_some() {
            return true;
        }
        let st = &self.state;
        // Decay in progress (crate::dims): each moving row takes one step a tick, with its event, so crossing
        // ticks would keep the value but not the events.
        if st.dims.stale || !st.dims.moving.is_empty() {
            return true;
        }
        // A vacant office with an appointment procedure, which the next decision phase may fill or ask about (a
        // candidate can appear in the resolution or reaction phase of the tick just ended): the offices that say
        // no holder, read off the holder index, not by asking every office.
        {
            let offices = st.table(crate::table::offices::T);
            if offices
                .saying_none(crate::table::offices::HOLDER)
                .iter()
                .any(|o| offices.value(o, &st.labels).get("appointment_procedure").and_then(Value::as_str).is_some())
            {
                return true;
            }
        }
        // An active goal whose condition the state alone cannot settle (it reads an event field or draws): the
        // active ones are read off the goals' status index, and only a condition a goal carries is parsed.
        if let Some(active) = st.label("active") {
            for g in st.table(crate::table::goals::T).saying(crate::table::goals::STATUS, active) {
                match g.cell(crate::table::goals::CONDITION) {
                    Cell::Absent | Cell::Null => {}
                    Cell::Data(v) => {
                        if crate::rules::Expr::parse(v).map_or(true, |e| e.depends_on_event()) {
                            return true;
                        }
                    }
                    _ => return true,
                }
            }
        }
        if self.flags.projection_or_condition_reads_event {
            return true;
        }
        // A content invariant that reads the tick or draws can stop holding at a tick at which nothing else happens,
        // and the reference path refuses that tick.
        if self.flags.invariant_reads_tick {
            return true;
        }
        // A tick-boundary stabilization rule whose condition reads the tick or draws can apply at a tick that
        // follows a tick at which it did not; one that reads state alone cannot (`Self::settled`).
        if self.flags.stabilization_reads_tick {
            return true;
        }
        !self.content.actions.is_empty() && !self.decision_idle()
    }

    /// Whether the decision phase would collect no intent at the next tick: no actor with an active goal (the
    /// reference module's own; another authority's actor is not asked) has an eligible action whose precondition
    /// holds, evaluated as the next tick would evaluate it, on a copy of the state so nothing is drawn or written.
    /// A precondition that reads the tick or draws is never idle: its value or its draw changes every tick.
    fn decision_idle(&self) -> bool {
        let tick = self.state.tick + 1;
        let mut scratch = self.state.clone();
        // The active goals, read off the goals' status index; the actor's capabilities, read off the individuals'
        // capabilities column.
        let Some(active) = self.state.label("active") else { return true };
        let (goals, people) = (self.state.table(crate::table::goals::T), self.state.table(crate::table::individuals::T));
        for g in goals.saying(crate::table::goals::STATUS, active) {
            let Some(who) = g.label(crate::table::goals::INDIVIDUAL) else { continue };
            if !people.get(who).is_some_and(|p| p.is(crate::table::individuals::STATUS, active)) {
                continue;
            }
            let ind = self.state.name(who);
            if self.reference_stands_down_for_actor(&ind) {
                continue;
            }
            let caps: Option<std::sync::Arc<Value>> = match people.cell(who, crate::table::individuals::CAPABILITIES) {
                Cell::Data(v) => Some(v.clone()),
                _ => None,
            };
            let has_cap = |wanted: &str| caps.as_deref().and_then(Value::as_list).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(wanted)));
            let ctx = Event {
                event_id: format!("decision:{tick}:{ind}"),
                source: self.instance_id(),
                sequence: 0,
                tick,
                event_type: "decision".into(),
                actor_id: Some(ind.to_string()),
                subject_ids: vec![ind.to_string()],
                payload: Value::map([("actor_id", Value::from(&*ind)), ("tick", tick.into())]),
                cause_event_ids: vec![],
                correlation_id: None,
                visibility: "public".into(),
                schema_version: 1,
            };
            for act in self.content.actions.iter().take(self.cfg.max_candidates_per_decision) {
                if self.reference_stands_down_for(&ind, &act.id) {
                    continue;
                }
                if act.targets.is_some() {
                    return false;
                }
                if !act.required_capabilities.iter().all(|rc| has_cap(rc)) || act.score() < self.cfg.min_decision_score {
                    continue;
                }
                match &act.precondition {
                    Some(pre) if pre.depends_on_tick() => return false,
                    Some(pre) => {
                        if matches!(pre.eval(&mut scratch, Some(&ctx)), Ok(Value::Bool(true))) {
                            return false;
                        }
                    }
                    None => return false,
                }
            }
        }
        true
    }

    /// The earliest tick after the current one at which scheduled work is due: a queued command or phase work, a
    /// task's expiry, a commitment falling overdue (the tick after its due tick), a delivery, a goal's deadline,
    /// an interval rule's next tick, a window's deadline, or a credited quantity's expiry
    /// ([`crate::state::Account::next_expiry`]). `None` when nothing is scheduled after now.
    fn next_scheduled_due(&self) -> Option<Tick> {
        let now = self.state.tick;
        let mut next: Option<Tick> = None;
        let mut consider = |t: Tick| {
            if t > now {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        };
        if let Some(&((t, _), _)) = self.state.scheduled.from(&(now + 1, 0)).next() {
            consider(t);
        }
        if let Some(&((t, ..), _)) = self.state.phase_work.from(&(now + 1, 0, i64::MIN, 0)).next() {
            consider(t);
        }
        // A replay's recorded decision outputs are due at the tick that collected them.
        if let Some((&t, _)) = self.recorded_decisions.range(now + 1..).next() {
            consider(t);
        }
        // The rows filed by their due tick (crate::table): a reservation's expiry, a running scheduled action's
        // completion, a pending or accepted task's expiry, a delivery, an active goal's deadline.
        for t in [
            crate::table::reservations::T,
            crate::table::scheduled_actions::T,
            crate::table::external_tasks::T,
            crate::table::pending_deliveries::T,
            crate::table::goals::T,
        ] {
            if let Some(d) = self.state.next_due(t) {
                consider(d);
            }
        }
        // A commitment falls overdue the tick after its due one.
        if let Some(d) = self.state.next_due(crate::table::commitments::T) {
            consider(d.saturating_add(1));
        }
        if let Some(interval) = self.cfg.invariant_check_interval.filter(|i| *i > 0) {
            consider(now.saturating_add(interval - now.rem_euclid(interval)));
        }
        let scheduled = self.triggers.scheduled.clone();
        for &ri in scheduled.iter() {
            if let crate::rules::RuleTrigger::Scheduled { every } = &self.content.rules[ri].trigger_kind {
                consider(now + (every - now % every));
            }
        }
        // Addendum 01 E7.2: an open window's deadline (phase 3 expires it).
        if let Some(d) = crate::general::next_deadline(&self.state) {
            consider(d);
        }
        // EDICT 12.1: the next tick at which a credited quantity expires (phase 3 removes it).
        if let Some(t) = self.state.accounts.next_due() {
            consider(t.max(now.saturating_add(1)));
        }
        next
    }

    fn run_phase_work(&mut self, tick: Tick, phase: Phase, queue: &mut VecDeque<(u64, u32)>) -> Result<usize> {
        let ph = phase as u8;
        let keys: Vec<(Tick, u8, i64, u64)> = self
            .state
            .phase_work
            .iter()
            .take_while(|((t, p, _, _), _)| *t < tick || (*t == tick && *p <= ph))
            .map(|(k, _)| *k)
            .collect();
        let mut count = 0;
        for k in keys {
            let intent = self.state.phase_work.remove(&k).unwrap();
            for e in self.execute(&intent)? {
                queue.push_back((e.sequence, 0));
            }
            count += 1;
        }
        Ok(count)
    }

    fn step_inner(&mut self) -> Result<TickResult> {
        // Phase 1: advance logical clock.
        self.current_phase = Phase::Clock as u8;
        self.state.tick += 1;
        self.tick_events = 0;
        let tick = self.state.tick;
        // Deferred reactions keep their event ids as text (they are state); the queue itself carries numbers.
        let mut queue: VecDeque<(u64, u32)> = std::mem::take(&mut self.state.deferred)
            .into_iter()
            .map(|id| (id.strip_prefix("event:").and_then(|n| n.parse().ok()).unwrap_or(0), 0))
            .collect();

        // Phase 2: due host commands + phase-2 scheduled work.
        self.current_phase = Phase::Commands as u8;
        let due: Vec<(Tick, u64)> = self.state.scheduled.iter().take_while(|((t, _), _)| *t <= tick).map(|(k, _)| *k).collect();
        let mut executed = 0;
        for key in due {
            let intent = self.state.scheduled.remove(&key).unwrap();
            for e in self.execute(&intent)? {
                queue.push_back((e.sequence, 0));
            }
            executed += 1;
        }
        executed += self.run_phase_work(tick, Phase::Commands, &mut queue)?;

        // Phase 3: due scheduled actions and expirations.
        self.current_phase = Phase::Scheduled as u8;
        // Spec 15.4: the scheduled actions that are due complete (or fail), and the interrupted ones end.
        executed += self.resolve_scheduled_actions()?;
        let mut exp = domain::expire_contract_reservations(&mut self.state, &self.content.resources)?;
        exp.extend(domain::expire(&mut self.state, &self.content.resources));
        // Addendum 01 E7.2: a window whose deadline has come expires, and its open operations with it.
        exp.extend(crate::general::expire_windows(&mut self.state, &self.content)?);
        // EDICT 12.1: quantities whose credits have reached their expiry tick, after the releases above.
        exp.extend(ops::expire_resources(&mut self.state));
        if !exp.is_empty() {
            self.state.revision += 1;
            for e in self.commit(exp, &[], None, None)? {
                queue.push_back((e.sequence, 0));
            }
        }
        executed += self.run_phase_work(tick, Phase::Scheduled, &mut queue)?;

        // Phase 4: periodic resource and relationship updates + scheduled rules.
        self.current_phase = Phase::Periodic as u8;
        let dec = domain::decay(&mut self.state);
        if !dec.is_empty() {
            self.state.revision += 1;
            for e in self.commit(dec, &[], None, None)? {
                queue.push_back((e.sequence, 0));
            }
        }
        for e in self.run_scheduled_rules(tick)? {
            queue.push_back((e.sequence, 0));
        }
        executed += self.run_phase_work(tick, Phase::Periodic, &mut queue)?;

        // Phase 5: information delivery and belief updates.
        self.current_phase = Phase::Information as u8;
        let deliv = domain::deliver_information(&mut self.state);
        if !deliv.is_empty() {
            self.state.revision += 1;
            for e in self.commit(deliv, &[], None, None)? {
                queue.push_back((e.sequence, 0));
            }
        }
        executed += self.run_phase_work(tick, Phase::Information, &mut queue)?;

        // Phase 6: goal evaluation, office vacancy appointments, declarative actions, decision hook, and module decision phase.
        self.current_phase = Phase::Decision as u8;
        let goal_evs = domain::evaluate_goals(&mut self.state);
        if !goal_evs.is_empty() {
            self.state.revision += 1;
            for e in self.commit(goal_evs, &[], None, None)? {
                queue.push_back((e.sequence, 0));
            }
        }
        // Spec 10.3: each vacant office's appointment procedure, caused by the event that made it vacant.
        let (journal, prior) = (&self.journal, &self.prior_events);
        let appts = domain::fill_vacancies(&mut self.state, &|office| Self::vacancy_cause(journal, prior, office))?;
        if !appts.is_empty() {
            self.state.revision += 1;
            for work in appts {
                for e in self.commit(work.pend, &work.causes, None, None)? {
                    queue.push_back((e.sequence, 0));
                }
            }
        }
        let mut auto_intents = self.collect_declarative_intents(tick);
        // Spec 15.3: the intents an earlier tick deferred, because an earlier rival had removed their conditions
        // and their action defers them, are resolved again now, before this tick's own intents.
        let deferred_intents: Vec<AutonomousIntent> = self.state.recs("deferred_intents").map(|(_, v)| autonomous_from_value(v)).collect::<Result<_>>()?;
        if !deferred_intents.is_empty() {
            self.state.collection_mut("deferred_intents").clear();
        }
        auto_intents.splice(0..0, deferred_intents);        // A replay resolves the outputs recorded for this tick and asks no decider (Addendum 01 E12.3: "Replay shall
        // not contact a live external decider or executor."); a live hook's outputs are recorded as an accepted
        // input of the tick (`DECISION_OUTPUTS`), so the frontiers after it can be reconstructed.
        if let Some(recorded) = self.recorded_decisions.remove(&tick) {
            auto_intents.extend(recorded);
        } else if let Some(mut hook) = self.decision_hook.take() {
            let res = hook.collect(&PhaseView(self), &self.decision_observer.clone(), tick, self.cfg.max_candidates_per_decision);
            self.decision_hook = Some(hook);
            let outputs = res?;
            if !outputs.is_empty() {
                let params = Value::map([("intents", Value::List(outputs.iter().map(autonomous_to_value).collect()))]);
                self.log_input(DECISION_OUTPUTS, params, tick - 1, tick);
            }
            auto_intents.extend(outputs);
        }
        for e in self.run_modules(&[], None, &mut |m, ctx| m.handle_phase(ctx, "decision"))? {
            queue.push_back((e.sequence, 0));
        }
        executed += self.run_phase_work(tick, Phase::Decision, &mut queue)?;

        // Phase 7: resolve autonomous intents in stable order (spec 15.3, AT-07).
        self.current_phase = Phase::Resolution as u8;
        // Ties (equal priority and due tick) go by actor id, or, with a rotating order, by a seeded hash of the tick
        // and the actor first, so no actor is always resolved first.
        // A rotating order ties by a seeded digest of the tick and the actor: comparing the digests gives the
        // order their hex text gives (equal-length hex is monotonic), without building one per intent (EDICT
        // 15.3); no world that does not rotate pays anything.
        let rotation = |actor: &str| -> Option<[u8; 32]> {
            self.content.rotating_intent_order.then(|| {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(format!("{}:{}:{}", self.state.seed, tick, actor).as_bytes());
                h.finalize().into()
            })
        };
        auto_intents.sort_by_cached_key(|a| (Reverse(a.priority), a.due_tick, rotation(&a.actor_id), a.actor_id.clone(), a.intent_id.clone()));
        for ai in auto_intents {
            // Spec 15.2: every resolved intent leaves a receipt, success or rejection, so its decision provider
            // can learn the outcome (`command_status(intent_id)`). An intent id is used once.
            let payload_hash = json::hash(&Value::map([
                ("actor_id", ai.actor_id.as_str().into()),
                ("action_id", ai.action_id.as_str().into()),
                ("parameters", ai.parameters.clone()),
            ]));
            // The intent's cause (spec 15.1): an intent naming an event that is not committed is rejected like any
            // other invalid intent, with a receipt.
            let causes = self.causes_of(&ai.parameters);
            let outcome = if self.state.receipts.contains_key(&ai.intent_id) || self.state.receipts.retired(&ai.intent_id) {
                Err(NexusError::new(ErrorCode::DuplicateConflict, format!("intent id {} was already used", ai.intent_id)))
            } else if domain::explicitly_denied(&self.state, &ai.actor_id, &ai.action_id) {
                Err(NexusError::new(ErrorCode::NotAuthorised, format!("{} is denied {}", ai.actor_id, ai.action_id)))
            } else if let Err(e) = &causes {
                Err(e.clone())
            } else if let Some(act) = self.content.action(&ai.action_id).cloned() {
                // Spec 14.2-14.3: an intent may name a content action definition. Its eligibility and precondition
                // are checked against authoritative state now, after every earlier intent this tick, so an intent
                // whose conditions an earlier one removed is rejected; by its execution mode it executes now,
                // starts as a scheduled action or becomes a task for the host (spec 15.4).
                self.start_content_action(&act, &ai, causes.as_deref().unwrap(), &ai.intent_id.clone(), domain::REASON_INTENT)
            } else if ai.action_id == CANCEL_SCHEDULED_ACTION {
                let id = ai.parameters.get("id").and_then(Value::as_str).ok_or_else(|| bad("id names the scheduled action"))?.to_string();
                self.cancel_scheduled_action(&id)
            } else {
                Op::parse(&ai.action_id, &ai.parameters)
                    .and_then(|op| self.transact(&[op], causes.as_deref().unwrap(), Some(ai.intent_id.clone()), Some(ai.actor_id.clone()), domain::REASON_INTENT))
            };
            // Spec 15.3: a later intent whose conditions an earlier one removed this tick is deferred to the next
            // tick when its action says so; it is still queued and leaves no receipt until it resolves.
            let deferred_now = matches!(&outcome, Err(e) if e.code == ErrorCode::PreconditionFailed)
                && self.content.action(&ai.action_id).is_some_and(|a| a.on_rival == crate::rules::RivalPolicy::Defer)
                && self.state.rec("individuals", &ai.actor_id).and_then(|r| r.get("status")).and_then(Value::as_str) == Some("active");
            if deferred_now {
                self.state.collection_mut("deferred_intents").insert(ai.intent_id.clone(), std::sync::Arc::new(autonomous_to_value(&ai)));
            }
            if !deferred_now && !matches!(&outcome, Err(e) if e.code == ErrorCode::Internal || e.code == ErrorCode::DuplicateConflict) {
                let mut receipt = Receipt::new(&ai.intent_id, Status::Completed);
                match &outcome {
                    Ok(events) => receipt.event_refs = events.iter().map(|e| e.event_id.clone()).collect(),
                    Err(e) => {
                        receipt.status = Status::Failed;
                        receipt.code = Some(e.code);
                        receipt.message = e.message.clone();
                    }
                }
                receipt.authority_revision = Some(self.revision());
                self.state.receipts.insert(ai.intent_id.clone(), state::StoredReceipt { payload_hash, receipt });
            }
            match outcome {
                Ok(events) => {
                    for e in events {
                        queue.push_back((e.sequence, 0));
                    }
                    if self.cfg.diagnostics_enabled {
                        self.traces.push(DecisionTrace {
                            tick,
                            actor_id: ai.actor_id,
                            intent_id: ai.intent_id,
                            action_id: ai.action_id,
                            priority: ai.priority,
                            outcome: "completed".into(),
                            reason: String::new(),
                        });
                    }
                }
                Err(e) if e.code == ErrorCode::Internal => return Err(e),
                Err(e) => {
                    if self.cfg.diagnostics_enabled {
                        self.traces.push(DecisionTrace {
                            tick,
                            actor_id: ai.actor_id,
                            intent_id: ai.intent_id,
                            action_id: ai.action_id,
                            priority: ai.priority,
                            outcome: "rejected".into(),
                            reason: e.message,
                        });
                    }
                }
            }
        }
        executed += self.run_phase_work(tick, Phase::Resolution, &mut queue)?;

        // Phase 8: reactions.
        self.current_phase = Phase::Reactions as u8;
        let deferred = self.react(queue)?;
        // Addendum 01 E6: the stabilization rules declared for the tick boundary, and the reactions to what they
        // commit, before the tick's projections and its commitment.
        if !self.content.stabilization.is_empty() {
            self.settle_unit(crate::general::Boundary::Tick, VecDeque::new())?;
        }

        // Phase 9: terminal conditions and projections.
        self.current_phase = Phase::Projections as u8;
        executed += self.run_phase_work(tick, Phase::Projections, &mut VecDeque::new())?;
        self.update_projections()?;

        // Phase 10: commit. The content invariants hold at the tick's commitment boundary, or the tick is refused.
        self.check_content_invariants()?;
        self.current_phase = 0;
        Ok(TickResult { tick, commands_executed: executed, events_committed: self.tick_events, reactions_deferred: deferred })
    }

    /// The event that made `office` vacant: its last `office.vacated`, else its `office.created`. It
    /// authorises what the appointment procedure does with the vacancy (spec 10.3: the event that authorised it).
    fn vacancy_cause(journal: &[Shared<Event>], prior: &BTreeMap<u64, Shared<Event>>, office: &str) -> Option<String> {
        Self::latest_event(journal, prior, |e| matches!(e.event_type.as_str(), "office.created" | "office.vacated") && e.subject_ids.first().map(String::as_str) == Some(office))
    }

    fn execute(&mut self, intent: &Intent) -> Result<Vec<Shared<Event>>> {
        let reservation_to_hold = if intent.action_type == "core:reserve" {
            match intent.parameters.get("reservation") {
                None => Ok(None),
                Some(v) => nexus::Reservation::from_value(v).map(Some),
            }
        } else {
            Ok(None)
        };
        let reservation_to_release = if intent.action_type == "core:release" {
            match intent.parameters.get("reservation_id") {
                None => Ok(None),
                Some(Value::Str(id)) if !id.is_empty() => Ok(Some(id.to_string())),
                Some(_) => Err(bad("reservation_id must be a non-empty string")),
            }
        } else {
            Ok(None)
        };
        let tracking_error = reservation_to_hold.as_ref().err().or(reservation_to_release.as_ref().err()).cloned();
        let scope = intent.parameters.get("authority_scope").and_then(Value::as_str);
        let mut command_params = intent.parameters.clone();
        // Spec 10.4: a grant identifies its grantor; a grant command that names none is given by its issuer.
        let mut grantor_check = Ok(());
        if intent.action_type == "core:grant_authority" {
            match command_params.get("grantor").and_then(Value::as_str) {
                None => {
                    if let Value::Map(m) = &mut command_params {
                        m.insert("grantor".into(), intent.issuer_id.as_str().into());
                    }
                }
                // A named grantor is a subject of the world (spec 10.4); the issuer itself needs no record.
                Some(g) if g != intent.issuer_id && !self.grant_subject_exists(g) => grantor_check = Err(state::unknown(g)),
                _ => {}
            }
        }
        let auth_check = if let Err(e) = self.lease_fence(intent) {
            Err(e)
        } else if let Err(e) = grantor_check {
            Err(e)
        } else if let Err(e) = self.institutional_decision_authority(intent) {
            Err(e)
        } else if let Some(actor) = &intent.actor_ref {
            if domain::explicitly_denied_in(&self.state, actor, &intent.action_type, scope) {
                Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} is denied {}", intent.action_type)))
            } else if intent.parameters.get("require_authority").and_then(Value::as_bool) == Some(true)
                && !domain::authorised_in(&self.state, actor, &intent.action_type, scope)
            {
                Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} lacks authority for {}", intent.action_type)))
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        let action = self.content.action(&intent.action_type).cloned();
        let outcome = if let Some(e) = tracking_error {
            Err(e)
        } else {
            self.causes_of(&intent.parameters).and_then(|causes| match action {
            // A content action from the host: resolved like an actor's intent (precondition against the state as it
            // stands, then the command and the action's effects in one transaction), acting as `actor_ref` or the
            // issuer. Capabilities are not checked: the host is the authority for its own reports.
            Some(act) => {
                let ai = AutonomousIntent {
                    intent_id: intent.operation_id.clone(),
                    actor_id: intent.actor_ref.clone().unwrap_or_else(|| intent.issuer_id.clone()),
                    action_id: act.id.clone(),
                    parameters: intent.parameters.clone(),
                    priority: 0,
                    due_tick: self.state.tick,
                };
                let mut act = act;
                std::sync::Arc::make_mut(&mut act).required_capabilities.clear();
                // A host command that names a content action starts it by its execution mode too (spec 14.2).
                auth_check.and_then(|_| self.start_content_action(&act, &ai, &causes, &intent.operation_id.clone(), domain::REASON_COMMAND))
            }
            None if intent.action_type == CANCEL_SCHEDULED_ACTION => auth_check.and_then(|_| {
                let id = intent.parameters.get("id").and_then(Value::as_str).ok_or_else(|| bad("id names the scheduled action"))?.to_string();
                self.cancel_scheduled_action(&id)
            }),
            None if intent.action_type == "core:resolve_external_task" => auth_check.and_then(|_| {
                // Spec 14.2 external mode and 19.1 step 6: a task that stands for a content action applies the
                // outcome's effects as it completes, in the same transaction as the resolution.
                let task = intent.parameters.get("task").and_then(Value::as_str).and_then(|id| self.state.rec("external_tasks", id)).cloned().unwrap_or(Value::Null);
                let result = intent.parameters.get("result").cloned().unwrap_or(Value::Null);
                let outcome_ops = self.external_action_outcome_ops(&task, &result)?;
                let mut ops = vec![Op::parse(&intent.action_type, &intent.parameters)?];
                ops.extend(outcome_ops);
                self.transact(&ops, &causes, Some(intent.operation_id.clone()), intent.actor_ref.clone(), domain::REASON_COMMAND)
            }),
            None => auth_check
                .and_then(|_| self.refuse_if_restricted(&intent.action_type, intent.actor_ref.as_deref()))
                .and_then(|_| Op::parse(&intent.action_type, &command_params))
                .and_then(|op| self.transact(&[op], &causes, Some(intent.operation_id.clone()), intent.actor_ref.clone(), domain::REASON_COMMAND)),
            })
        };
        let mut receipt = Receipt::new(&intent.operation_id, Status::Completed);
        // What the transaction recorded for the operation (the outcome an action resolved to) stays on its receipt.
        if let Some(st) = self.state.receipts.get(&intent.operation_id) {
            receipt.details = st.receipt.details.clone();
        }
        let events = match outcome {
            Ok(events) => {
                if let Ok(Some(req)) = reservation_to_hold {
                    self.state.collection_mut("reservations").insert(req.reservation_id.clone(), std::sync::Arc::new(req.to_value()));
                }
                if let Ok(Some(id)) = reservation_to_release {
                    if self.state.has_collection("reservations") {
                        self.state.collection_mut("reservations").remove(&id);
                    }
                }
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

    /// Whether `id` is an individual, an institution or an office: a grant may name one as its grantor.
    fn grant_subject_exists(&self, id: &str) -> bool {
        self.state.rec("individuals", id).is_some() || self.state.rec("institutions", id).is_some() || self.state.rec("offices", id).is_some()
    }

    /// An institutional question (spec 10.5 External) is answered by the decision authority of the institution:
    /// when another authority holds the decision scope of the institution (ED-A020), only its holder may resolve
    /// the task.
    fn institutional_decision_authority(&self, intent: &Intent) -> Result<()> {
        if intent.action_type != "core:resolve_external_task" {
            return Ok(());
        }
        let Some(task) = intent.parameters.get("task").and_then(Value::as_str).and_then(|id| self.state.rec("external_tasks", id)) else { return Ok(()) };
        if task.get("kind").and_then(Value::as_str) != Some(domain::INSTITUTION_DECISION_TASK_KIND) {
            return Ok(());
        }
        let institution = task.get("subject").and_then(Value::as_str).unwrap_or("");
        match self.decision_leases.current(institution).filter(|l| l.active) {
            Some(lease) if lease.holder != intent.issuer_id => Err(NexusError::new(ErrorCode::NotAuthorised, format!("the decision on {institution} belongs to {} at epoch {}; a result from {} is refused", lease.holder, lease.epoch, intent.issuer_id))),
            _ => Ok(()),
        }
    }

    /// Refuses an operation an active restriction rule prohibits, whoever requests it: a host, an actor, a
    /// narrative graph or a procedure (Addendum 01 E5.2 stage 3, "Evaluate authoritative preconditions and
    /// applicable restrictions."; ED-A018: OMEN "shall not independently authorize a world operation that fails the
    /// EDICT rule evaluator").
    fn refuse_if_restricted(&self, op_type: &str, actor: Option<&str>) -> Result<()> {
        let rules = self.active_rules();
        if rules.is_empty() {
            return Ok(());
        }
        crate::ext::evaluate_cost_and_restrictions(&self.state, op_type, actor, 0, &rules).map(|_| ())
    }

    /// Runs `f`, an effect group whose arguments may draw before its transaction begins; if it fails (other than
    /// internally, which fails the whole unit), the random counters are those before it (Addendum 01 ED-A014:
    /// "restore transaction-local state, reservations, random counters, and provisional event IDs"). Only an
    /// attempt whose expressions (or an invariant its transaction checks) can draw needs the backup: the map is
    /// not copied for the attempts that cannot.
    fn with_streams_restored_on_failure(&mut self, draws: bool, f: impl FnOnce(&mut World) -> Result<Vec<Shared<Event>>>) -> Result<Vec<Shared<Event>>> {
        let streams = (draws || self.flags.invariant_draws).then(|| self.state.rng.clone());
        let out = f(self);
        if out.as_ref().is_err_and(|e| e.code != ErrorCode::Internal) {
            if let Some(streams) = streams {
                self.state.rng = streams;
            }
        }
        out
    }

    /// The events a command or an intent names as its cause, from its `cause_event_id` parameter (the intent
    /// field of spec 15.1, carried in the parameters because `nexus::Intent` has no field of its own). It must
    /// name an event this world has already committed (spec 20: no forward cause references), so a command admitted
    /// now cannot be invalidated by a later tick. A command that names none has no cause.
    fn causes_of(&self, params: &Value) -> Result<Vec<String>> {
        match params.get("cause_event_id") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Str(c)) => {
                let n = c.strip_prefix("event:").and_then(|x| x.parse::<u64>().ok());
                match n {
                    Some(n) if n >= 1 && n < self.state.next_event_seq => Ok(vec![c.to_string()]),
                    Some(_) => Err(NexusError::new(
                        ErrorCode::UnknownReference,
                        format!("cause {c} is not committed yet; the world is at event:{}", self.state.next_event_seq - 1),
                    )),
                    None => Err(bad(&format!("cause_event_id must be an event id such as event:12, not {c:?}"))),
                }
            }
            Some(_) => Err(bad("cause_event_id must be an event id string")),
        }
    }

    /// Applies `ops` as one transaction on behalf of `reason` (who makes the change; see
    /// `domain::REASON_*`), every event they commit caused by `causes`, grouped by `corr` and made by `actor`.
    fn transact(&mut self, ops: &[Op], causes: &[String], corr: Option<String>, actor: Option<String>, reason: &str) -> Result<Vec<Shared<Event>>> {
        // Every command can have several effects before a later effect or invariant fails. The copy-on-write
        // backup covers all of them: no mutating path can commit its earlier writes when the unit is refused.
        let backup = Some(self.state.clone());
        let mut pend = Vec::new();
        for op in ops {
            match ops::apply_in(&mut self.state, &self.content, op, reason) {
                Ok(p) => pend.extend(p),
                Err(e) => {
                    if let Some(b) = backup {
                        self.state = b;
                    }
                    return Err(e);
                }
            }
        }
        if let Err(e) = self.check_content_invariants() {
            if let Some(b) = backup {
                self.state = b;
            }
            return Err(e);
        }
        // ED-03.T1: a unit that would break the conservation of a declared resource is refused before it commits.
        if let Err(m) = self.ledger_check(&pend) {
            if let Some(b) = backup {
                self.state = b;
            }
            return Err(NexusError::new(ErrorCode::InvalidTransition, m));
        }
        self.state.revision += 1;
        self.commit(pend, causes, corr, actor)
    }

    /// The conservation of the resources the content declares `conserved` or with a `conserved_total`, checked for a
    /// commitment of `pend` against the totals of the last commitment (`State::ledger_totals`; EDICT 12.2: "Production
    /// and consumption shall use explicit source and sink records"; Addendum 01 E6: "Storage invariants must hold at
    /// every commitment boundary"; BA-CAR-001 ED-03). For each such resource:
    /// - the change in what its accounts hold in all equals what the committed ledger events record: produced, less
    ///   consumed, less expired. Nothing is created or destroyed except by a ledger operation that records it;
    /// - with a declared total, nothing of it is consumed: the quantity, once issued, is kept (an expired quantity
    ///   leaves the accounts through its own sink and still counts in the total), and what the accounts hold plus what
    ///   has expired never exceeds the declared total. The total is issued by production, in one or several units,
    ///   up to the declared total and no further.
    ///
    /// Returns the totals after the commitment, or what it would break.
    fn ledger_check(&self, pend: &[ops::Pending]) -> std::result::Result<Vec<(String, (i64, i64))>, String> {
        Self::ledger_check_in(&self.content, &self.state, pend)
    }

    fn ledger_check_in(content: &Content, state: &State, pend: &[ops::Pending]) -> std::result::Result<Vec<(String, (i64, i64))>, String> {
        let mut out = Vec::new();
        for (res, def) in &content.resource_defs {
            if !def.conserved && def.conserved_total.is_none() {
                continue;
            }
            let (before, expired_before) = state.ledger_totals.get(res).copied().unwrap_or((0, 0));
            let after = state.label(res).map_or(0, |r| state.accounts.total(r));
            let overflow = || format!("conservation total overflow for {res}");
            let (mut produced, mut consumed, mut expired) = (0i128, 0i128, 0i128);
            for p in pend {
                if p.payload.get("resource").and_then(Value::as_str) != Some(res.as_str()) {
                    continue;
                }
                let q = p.payload.get("quantity").and_then(Value::as_int).unwrap_or(0) as i128;
                match p.event_type.as_str() {
                    "resource.produced" => produced += q,
                    "resource.consumed" => consumed += q,
                    "resource.expired" => expired += q,
                    _ => {}
                }
            }
            let recorded = produced - consumed - expired;
            if after - i128::from(before) != recorded {
                return Err(format!(
                    "conservation of {res}: the accounts' total would move from {before} to {after}, but the ledger records {recorded} (produced {produced}, consumed {consumed}, expired {expired})"
                ));
            }
            if let Some(total) = def.conserved_total {
                if consumed > 0 {
                    return Err(format!("conservation of {res}: its conserved total is declared ({total}); a unit may not destroy any of it (consumed {consumed})"));
                }
                let issued = after + i128::from(expired_before) + expired;
                if issued > i128::from(total) {
                    return Err(format!("conservation of {res}: the unit would take the total to {issued}, above the declared conserved total {total}"));
                }
            }
            let after = i64::try_from(after).map_err(|_| overflow())?;
            let expired = i64::try_from(i128::from(expired_before) + expired).map_err(|_| overflow())?;
            out.push((res.clone(), (after, expired)));
        }
        Ok(out)
    }

    /// The totals `State::ledger_totals` holds for a state restored with `journal` (expired quantities are read off it).
    fn rebuild_ledger_totals(content: &Content, st: &mut State, journal: &[Shared<Event>]) {
        st.ledger_totals.clear();
        for (res, def) in &content.resource_defs {
            if !def.conserved && def.conserved_total.is_none() {
                continue;
            }
            let held = st.label(res).map_or(0, |r| st.accounts.unordered().fold(0i64, |n, a| n.saturating_add(a.balance(r))));
            let expired = journal
                .iter()
                .filter(|e| e.event_type == "resource.expired" && e.payload.get("resource").and_then(Value::as_str) == Some(res.as_str()))
                .fold(0i64, |n, e| n.saturating_add(e.payload.get("quantity").and_then(Value::as_int).unwrap_or(0)));
            st.ledger_totals.insert(res.clone(), (held, expired));
        }
    }

    fn commit(&mut self, pend: Vec<ops::Pending>, causes: &[String], corr: Option<String>, actor: Option<String>) -> Result<Vec<Shared<Event>>> {
        // ED-03.T1 at every commitment point: an operation was refused before this (`Self::transact`); anything else
        // that would break a declared resource's conservation aborts its unit, which rolls back whole.
        let totals = self.ledger_check(&pend).map_err(|m| NexusError::new(ErrorCode::Internal, format!("a commitment would break {m}")))?;
        self.fault_at(FaultPoint::Before)?;
        for c in causes {
            let n = c.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok());
            if !n.map_or(false, |n| n >= 1 && n < self.state.next_event_seq) {
                return Err(NexusError::new(ErrorCode::Internal, format!("invalid cause reference {c}")));
            }
        }
        let source = self.instance_id();
        let mut out = Vec::new();
        // Where an individual left from in this transaction, for an event about someone who is no longer anywhere.
        let departed: BTreeMap<String, String> = pend
            .iter()
            .filter(|p| p.event_type == "individual.departed")
            .filter_map(|p| Some((p.payload.get("individual")?.as_str()?.to_string(), p.payload.get("place")?.as_str()?.to_string())))
            .collect();
        for mut p in pend {
            if p.visibility == WITNESSED || (p.visibility == "public" && self.content.witnessed_events.contains(&p.event_type)) {
                let (place, seen_by) = domain::witnesses(&self.state, actor.as_deref(), &p.subjects, &p.payload, &departed);
                if p.payload == Value::Null {
                    p.payload = Value::Map(BTreeMap::new().into());
                }
                if let Value::Map(m) = &mut p.payload {
                    m.insert("witnesses".into(), Value::List(seen_by.into_iter().map(Value::from).collect()));
                    m.insert("witnessed_at".into(), place.map_or(Value::Null, Value::from));
                }
                p.visibility = WITNESSED.into();
            }
            let seq = self.state.next_event_seq;
            self.state.next_event_seq += 1;
            let ev = Shared::new(Event {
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
            });
            let index = self.lineage_index.get_mut();
            if index.len == self.journal.len() {
                index.push(&ev);
            }
            self.journal.push(ev.clone());
            out.push(ev);
        }
        self.tick_events += out.len();
        self.state.ledger_totals.extend(totals);
        self.fault_at(FaultPoint::After)?;
        Ok(out)
    }

    /// Takes back the journal to its first `len` events (a failed unit), and the lineage index with it.
    fn truncate_journal(&mut self, len: usize) {
        self.lineage_index.get_mut().pop_to(&self.journal, len);
        self.journal.truncate(len);
    }

    /// The committed event of sequence `seq`, in this world's journal or, in a reconstruction made for a query, among
    /// the earlier events it kept ([`Self::journal_base`]).
    fn event_at(&self, seq: u64) -> Option<&Shared<Event>> {
        match (seq as usize).checked_sub(self.journal_base + 1) {
            Some(i) => self.journal.get(i),
            None => self.prior_events.get(&seq),
        }
    }

    /// The latest committed event that `pred` accepts, from the journal and then the earlier events kept.
    fn latest_event(journal: &[Shared<Event>], prior: &BTreeMap<u64, Shared<Event>>, pred: impl Fn(&Event) -> bool) -> Option<String> {
        journal.iter().rev().find(|e| pred(e)).or_else(|| prior.values().rev().find(|e| pred(e))).map(|e| e.event_id.clone())
    }

    /// The events before `point`'s journal length that a tick run from its state may read again: those of the
    /// reactions it deferred, the latest acceptance or reveal of each pending operation (the cause of its resolution),
    /// and the latest creation or vacancy of each office (the cause of an appointment). Found through the lineage
    /// index, so the cost follows those records and not the journal's length.
    fn prior_events_for(&self, point: &HistoryPoint) -> BTreeMap<u64, Shared<Event>> {
        self.required_causes(&point.state, point.journal_len)
    }

    fn required_causes(&self, state: &State, journal_len: usize) -> BTreeMap<u64, Shared<Event>> {
        let len = (self.journal_base + journal_len) as u64;
        let mut index = self.lineage_index.borrow_mut();
        index.extend(&self.journal);
        let mut wanted: BTreeSet<u64> = state.deferred.iter().filter_map(|id| id.strip_prefix("event:").and_then(|n| n.parse::<u64>().ok())).collect();
        let latest = |subject: &str, types: &[&str]| -> Option<u64> {
            index.by_subject.get(subject).into_iter().flatten().rev().copied().chain(self.prior_events.keys().rev().copied()).filter(|&n| n <= len).find(|&n| {
                let e = self.event_at(n).expect("indexed event");
                types.contains(&e.event_type.as_str()) && e.subject_ids.first().map(String::as_str) == Some(subject)
            })
        };
        for (id, _) in state.recs(crate::general::PENDING) {
            wanted.extend(latest(id, &["operation.accepted", "operation.revealed"]));
        }
        for (id, _) in state.recs("offices") {
            wanted.extend(latest(id, &["office.created", "office.vacated"]));
        }
        wanted.into_iter().filter(|&n| n >= 1 && n <= len).filter_map(|n| self.event_at(n).map(|e| (n, e.clone()))).collect()
    }

    /// The observer-readable causal lineage of a query's subjects among the first `limit` events of this world's
    /// journal (a recorded frontier's journal is a prefix of it): each readable event that names one of the query's or
    /// the page's subjects, and each readable event caused by one already in the lineage, in sequence order. Read off
    /// the lineage index, so its cost follows the lineage, not the journal's length. A query that names no subject
    /// takes every readable event.
    fn lineage(&self, limit: usize, query: &Value, page: &ProjectionPage, observer: &Observer) -> Vec<LineageRef> {
        let subjects = lineage_subjects(query, page);
        let limit = limit.min(self.journal_base + self.journal.len());
        if subjects.is_empty() {
            return lineage_for_query(&self.journal[..limit.saturating_sub(self.journal_base)], query, page, observer);
        }
        let mut index = self.lineage_index.borrow_mut();
        index.extend(&self.journal);
        let mut candidates: BTreeSet<u64> = subjects.iter().filter_map(|s| index.by_subject.get(s)).flatten().copied().filter(|&n| n as usize <= limit).collect();
        let mut out = Vec::new();
        while let Some(seq) = candidates.pop_first() {
            let e = &self.journal[seq as usize - 1 - self.journal_base];
            if !event_readable(e, observer) {
                continue;
            }
            out.push(LineageRef {
                event_id: e.event_id.clone(),
                sequence: e.sequence,
                tick: e.tick,
                event_type: e.event_type.clone(),
                cause_event_ids: e.cause_event_ids.clone(),
                correlation_id: e.correlation_id.clone(),
            });
            if let Some(effects) = index.effects.get(&seq) {
                candidates.extend(effects.iter().copied().filter(|&n| n as usize <= limit));
            }
        }
        out
    }

    fn rule_on_cooldown(&self, rule_id: &str, cooldown: Option<Tick>) -> bool {
        let Some(cd) = cooldown else { return false };
        if cd <= 0 {
            return false;
        }
        self.state
            .rec("rule_cooldowns", rule_id)
            .and_then(|r| r.get("last_tick"))
            .and_then(Value::as_int)
            .map_or(false, |last| self.state.tick - last < cd)
    }

    fn record_rule_fired(&mut self, rule_id: &str) {
        let tick = self.state.tick;
        if self.state.rec("rule_cooldowns", rule_id).is_some() {
            self.state.update("rule_cooldowns", rule_id, vec![("last_tick", tick.into())]);
        } else {
            self.state.put_new("rule_cooldowns", rule_id, "rule_cooldown", vec![("last_tick", tick.into())]);
        }
    }

    fn fire_rule(&mut self, rule: &crate::rules::Rule, ev: &Event, causes: &[String]) -> Result<Vec<Shared<Event>>> {
        let verdict = match &rule.condition {
            None => Ok(true),
            Some(c) => c
                .eval(&mut self.state, Some(ev))
                .and_then(|v| v.as_bool().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "condition must be boolean"))),
        };
        match verdict {
            Ok(true) => {}
            Ok(false) => {
                self.trace_rule(&rule.id, ev, "condition_false", "", &[]);
                return Ok(Vec::new());
            }
            Err(e) => {
                self.trace_rule(&rule.id, ev, "failed", &format!("condition: {}", e.message), &[]);
                self.rule_failed(&rule.id, ev, &e)?;
                return Ok(Vec::new());
            }
        }
        if rule.cooldown.is_some() {
            self.record_rule_fired(&rule.id);
        }
        // Addendum 01 ED-A014: an effect group that fails restores the random counters its arguments drew. Only
        // a group whose arguments (or an invariant its transaction checks) can draw needs the backup: the map is
        // not copied for the rules that cannot.
        let streams = (rule.draws || self.flags.invariant_draws).then(|| self.state.rng.clone());
        let applied = rule
            .effects
            .iter()
            .map(|f| f.instantiate(&mut self.state, ev))
            .collect::<Result<Vec<Op>>>()
            .and_then(|ops| self.transact(&ops, causes, ev.correlation_id.clone(), None, domain::REASON_RULE));
        if applied.as_ref().is_err_and(|e| e.code != ErrorCode::Internal) {
            if let Some(streams) = streams {
                self.state.rng = streams;
            }
        }
        match applied {
            Ok(events) => {
                self.trace_rule(&rule.id, ev, "fired", "", &events);
                Ok(events)
            }
            Err(e) if e.code == ErrorCode::Internal => Err(e),
            Err(e) => {
                self.trace_rule(&rule.id, ev, "failed", &format!("{}: {}", e.code.as_str(), e.message), &[]);
                self.rule_failed(&rule.id, ev, &e)?;
                Ok(Vec::new())
            }
        }
    }

    fn run_scheduled_rules(&mut self, tick: Tick) -> Result<Vec<Shared<Event>>> {
        let mut out = Vec::new();
        let synthetic = Event {
            event_id: format!("scheduled:{tick}"),
            source: self.instance_id(),
            sequence: 0,
            tick,
            event_type: "scheduled".into(),
            actor_id: None,
            subject_ids: vec![],
            payload: Value::map([("tick", tick.into())]),
            cause_event_ids: vec![],
            correlation_id: None,
            visibility: "public".into(),
            schema_version: 1,
        };
        // Only the rules a scheduled trigger fires, read off the trigger index in content order.
        let scheduled = self.triggers.scheduled.clone();
        for &ri in scheduled.iter() {
            let rule = self.content.rules[ri].clone();
            if let crate::rules::RuleTrigger::Scheduled { every } = rule.trigger_kind {
                if tick > 0 && tick % every == 0 && !self.rule_on_cooldown(&rule.id, rule.cooldown) {
                    out.extend(self.fire_rule(&rule, &synthetic, &[])?);
                }
            }
        }
        Ok(out)
    }

    /// Explicitly triggers rules registered with `{"host": "<name>"}` (spec 16.1). The trigger is an accepted input
    /// of the log ([`HOST_TRIGGER`]), so the frontiers after it are reconstructed with what its rules did.
    ///
    /// The trigger is one unit: if it fails, what its rules committed before the failure is put back and nothing is
    /// logged, as for a tick (spec 17).
    pub fn trigger_host_rules(&mut self, trigger_name: &str, payload: Value) -> Result<Vec<Shared<Event>>> {
        let (tick, revision_before) = (self.state.tick, self.state.revision);
        self.commit_points = 0;
        let backup = (self.state.clone(), self.journal.len(), self.modules.clone(), self.rule_traces.len(), self.tick_events);
        match self.fire_host_rules(trigger_name, payload.clone()) {
            Ok(events) => {
                let params = Value::map([("trigger", trigger_name.into()), ("payload", payload), ("revision_before", (revision_before as i64).into())]);
                self.log_input(HOST_TRIGGER, params, tick, tick);
                self.settled = None;
                Ok(events)
            }
            Err(e) => {
                self.state = backup.0;
                self.truncate_journal(backup.1);
                self.modules = backup.2;
                self.rule_traces.truncate(backup.3);
                self.tick_events = backup.4;
                Err(e)
            }
        }
    }

    fn fire_host_rules(&mut self, trigger_name: &str, payload: Value) -> Result<Vec<Shared<Event>>> {
        let synthetic = Event {
            event_id: format!("host_trigger:{trigger_name}:{}", self.state.tick),
            source: self.instance_id(),
            sequence: 0,
            tick: self.state.tick,
            event_type: format!("host:{trigger_name}"),
            actor_id: None,
            subject_ids: vec![],
            payload,
            cause_event_ids: vec![],
            correlation_id: Some(format!("host_trigger:{trigger_name}")),
            visibility: "public".into(),
            schema_version: 1,
        };
        let mut out = Vec::new();
        // Only the rules this host trigger fires, read off the trigger index in content order.
        let triggered: std::sync::Arc<[usize]> = self.state.label(trigger_name).and_then(|l| self.triggers.host.get(&l).cloned()).unwrap_or_default();
        for &ri in triggered.iter() {
            let rule = self.content.rules[ri].clone();
            if matches!(&rule.trigger_kind, crate::rules::RuleTrigger::Host(n) if n == trigger_name)
                && !self.rule_on_cooldown(&rule.id, rule.cooldown)
            {
                out.extend(self.fire_rule(&rule, &synthetic, &[])?);
            }
        }
        Ok(out)
    }

    /// The operations a content action performs for an intent, once the actor is eligible and the precondition
    /// holds (spec 14.2, 15.2 steps 2-8): its command, then its effects, all evaluated from the same state and
    /// committed together. Immediate execution: reservations are checked and released, costs consumed.
    fn content_action_ops(&mut self, act: &crate::ActionDef, ai: &AutonomousIntent) -> Result<Vec<Op>> {
        Ok(self.content_action_ops_phase(act, ai, ActionPhase::Immediate)?.0)
    }

    fn content_action_ops_phase(&mut self, act: &crate::ActionDef, ai: &AutonomousIntent, phase: ActionPhase) -> Result<(Vec<Op>, String)> {
        let instance_id = self.instance_id();
        Self::content_action_ops_phase_in(&mut self.state, &instance_id, act, ai, phase)
    }

    fn content_action_ops_in(state: &mut State, instance_id: &str, act: &crate::ActionDef, ai: &AutonomousIntent) -> Result<Vec<Op>> {
        Self::content_action_ops_phase_in(state, instance_id, act, ai, ActionPhase::Immediate).map(|(ops, _)| ops)
    }

    /// The operations of an action for an intent at a phase of its life, and the name of the outcome chosen:
    /// the actor's capabilities (spec 14.2 "Actor eligibility and required capabilities"), its authority where the
    /// action requires it ("permission requirements"), the parameters' types ("Parameter types"), the precondition
    /// and the restrictions, then the command, the outcome's effects ("outcome alternatives", 15.2 step 5), the
    /// reservations (15.4: "reserve its required resources at start"; checked and released at an immediate
    /// execution) and the costs (consumed at an immediate execution or at the completion of a scheduled one).
    fn content_action_ops_phase_in(state: &mut State, instance_id: &str, act: &crate::ActionDef, ai: &AutonomousIntent, phase: ActionPhase) -> Result<(Vec<Op>, String)> {
        let caps: Vec<String> = state
            .rec("individuals", &ai.actor_id)
            .and_then(|r| r.get("capabilities"))
            .and_then(Value::as_list)
            .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if let Some(missing) = act.required_capabilities.iter().find(|c| !caps.contains(c)) {
            return Err(NexusError::new(ErrorCode::MissingCapability, format!("{} lacks {missing} for {}", ai.actor_id, act.id)));
        }
        for (name, kind) in &act.parameter_types {
            match ai.parameters.get(name) {
                Some(v) if kind.holds(v) => {}
                Some(_) => return Err(bad(&format!("parameter {name} of {} is not of its declared type", act.id))),
                None if act.parameters.contains_key(name) => {}
                None => return Err(bad(&format!("parameter {name} of {} is required", act.id))),
            }
        }
        if act.requires_authority && !domain::authorised_in(state, &ai.actor_id, &act.id, act.authority_scope.as_deref()) {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{} lacks authority for {}", ai.actor_id, act.id)));
        }
        domain::refuse_params_if_held(state, &act.id, &ai.parameters)?;
        domain::require_offer_slot(state, &act.id, &ai.actor_id)?;
        let rules = crate::general::active_rules(state);
        if !rules.is_empty() {
            crate::ext::evaluate_cost_and_restrictions(state, &act.id, Some(&ai.actor_id), 0, &rules)?;
        }
        let mut fields = ai.parameters.as_map().cloned().unwrap_or_default();
        fields.insert("actor_id".into(), ai.actor_id.as_str().into());
        // The fields the action's expressions read are those the decision procedure read when it chose the action
        // (collect_declarative_intents: actor_id and tick), with the intent's parameters.
        let mut read = fields.clone();
        read.entry("tick".into()).or_insert_with(|| state.tick.into());
        let ctx = Event {
            event_id: format!("intent:{}", ai.intent_id),
            source: instance_id.to_string(),
            sequence: 0,
            tick: state.tick,
            event_type: act.id.clone(),
            actor_id: Some(ai.actor_id.clone()),
            subject_ids: vec![ai.actor_id.clone()],
            payload: Value::Map(read.into()),
            cause_event_ids: vec![],
            correlation_id: Some(ai.intent_id.clone()),
            visibility: "public".into(),
            schema_version: 1,
        };
        if let Some(pre) = &act.precondition {
            match pre.eval(state, Some(&ctx))? {
                Value::Bool(true) => {}
                _ => {
                    // The refusal says the same whether the precondition is false or unknown, so a receipt never
                    // tells a scoped decision provider whether a concealed condition exists (ED-A019).
                    return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("the precondition of {} does not hold", act.id)));
                }
            }
        }
        let mut params = fields.clone();
        params.remove("actor_id");
        for (k, e) in &act.parameters {
            params.insert(k.into(), e.eval(state, Some(&ctx))?);
        }
        if act.command == crate::ops::EMIT {
            params.entry("event_type".into()).or_insert_with(|| act.id.as_str().into());
            params.entry("payload".into()).or_insert_with(|| Value::Map(fields.into()));
        }
        // At the start of a scheduled action only its reservations are taken (spec 15.4); the command, the
        // effects and the costs wait for its completion.
        if phase == ActionPhase::Start {
            let mut ops = Vec::new();
            for held in &act.reservations {
                let account = match held.account.eval(state, Some(&ctx))? {
                    Value::Str(a) => a,
                    _ => return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("the account of a reservation of {} is not an entity id", act.id))),
                };
                let quantity = match held.quantity.eval(state, Some(&ctx))? {
                    Value::Int(q) if q > 0 => q,
                    _ => return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("the quantity of a reservation of {} is not a positive integer", act.id))),
                };
                ops.push(Op::Reserve { account: account.to_string(), resource: held.resource.clone(), quantity });
            }
            return Ok((ops, "default".to_string()));
        }
        let mut ops = vec![Op::parse(&act.command, &Value::Map(params.into()))?];
        // Spec 15.2 step 5: the outcome with the action's configured rule. The first alternative whose condition
        // holds names the outcome and supplies its effects; otherwise the action's own effects, "default".
        let mut outcome = "default".to_string();
        let chosen = act.outcomes.iter().find(|o| o.when.as_ref().map_or(true, |when| matches!(when.eval(state, Some(&ctx)), Ok(Value::Bool(true)))));
        let effects = match chosen {
            Some(o) => {
                outcome = o.name.clone();
                &o.effects
            }
            None => &act.effects,
        };
        for e in effects {
            ops.push(e.instantiate(state, &ctx)?);
        }
        let quantity = |cost: &crate::rules::CostSpec, state: &mut State| -> Result<(String, String, i64)> {
            let account = match cost.account.eval(state, Some(&ctx))? {
                Value::Str(a) => a,
                _ => return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("the account of a cost of {} is not an entity id", act.id))),
            };
            let quantity = match cost.quantity.eval(state, Some(&ctx))? {
                Value::Int(q) if q > 0 => q,
                _ => return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("the quantity of a cost of {} is not a positive integer", act.id))),
            };
            Ok((account.to_string(), cost.resource.clone(), quantity))
        };
        if phase != ActionPhase::Start {
            for cost in &act.costs {
                let (account, resource, quantity) = quantity(cost, state)?;
                ops.push(Op::Consume { account, resource, quantity });
            }
        }
        if phase != ActionPhase::Complete {
            for held in &act.reservations {
                let (account, resource, quantity) = quantity(held, state)?;
                ops.push(Op::Reserve { account: account.clone(), resource: resource.clone(), quantity });
                if phase == ActionPhase::Immediate {
                    ops.push(Op::Release { account, resource, quantity });
                }
            }
        }
        Ok((ops, outcome))
    }
    /// Spec 14.2 execution modes and 15.4: an intent that names a content action starts it. An immediate action
    /// executes now (command, outcome effects, costs; reservations checked and released). A scheduled action
    /// reserves its required resources now and stores its record (due tick, participants, remaining work,
    /// interruption policy, reservation ids) for its completion at phase 3 of its due tick. An external action is
    /// a task the host carries out, holding its reservations; the result names the outcome whose effects apply.
    fn start_content_action(&mut self, act: &crate::ActionDef, ai: &AutonomousIntent, causes: &[String], intent_id: &str, reason: &str) -> Result<Vec<Shared<Event>>> {
        let draws = act.draws;
        self.with_streams_restored_on_failure(draws, |w| match act.execution_mode {
            crate::rules::ExecutionMode::Immediate => {
                let (ops, outcome) = w.content_action_ops_phase(act, ai, ActionPhase::Immediate)?;
                let events = w.transact(&ops, causes, Some(intent_id.to_string()), Some(ai.actor_id.clone()), reason)?;
                if let Some(st) = w.state.receipts.get_mut(intent_id) {
                    st.receipt.details = Value::map([("outcome", outcome.as_str().into())]);
                }
                Ok(events)
            }
            crate::rules::ExecutionMode::Scheduled => {
                let (ops, _) = w.content_action_ops_phase(act, ai, ActionPhase::Start)?;
                let held: Vec<Value> = ops
                    .iter()
                    .filter_map(|op| match op {
                        Op::Reserve { account, resource, quantity } => Some(Value::map([("account", account.as_str().into()), ("resource", resource.as_str().into()), ("quantity", (*quantity).into())])),
                        _ => None,
                    })
                    .collect();
                let id = w.state.alloc_id("scheduled");
                let duration = act.duration_ticks.unwrap_or(1);
                let pending = ops::Pending {
                    event_type: "action.scheduled".into(),
                    subjects: vec![id.clone(), ai.actor_id.clone()],
                    payload: Value::map([("id", id.as_str().into()), ("action_id", act.id.as_str().into()), ("due_tick", (w.state.tick + duration).into())]),
                    visibility: "public".into(),
                };
                let due = w.state.tick + duration;
                let start_tick = w.state.tick;
                w.transact_extra(ops, vec![pending], |state| {
                    state.collection_mut("scheduled_actions").insert(id.clone(), std::sync::Arc::new(Value::map([
                        ("id", id.as_str().into()),
                        ("type", "scheduled_action".into()),
                        ("action_id", act.id.as_str().into()),
                        ("participants", Value::List(vec![ai.actor_id.as_str().into()])),
                        ("parameters", ai.parameters.clone()),
                        ("intent_id", intent_id.into()),
                        ("start_tick", start_tick.into()),
                        ("due_tick", due.into()),
                        ("remaining_work", duration.into()),
                        ("interruption_policy", match act.interruption_policy {
                            crate::rules::InterruptionPolicy::Cancel => "cancel",
                            crate::rules::InterruptionPolicy::Complete => "complete",
                        }
                        .into()),
                        ("reservations", Value::List(held.clone())),
                        ("cause_event_ids", Value::List(causes.iter().map(|c| c.as_str().into()).collect())),
                        ("status", "running".into()),
                        ("outcome", Value::Null),
                    ])));
                }, causes, Some(intent_id.to_string()), Some(ai.actor_id.clone()), reason)
            }
            crate::rules::ExecutionMode::External => {
                let (ops, _) = w.content_action_ops_phase(act, ai, ActionPhase::Start)?;
                let held: Vec<Value> = ops
                    .iter()
                    .filter_map(|op| match op {
                        Op::Reserve { account, resource, quantity } => Some(Value::map([("account", account.as_str().into()), ("resource", resource.as_str().into()), ("quantity", (*quantity).into())])),
                        _ => None,
                    })
                    .collect();
                let params = Value::map([
                    ("kind", act.id.as_str().into()),
                    ("subject", ai.actor_id.as_str().into()),
                    ("request", Value::map([("parameters", ai.parameters.clone()), ("intent_id", intent_id.into())])),
                    ("action_id", act.id.as_str().into()),
                    ("participants", Value::List(vec![ai.actor_id.as_str().into()])),
                    ("reservations", Value::List(held)),
                ]);
                w.transact(&[Op::Domain { command: "core:create_external_task".into(), params }], causes, Some(intent_id.to_string()), Some(ai.actor_id.clone()), reason)
            }
        })
    }

    /// Self::transact with a change made to the state inside the transaction (within), after the operations
    /// applied, and with further events committed with it (extra).
    #[allow(clippy::too_many_arguments)]
    fn transact_extra(&mut self, ops: Vec<Op>, extra: Vec<ops::Pending>, within: impl FnOnce(&mut State), causes: &[String], corr: Option<String>, actor: Option<String>, reason: &str) -> Result<Vec<Shared<Event>>> {
        let backup = self.state.clone();
        let mut pend = Vec::new();
        for op in &ops {
            match ops::apply_in(&mut self.state, &self.content, op, reason) {
                Ok(p) => pend.extend(p),
                Err(e) => {
                    self.state = backup;
                    return Err(e);
                }
            }
        }
        within(&mut self.state);
        pend.extend(extra);
        if let Err(e) = self.check_content_invariants() {
            self.state = backup;
            return Err(e);
        }
        if let Err(m) = self.ledger_check(&pend) {
            self.state = backup;
            return Err(NexusError::new(ErrorCode::InvalidTransition, m));
        }
        self.state.revision += 1;
        self.commit(pend, causes, corr, actor)
    }

    /// The intent a scheduled action's record stands for: its actor, parameters and the intent that started it.
    fn scheduled_intent(record: &Value, phase: &str) -> AutonomousIntent {
        AutonomousIntent {
            intent_id: format!("{}:{phase}", record.get("intent_id").and_then(Value::as_str).unwrap_or("")),
            actor_id: record.get("participants").and_then(Value::as_list).and_then(|l| l.first()).and_then(Value::as_str).unwrap_or("").to_string(),
            action_id: record.get("action_id").and_then(Value::as_str).unwrap_or("").to_string(),
            parameters: record.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new().into())),
            priority: 0,
            due_tick: record.get("due_tick").and_then(Value::as_int).unwrap_or(0),
        }
    }

    /// The effects of an action evaluated for an intent without its validation: its failure, interruption or
    /// cancellation effects (spec 14.2), from the state as it stands.
    fn lifecycle_effects(&self, act: &crate::ActionDef, ai: &AutonomousIntent, effects: &[crate::rules::Effect]) -> Result<Vec<Op>> {
        let instance_id = self.instance_id();
        let mut fields = ai.parameters.as_map().cloned().unwrap_or_default();
        fields.insert("actor_id".into(), ai.actor_id.as_str().into());
        fields.entry("tick".into()).or_insert_with(|| self.state.tick.into());
        let ctx = Event {
            event_id: format!("intent:{}", ai.intent_id),
            source: instance_id,
            sequence: 0,
            tick: self.state.tick,
            event_type: act.id.clone(),
            actor_id: Some(ai.actor_id.clone()),
            subject_ids: vec![ai.actor_id.clone()],
            payload: Value::Map(fields.into()),
            cause_event_ids: vec![],
            correlation_id: Some(ai.intent_id.clone()),
            visibility: "public".into(),
            schema_version: 1,
        };
        let mut state = self.state.clone();
        effects.iter().map(|e| e.instantiate(&mut state, &ctx)).collect()
    }

    /// The operations that release what a scheduled action held.
    fn release_of(record: &Value) -> Vec<Op> {
        record
            .get("reservations")
            .and_then(Value::as_list)
            .map(|l| {
                l.iter()
                    .filter_map(|held| match (held.get("account"), held.get("resource")) {
                        (Some(Value::Str(a)), Some(Value::Str(r))) => Some(Op::Release { account: a.to_string(), resource: r.to_string(), quantity: held.get("quantity").and_then(Value::as_int).unwrap_or(0) }),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ends a scheduled action (spec 15.4): its end's effects, the release of what it held, its record updated
    /// and the event that says which end, in one transaction.
    fn end_scheduled_action(&mut self, act: &crate::ActionDef, record: &Value, end: &str, code: Option<ErrorCode>, effects: &[crate::rules::Effect], outcome: Option<&str>) -> Result<Vec<Shared<Event>>> {
        let id = record.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let ai = Self::scheduled_intent(record, end);
        let mut ops = self.lifecycle_effects(act, &ai, effects)?;
        ops.extend(Self::release_of(record));
        let causes: Vec<String> = record.get("cause_event_ids").and_then(Value::as_list).map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let pending = ops::Pending {
            event_type: format!("action.{end}").into(),
            subjects: vec![id.clone(), ai.actor_id.clone()],
            payload: Value::map([("id", id.as_str().into()), ("action_id", act.id.as_str().into()), ("outcome", outcome.map_or(Value::Null, |o| o.into())), ("code", code.map_or(Value::Null, |c| c.as_str().into()))]),
            visibility: "public".into(),
        };
        // Spec 8.2 step 2: scheduled work is cancelled or suspended by its definition; an interruption by policy
        // cancel ends the record as cancelled and says so with the interrupted event.
        let status = if end == "interrupted" { "cancelled".to_string() } else { end.to_string() };
        let outcome = outcome.map(str::to_string);
        let code_text = code.map(|c| c.as_str().to_string());
        let corr = record.get("intent_id").and_then(Value::as_str).map(str::to_string);
        self.transact_extra(ops, vec![pending], |state| {
            let mut fields = vec![("status", status.as_str().into()), ("remaining_work", 0.into()), ("end_tick", state.tick.into())];
            if let Some(o) = &outcome {
                fields.push(("outcome", o.as_str().into()));
            }
            if let Some(c) = &code_text {
                fields.push(("code", c.as_str().into()));
            }
            state.update("scheduled_actions", &id, fields);
        }, &causes, corr, Some(ai.actor_id.clone()), domain::REASON_INTENT)
    }

    /// Phase 3 (spec 15.4 "At completion, validate the action again. Apply completion effects or the defined
    /// interruption effects. Release unused reservations."; spec 8.2 step 2): each running scheduled action whose
    /// participant is no longer active is interrupted by its policy, and each one that is due completes, or fails
    /// with its failure effects when the validation does not hold any more.
    fn resolve_scheduled_actions(&mut self) -> Result<usize> {
        // The running ones, read off the status index in the order of their ids (crate::table).
        let running: Vec<Value> = self.state.recs_saying("scheduled_actions", "status", "running").into_iter().map(|(_, r)| r.clone()).collect();
        let mut count = 0;
        for record in running {
            let Some(act) = record.get("action_id").and_then(Value::as_str).and_then(|id| self.content.action(id)).cloned() else { continue };
            let ai = Self::scheduled_intent(&record, "complete");
            let interrupted = record
                .get("participants")
                .and_then(Value::as_list)
                .map(|l| l.iter().filter_map(|p| p.as_str()).any(|p| self.state.rec("individuals", p).and_then(|r| r.get("status")).and_then(Value::as_str) != Some("active")))
                .unwrap_or(false);
            let policy = record.get("interruption_policy").and_then(Value::as_str).unwrap_or("cancel").to_string();
            if interrupted && policy == "cancel" {
                self.end_scheduled_action(&act, &record, "interrupted", None, &act.interruption_effects, None)?;
                count += 1;
                continue;
            }
            let due = record.get("due_tick").and_then(Value::as_int).map_or(false, |d| d <= self.state.tick);
            if !due && !interrupted {
                continue;
            }
            match self.content_action_ops_phase(&act, &ai, ActionPhase::Complete) {
                Ok((mut ops, outcome)) => {
                    ops.extend(Self::release_of(&record));
                    let causes: Vec<String> = record.get("cause_event_ids").and_then(Value::as_list).map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    let id = record.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let pending = ops::Pending {
                        event_type: if interrupted { "action.interrupted".into() } else { "action.completed".into() },
                        subjects: vec![id.clone(), ai.actor_id.clone()],
                        payload: Value::map([("id", id.as_str().into()), ("action_id", act.id.as_str().into()), ("outcome", outcome.as_str().into()), ("policy", policy.as_str().into())]),
                        visibility: "public".into(),
                    };
                    let outcome_text = outcome.clone();
                    let corr = record.get("intent_id").and_then(Value::as_str).map(str::to_string);
                    self.transact_extra(ops, vec![pending], |state| {
                        state.update("scheduled_actions", &id, vec![("status", "completed".into()), ("remaining_work", 0.into()), ("outcome", outcome_text.as_str().into()), ("end_tick", state.tick.into())]);
                    }, &causes, corr, Some(ai.actor_id.clone()), domain::REASON_INTENT)?;
                    count += 1;
                }
                Err(e) if e.code == ErrorCode::Internal => return Err(e),
                Err(e) => {
                    self.end_scheduled_action(&act, &record, "failed", Some(e.code), &act.failure_effects, None)?;
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Spec 14.2 cancellation: a running scheduled action is cancelled by command, with its cancellation effects
    /// and the release of what it held, as one transaction.
    fn cancel_scheduled_action_ops(&self, id: &str) -> Result<Vec<Op>> {
        let record = self.state.rec("scheduled_actions", id).cloned().ok_or_else(|| state::unknown(id))?;
        if record.get("status").and_then(Value::as_str) != Some("running") {
            return Err(NexusError::new(ErrorCode::InvalidTransition, format!("scheduled action {id} is {}", record.get("status").and_then(Value::as_str).unwrap_or(""))));
        }
        let action_id = record.get("action_id").and_then(Value::as_str).unwrap_or("");
        let act = self.content.action(action_id).cloned().ok_or_else(|| state::unknown(action_id))?;
        let ai = Self::scheduled_intent(&record, "cancelled");
        let mut ops = self.lifecycle_effects(&act, &ai, &act.cancellation_effects)?;
        ops.push(Op::Domain { command: CANCEL_SCHEDULED_ACTION.into(), params: Value::map([("id", id.into())]) });
        Ok(ops)
    }

    fn cancel_scheduled_action(&mut self, id: &str) -> Result<Vec<Shared<Event>>> {
        let record = self.state.rec("scheduled_actions", id).cloned().ok_or_else(|| state::unknown(id))?;
        let causes: Vec<String> = record.get("cause_event_ids").and_then(Value::as_list).map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let actor = record.get("participants").and_then(Value::as_list).and_then(|l| l.first()).and_then(Value::as_str).map(str::to_string);
        let corr = record.get("intent_id").and_then(Value::as_str).map(str::to_string);
        let ops = self.cancel_scheduled_action_ops(id)?;
        self.transact(&ops, &causes, corr, actor, domain::REASON_COMMAND)
    }
    /// Addendum 01 E8 (ED-A019) and spec 14.3 step 3: the content actions an actor may take, as the observer may
    /// read them. Each candidate carries its eligibility as the observer can know it: true, false, or null when
    /// it depends on state the observer may not read. The precondition is read on the truth and on a projection
    /// that differs from it only in what the observer may not read; equal answers are the observer's, different
    /// ones are unknown. Two worlds that differ only in concealed state give one observer the same answer,
    /// counts and all. An observer enumerates its own actions: another observer's actor is refused.
    pub fn enumerate_operations(&self, actor: &str, observer: &Observer) -> Result<Vec<Value>> {
        if !observer.unrestricted && observer.id != actor {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{} may not enumerate the actions of {actor}", observer.id)));
        }
        if self.state.rec("individuals", actor).is_none() {
            return Err(state::unknown(actor));
        }
        let flip = |v: &Value| match v {
            Value::Bool(b) => Value::Bool(!*b),
            Value::Int(n) => Value::Int(n.saturating_add(1)),
            Value::Str(s) => format!("{s}?").into(),
            _ => Value::Bool(true),
        };
        let mut projection = self.state.clone();
        let mut changed = self.state.clone();
        let concealed_facts: Vec<String> = changed.recs("facts").filter(|(_, f)| !domain::fact_readable(f, observer)).map(|(id, _)| id.to_string()).collect();
        for id in concealed_facts {
            let value = flip(changed.rec("facts", &id).and_then(|f| f.get("value")).unwrap_or(&Value::Null));
            changed.update("facts", &id, vec![("value", value)]);
        }
        let concealed_beliefs: Vec<String> = changed.recs("beliefs").filter(|(_, b)| {
            let holder = b.get("holder").and_then(Value::as_str).unwrap_or("");
            holder != observer.id && !observer.may_read(&domain::belief_policy(holder))
        }).map(|(id, _)| id.to_string()).collect();
        for id in concealed_beliefs {
            changed.collection_mut("beliefs").remove(&id);
        }
        if !observer.unrestricted {
            let private: Vec<(nexus::Label, nexus::Label, Value)> = {
                let space = self.state.labels.read();
                projection.entities.iter().flat_map(|e| e.attrs.iter().filter(|(k, _)| space.name(*k).starts_with("private.")).filter_map(|(k, c)| Some((e.id, *k, c.to_value(&space)?))).collect::<Vec<_>>()).collect()
            };
            for (id, k, v) in private {
                changed.set_attr_cell(id, k, crate::table::plain(&flip(&v)));
            }
        }
        let caps: Vec<String> = self.state.rec("individuals", actor).and_then(|r| r.get("capabilities")).and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let tick = self.state.tick;
        let ctx = Event {
            event_id: format!("enumerate:{tick}:{actor}"),
            source: self.instance_id(),
            sequence: 0,
            tick,
            event_type: "decision".into(),
            actor_id: Some(actor.to_string()),
            subject_ids: vec![actor.to_string()],
            payload: Value::map([("actor_id", actor.into()), ("tick", tick.into())]),
            cause_event_ids: vec![],
            correlation_id: None,
            visibility: "public".into(),
            schema_version: 1,
        };
        let mut out = Vec::new();
        for act in &self.content.actions {
            let capable = act.required_capabilities.iter().all(|rc| caps.contains(rc));
            let authorised = !act.requires_authority || domain::authorised_in(&self.state, actor, &act.id, act.authority_scope.as_deref());
            let eligible = match (&act.precondition, capable && authorised) {
                (_, false) => Value::Bool(false),
                (None, true) => Value::Bool(true),
                (Some(pre), true) => match (pre.eval(&mut projection, Some(&ctx)), pre.eval(&mut changed, Some(&ctx))) {
                    (Ok(a), Ok(b)) if a == b => a,
                    _ => Value::Null,
                },
            };
            out.push(Value::map([
                ("action", act.id.as_str().into()),
                ("eligible", eligible),
                ("execution_mode", match act.execution_mode {
                    crate::rules::ExecutionMode::Immediate => "immediate",
                    crate::rules::ExecutionMode::Scheduled => "scheduled",
                    crate::rules::ExecutionMode::External => "external",
                }
                .into()),
            ]));
        }
        Ok(out)
    }

    /// Spec 14.2 external mode and 19.1 step 6: the result of a task that stands for a content action names the
    /// outcome (or the action's rule chooses it), and that outcome's effects and the action's costs apply as the
    /// task completes.
    fn external_action_outcome_ops(&self, task: &Value, result: &Value) -> Result<Vec<Op>> {
        let Some(action_id) = task.get("action_id").and_then(Value::as_str) else { return Ok(vec![]) };
        let Some(act) = self.content.action(action_id) else { return Ok(vec![]) };
        let parameters = task.get("request").and_then(|r| r.get("parameters")).cloned().unwrap_or(Value::Map(BTreeMap::new().into()));
        let ai = AutonomousIntent { intent_id: task.get("request").and_then(|r| r.get("intent_id")).and_then(Value::as_str).unwrap_or("").to_string(), actor_id: task.get("subject").and_then(Value::as_str).unwrap_or("").to_string(), action_id: act.id.clone(), parameters, priority: 0, due_tick: self.state.tick };
        let (ops, outcome) = Self::content_action_ops_phase_in(&mut self.state.clone(), &self.instance_id(), &act, &ai, ActionPhase::Complete)?;
        if let Some(named) = result.get("outcome").and_then(Value::as_str) {
            if named != outcome {
                return Err(bad(&format!("the result names outcome {named:?}, which the action's rule did not choose ({outcome})")));
            }
        }
        Ok(ops)
    }
    /// Evaluates declarative `Content::actions` for active individuals with active goals (spec 14.2-14.4).
    fn collect_declarative_intents(&mut self, tick: Tick) -> Vec<AutonomousIntent> {
        if self.content.actions.is_empty() {
            return Vec::new();
        }
        use crate::table::{goals, individuals};
        // Who decides: the individuals with an active goal who are active themselves, in the order of their ids.
        // The active goals are read off the goals' status index, and the individuals are found by label.
        let Some(active) = self.state.label("active") else { return Vec::new() };
        let mut actors: Vec<Label> = {
            let people = self.state.table(individuals::T);
            self.state
                .table(goals::T)
                .saying(goals::STATUS, active)
                .into_iter()
                .filter_map(|g| g.label(goals::INDIVIDUAL))
                .filter(|who| people.get(*who).is_some_and(|r| r.is(individuals::STATUS, active)))
                .collect()
        };
        {
            let space = self.state.labels.read();
            actors.sort_by_key(|l| space.rank(*l));
        }
        actors.dedup();
        // The decision context is two slots, the actor and the tick. When no action reads anything else of it, no
        // event is built to carry them.
        let (actor_slot, tick_slot) = (self.state.intern("actor_id"), self.state.intern("tick"));
        let slots_only = self.content.actions.iter().all(|a| a.reads_decision_slots_only);
        // A lease is held under the actor's id as text (NEXUS): the id is made text only while some lease exists,
        // an event is built, or an intent is written.
        let leased = self.decision_leases.iter().next().is_some();
        let mut intents = Vec::new();
        for who in actors {
            let actor: String = if leased || !slots_only { self.state.name(who).to_string() } else { String::new() };
            // ED-A020 (addendum 01): when another decision authority holds the actor's whole scope, the reference
            // module stands down for that actor; for a scoped lease it stands down only for the operations in that
            // scope (checked per candidate below).
            if leased && self.reference_stands_down_for_actor(&actor) {
                continue;
            }
            let caps: Option<std::sync::Arc<Value>> = match self.state.table(individuals::T).cell(who, individuals::CAPABILITIES) {
                Cell::Data(v) => Some(v.clone()),
                _ => None,
            };
            let has_cap = |wanted: &str| caps.as_deref().and_then(Value::as_list).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(wanted)));
            let ctx_ev = (!slots_only).then(|| Event {
                event_id: format!("decision:{tick}:{actor}"),
                source: self.instance_id(),
                sequence: 0,
                tick,
                event_type: "decision".into(),
                actor_id: Some(actor.clone()),
                subject_ids: vec![actor.clone()],
                payload: Value::map([("actor_id", actor.as_str().into()), ("tick", tick.into())]),
                cause_event_ids: vec![],
                correlation_id: None,
                visibility: "public".into(),
                schema_version: 1,
            });
            let slots = [(actor_slot, Cell::Label(who)), (tick_slot, Cell::Int(tick))];
            let ctx = Ctx { event: ctx_ev.as_ref(), slots: &slots };
            let mut best: Option<(i64, String, Value)> = None;
            for at in 0..self.content.actions.len().min(self.cfg.max_candidates_per_decision) {
                let act = &self.content.actions[at];
                if leased && self.reference_stands_down_for(&actor, &act.id) {
                    continue;
                }
                if !act.required_capabilities.iter().all(|rc| has_cap(rc)) {
                    continue;
                }
                // An action with target selection reads its precondition per binding, below.
                if act.targets.is_none() {
                    if let Some(pre) = &act.precondition {
                        if !pre.holds(&mut self.state, &ctx) {
                            continue;
                        }
                    }
                }
                let sc = act.score();
                if sc < self.cfg.min_decision_score {
                    continue;
                }
                let mut params = BTreeMap::new();
                let mut ok = true;
                for (k, e) in &act.parameters {
                    match e.run(&mut self.state, &ctx).map(|c| c.value_or_unknown(&self.state.labels.read())) {
                        Ok(v) => {
                            params.insert(k.into(), v);
                        }
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                // Spec 14.2 target selection, 14.4: one candidate per matching record, in canonical order, at
                // most a number of them; the precondition is read with the binding in place.
                // Spec 14.2 target selection, 14.4: one candidate per matching record, in canonical order, at
                // most a number of them, the rows read by their cells, not as their records; an action without
                // targets binds its parameters once, moved not copied.
                let mut bindings = if let Some(targets) = &act.targets {
                    self.target_bindings(targets, &params)
                } else {
                    vec![Value::Map(params.into())]
                };
                if act.targets.is_some() && act.precondition.is_some() {
                    bindings.retain(|b| {
                        let mut read = b.as_map().cloned().unwrap_or_default();
                        read.insert("actor_id".into(), actor.as_str().into());
                        let ctx = Event { payload: Value::Map(read.into()), ..ctx_ev.clone().expect("an action with targets has the event") };
                        matches!(act.precondition.as_ref().unwrap().eval(&mut self.state, Some(&ctx)), Ok(Value::Bool(true)))
                    });
                }
                for binding in bindings {
                    let take = match &best {
                        None => true,
                        Some((bsc, bid, bp)) => sc > *bsc || (sc == *bsc && (act.id < *bid || (act.id == *bid && binding < *bp))),
                    };
                    if take {
                        best = Some((sc, act.id.clone(), binding));
                    }
                }
            }
            // Spec 14.3 step 8: the intent names the chosen action, with its bindings. The resolver checks the
            // action's eligibility and precondition again against the state at resolution (spec 15.3) and commits
            // its command with its own effects (spec 14.2, 15.2 steps 5-8), as it does for any intent that names it.
            if let Some((sc, act_id, params)) = best {
                let actor = if actor.is_empty() { self.state.name(who).to_string() } else { actor };
                intents.push(AutonomousIntent {
                    // A target binding is part of the identity of an intent (spec 14.4); an action without targets keeps its id.
                    intent_id: if self.content.action(&act_id).is_some_and(|a| a.targets.is_some()) { format!("auto:{tick}:{actor}:{act_id}:{}", nexus::json::hash(&params).chars().take(8).collect::<String>()) } else { format!("auto:{tick}:{actor}:{act_id}") },
                    actor_id: actor,
                    action_id: act_id,
                    parameters: params,
                    priority: sc,
                    due_tick: tick,
                });
            }
        }
        intents
    }

    /// The bindings of a target selection (spec 14.2, 14.4): the records of the target collection whose where
    /// fields say the sought values, in canonical order, at most its limit, each with the target parameter bound
    /// to the record's id. The rows are matched by their cells -- a where field on an indexed name column
    /// answers straight from its index -- and no record is materialized to its text form.
    fn target_bindings(&self, targets: &crate::rules::TargetSpec, params: &BTreeMap<nexus::Text, Value>) -> Vec<Value> {
        use crate::table::{plain, Kind, Row};
        let Some(table) = self.state.table_of(&targets.collection) else { return Vec::new() };
        let labels = &self.state.labels;
        // Each where field as (column, the cell wanted there). A field the table has no column of, or a name
        // the label space has no number for, matches nothing.
        let mut wants: Vec<(usize, Cell)> = Vec::new();
        for (field, want) in &targets.r#where {
            let Some(col) = table.schema().col(field) else { return Vec::new() };
            let want = match (table.schema().cols[col].kind, want) {
                (Kind::Name, Value::Str(name)) => match labels.find(name) {
                    Some(l) => Cell::Label(l),
                    None => return Vec::new(),
                },
                (_, other) => plain(other),
            };
            wants.push((col, want));
        }
        // A where field that names a value on a name column answers from the column's index; the rest match by
        // their cells. Canonical order either way.
        let rows: Vec<&Row> = match wants.first() {
            Some((col, Cell::Label(said))) => table.saying(*col, *said),
            _ => table.rows().collect(),
        };
        rows.into_iter()
            .filter(|row| wants.iter().all(|(col, want)| row.cell(*col) == want))
            .take(targets.limit)
            .map(|row| {
                let mut p = params.clone();
                p.insert(targets.parameter.as_str().into(), row.text().into());
                Value::Map(p.into())
            })
            .collect()
    }
    fn react(&mut self, mut queue: VecDeque<(u64, u32)>) -> Result<usize> {
        // A rule is counted by its place in the content and an event by its number: no text is built or parsed on
        // this path. An event's id is text only where one is kept: the journal, a receipt, a deferred reaction.
        let mut counts: BTreeMap<usize, i64> = BTreeMap::new();
        let mut seen: BTreeSet<(usize, u64)> = BTreeSet::new();
        let mut deferred: Vec<u64> = Vec::new();
        while let Some((seq, depth)) = queue.pop_front() {
            if self.tick_events >= self.cfg.max_events_per_tick {
                deferred.push(seq);
                deferred.extend(queue.drain(..).map(|(id, _)| id));
                break;
            }
            let ev = self.event_at(seq).ok_or_else(|| internal("missing event"))?;
            // Only the rules this event type triggers, in content order: the index built from the content, or the
            // reference evaluator's scan of every rule (`WorldConfig::reference_rule_evaluator`; E15).
            let triggered: std::sync::Arc<[usize]> = if self.cfg.reference_rule_evaluator {
                self.content.rules.iter().enumerate().filter(|(_, r)| triggers_on(r, &ev.event_type)).map(|(ri, _)| ri).collect()
            } else {
                self.rules_watching(&ev.event_type).cloned().unwrap_or_default()
            };
            let for_modules = !self.modules.ordered.is_empty() && !ev.event_type.starts_with("module.");
            if triggered.is_empty() && !for_modules {
                continue;
            }
            let ev = ev.clone();
            for &ri in triggered.iter() {
                // The definition is shared (crate::rules): holding it here costs nothing while the state is written.
                let rule = self.content.rules[ri].clone();
                if seen.contains(&(ri, seq)) {
                    continue;
                }
                if rule.max_per_tick.map_or(false, |m| counts.get(&ri).copied().unwrap_or(0) >= m) {
                    self.trace_rule(&rule.id, &ev, "skipped_limit", "max_applications_per_tick reached", &[]);
                    continue;
                }
                if self.rule_on_cooldown(&rule.id, rule.cooldown) {
                    self.trace_rule(&rule.id, &ev, "skipped_cooldown", "rule is on cooldown", &[]);
                    continue;
                }
                seen.insert((ri, seq));
                *counts.entry(ri).or_insert(0) += 1;
                let events = self.fire_rule(&rule, &ev, &[ev.event_id.clone()])?;
                for e in events {
                    if depth + 1 > self.cfg.max_reaction_depth {
                        deferred.push(e.sequence);
                    } else {
                        queue.push_back((e.sequence, depth + 1));
                    }
                }
            }
            if for_modules {
                let evc = ev.clone();
                let new = self.run_modules(&[ev.event_id.clone()], ev.correlation_id.clone(), &mut |m, ctx| m.handle_event(ctx, &evc))?;
                for e in new {
                    if depth + 1 > self.cfg.max_reaction_depth {
                        deferred.push(e.sequence);
                    } else {
                        queue.push_back((e.sequence, depth + 1));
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
            self.state.deferred.extend(deferred.iter().map(|seq| format!("event:{seq}")));
        }
        Ok(n)
    }

    /// Records a rule's failure as `rule.failed`. The triggering event is the cause when it is a committed event;
    /// a scheduled or host trigger is a synthetic event (sequence 0), not in the journal, so it cannot be a cause
    /// (spec 20) and is named in the payload alone.
    fn rule_failed(&mut self, rule: &str, ev: &Event, e: &NexusError) -> Result<()> {
        let payload = Value::map([
            ("rule", rule.into()),
            ("code", e.code.as_str().into()),
            ("message", e.message.as_str().into()),
            ("event", ev.event_id.as_str().into()),
        ]);
        let causes: Vec<String> = if ev.sequence >= 1 { vec![ev.event_id.clone()] } else { Vec::new() };
        self.commit(
            vec![ops::Pending { event_type: "rule.failed".into(), subjects: vec![], payload, visibility: "public".into() }],
            &causes,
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
    /// `accounts` (`owner`), `balance` (`account`, `resource`), `relationships` (`from`, `to`, `relation`),
    /// `pending_tasks` (optional `task_kind`).
    /// Results are copies. Attributes prefixed `private.` are hidden from non-privileged observers.
    pub fn query(&self, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        self.query_in(query, observer, self.journal_view())
    }

    /// [`Self::query`], with a journal read (`changes_since`) answered from `journal`.
    fn query_in(&self, query: &Value, observer: &Observer, journal: JournalView<'_>) -> Result<ProjectionPage> {
        if let Some(shared) = nexus::SharedQuery::try_from_value(query)? {
            return self.query_shared(shared, observer);
        }
        if query.get("kind").and_then(Value::as_str) == Some("operations") {
            return Ok(ProjectionPage { frontier: self.frontier(), items: self.enumerate_operations(&req_str(query, "actor")?, observer)? });
        }
        if let Some(topology) = nexus::TopologyQuery::try_from_value(query)? {
            if !self.cfg.profile.supports_society() {
                return Err(NexusError::new(ErrorCode::Unsupported, format!("profile {} does not serve {}", self.cfg.profile.as_str(), topology.capability())));
            }
            return crate::topology::query(&self.state, self.frontier(), topology, observer);
        }
        let kind = req_str(query, "kind")?;
        let opt = |k: &str| query.get(k).and_then(Value::as_str);
        let privileged = observer.unrestricted;
        let mut items = Vec::new();
        match kind.as_str() {
            "entity" => {
                let id = req_str(query, "id")?;
                let e = self.state.entity(&id).ok_or_else(|| state::unknown(&id))?;
                items.push(self.state.entity_projection(e, &self.state.labels.read(), privileged));
            }
            "account" => {
                let id = req_str(query, "id")?;
                let a = self.state.account(&id).ok_or_else(|| state::unknown(&id))?;
                items.push(account_projection(a, &self.state.labels.read()));
            }
            "entities" => {
                let archived = query.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
                let space = self.state.labels.read();
                for e in self.state.entities.iter() {
                    if (e.active || archived) && opt("type").map_or(true, |t| t == space.name(e.etype)) {
                        items.push(self.state.entity_projection(e, &space, privileged));
                    }
                }
            }
            "accounts" => {
                let space = self.state.labels.read();
                for a in self.state.accounts.iter().filter(|a| opt("owner").map_or(true, |o| o == space.name(a.owner))) {
                    items.push(account_projection(a, &space));
                }
            }
            "balance" => {
                let id = req_str(query, "account")?;
                let res = self.state.label(&req_str(query, "resource")?);
                let a = self.state.account(&id).ok_or_else(|| state::unknown(&id))?;
                items.push(Value::map([("balance", res.map_or(0, |r| a.balance(r)).into()), ("available", res.map_or(0, |r| a.available(r)).into())]));
            }
            // Addendum 01 E12.1 `read_windows` and `read_pending_operations`, and a collection instance (E3.2), as
            // the observer may read them.
            "windows" => {
                for w in self.read_windows(observer) {
                    if opt("procedure").map_or(true, |p| p == s_of(&w, "procedure")) && opt("status").map_or(true, |st| st == s_of(&w, "status")) {
                        items.push(w);
                    }
                }
            }
            "pending_operations" => {
                for o in self.read_pending_operations(observer) {
                    if opt("window").map_or(true, |w| w == s_of(&o, "window")) && opt("status").map_or(true, |st| st == s_of(&o, "status")) {
                        items.push(o);
                    }
                }
            }
            "collection" => items.push(self.read_collection(&req_str(query, "id")?, observer)?),
            "relationships" => {
                let space = self.state.labels.read();
                for r in self.state.relationships.iter() {
                    if opt("from").map_or(true, |f| f == space.name(r.from)) && opt("to").map_or(true, |t| t == space.name(r.to)) && opt("relation").map_or(true, |k| k == space.name(r.kind)) {
                        items.push(relationship_projection(r, &space));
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
                    // A fact is read by who holds its policy (Addendum 01 E8).
                    if coll == "facts" && !domain::fact_readable(r, observer) {
                        continue;
                    }
                    if coll == "beliefs" && !privileged {
                        let holder = r.get("holder").and_then(Value::as_str).unwrap_or("");
                        if holder != observer.id && !observer.may_read(&format!("belief:{holder}")) {
                            continue;
                        }
                    }
                    if matches!(coll.as_str(), "places" | "place_links" | "offers") && !domain::fact_readable(r, observer) {
                        continue;
                    }
                    if coll == "offer_slots" {
                        let offer = r.get("offer").and_then(Value::as_str).and_then(|id| self.state.rec("offers", id));
                        if offer.map_or(true, |o| !domain::fact_readable(o, observer)) {
                            continue;
                        }
                    }
                    // A collection instance and a pending operation are read as the observer may see them (E3.2, E8):
                    // a concealed order or declaration never leaves through the generic record read.
                    if coll == crate::general::COLLECTIONS {
                        if let Some(v) = crate::general::collection_view(&self.state, &self.content, id, observer) {
                            items.push(v);
                        }
                        continue;
                    }
                    if coll == crate::general::PENDING {
                        items.push(crate::general::pending_view(r, observer));
                        continue;
                    }
                    items.push(r.clone());
                }
            }
            "entity_status" => {
                let id = req_str(query, "id")?;
                let found = self.state.entity(&id).ok_or_else(|| state::unknown(&id))?;
                let ind = self.state.rec("individuals", &id).cloned().unwrap_or(Value::Null);
                let space = self.state.labels.read();
                let e = self.state.entity_projection(found, &space, privileged);
                let accts: Vec<Value> = self.state.accounts.iter().filter(|a| a.owner == found.id).map(|a| account_projection(a, &space)).collect();
                drop(space);
                items.push(Value::map([("entity", e), ("individual", ind), ("accounts", Value::List(accts))]));
            }
            "institution_structure" => {
                let id = req_str(query, "id")?;
                let inst = self.state.rec("institutions", &id).ok_or_else(|| state::unknown(&id))?.clone();
                let members: Vec<Value> = self
                    .state
                    .recs("memberships")
                    .filter(|(_, m)| m.get("institution").and_then(Value::as_str) == Some(id.as_str()) && m.get("active").and_then(Value::as_bool).unwrap_or(false))
                    .map(|(_, m)| m.clone())
                    .collect();
                let offices: Vec<Value> = self
                    .state
                    .recs("offices")
                    .filter(|(_, o)| o.get("institution").and_then(Value::as_str) == Some(id.as_str()))
                    .map(|(_, o)| o.clone())
                    .collect();
                items.push(Value::map([("institution", inst), ("members", Value::List(members)), ("offices", Value::List(offices))]));
            }
            "local_resources" => {
                let place = req_str(query, "place")?;
                let visible_place = self.state.rec("places", &place).filter(|p| domain::fact_readable(p, observer));
                if let Some(pl) = visible_place {
                    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
                    for (id, ind) in self.state.recs("individuals") {
                        if ind.get("place_id").and_then(Value::as_str) == Some(place.as_str()) {
                            let owner = self.state.label(id);
                            for a in self.state.accounts.iter().filter(|a| Some(a.owner) == owner && (privileged || observer.id == id)) {
                                for l in &a.lines {
                                    if let Some(qty) = l.balance {
                                        *totals.entry(self.state.name(l.resource).to_string()).or_insert(0) += qty;
                                    }
                                }
                            }
                        }
                    }
                    items.push(Value::map([
                        ("place", pl.clone()),
                        ("totals", Value::Map(totals.into_iter().map(|(k, v)| (k.into(), Value::Int(v))).collect())),
                    ]));
                }
            }
            "commitments" => {
                for (_, c) in self.state.recs("commitments") {
                    if opt("status").map_or(true, |st| c.get("status").and_then(Value::as_str) == Some(st))
                        && opt("debtor").map_or(true, |d| c.get("debtor").and_then(Value::as_str) == Some(d))
                        && opt("creditor").map_or(true, |cr| c.get("creditor").and_then(Value::as_str) == Some(cr))
                    {
                        items.push(c.clone());
                    }
                }
            }
            "active_goals" => {
                for (_, g) in self.state.recs("goals") {
                    if g.get("status").and_then(Value::as_str) != Some("active") {
                        continue;
                    }
                    let ind = g.get("individual").and_then(Value::as_str).unwrap_or("");
                    if !privileged && ind != observer.id && !observer.may_read(&format!("goal:{ind}")) {
                        continue;
                    }
                    if opt("individual").map_or(true, |i| i == ind) {
                        items.push(g.clone());
                    }
                }
            }
            "scheduled_work" => {
                if !privileged && !observer.may_read("schedule") {
                    return Err(NexusError::new(ErrorCode::NotAuthorised, "observer may not read scheduled_work"));
                }
                for ((t, seq), intent) in self.state.scheduled.iter() {
                    items.push(Value::map([("due_tick", (*t).into()), ("seq", (*seq as i64).into()), ("intent", intent.to_value())]));
                }
                for ((t, ph, pr, seq), intent) in self.state.phase_work.iter() {
                    items.push(Value::map([
                        ("due_tick", (*t).into()),
                        ("phase", (*ph as i64).into()),
                        ("priority", (*pr).into()),
                        ("seq", (*seq as i64).into()),
                        ("intent", intent.to_value()),
                    ]));
                }
            }
            // The task kind to list is `task_kind`: `kind` names the query itself, so reading the filter
            // from it (as this once did) listed only tasks of kind "pending_tasks", which is to say none.
            "pending_tasks" => {
                items.extend(self.read_pending_tasks(opt("task_kind")));
            }
            "changes_since" => {
                let after = query.get("cursor").and_then(Value::as_int).unwrap_or(0).max(0) as u64;
                let lim = query.get("limit").and_then(Value::as_int).unwrap_or(1000).max(0) as usize;
                let page = self.read_events_in(journal, nexus::journal::WORLD, after, None, &EventFilter::any(), observer, lim)?;
                for ev in page.events {
                    items.push(ev.to_value());
                }
                return Ok(ProjectionPage { frontier: self.frontier(), items });
            }
            other => return Err(NexusError::new(ErrorCode::Unsupported, format!("unsupported query kind {other:?}"))),
        }
        // Revision-bound pagination cursor: "r<rev>:<offset>" (spec 21.3).
        let offset = if let Some(cur) = opt("cursor") {
            let (rev, off) = cur.split_once(':').ok_or_else(|| bad("cursor must have format r<rev>:<offset>"))?;
            if rev != self.revision() {
                return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor revision {rev} does not match {}", self.revision())));
            }
            off.parse::<usize>().map_err(|_| bad("cursor offset must be a non-negative integer"))?
        } else {
            0
        };
        let sliced: Vec<Value> = items.into_iter().skip(offset).collect();
        let mut out = sliced;
        if let Some(Value::Int(l)) = query.get("limit") {
            out.truncate((*l).max(0) as usize);
        }
        Ok(ProjectionPage { frontier: self.frontier(), items: out })
    }

    /// Paginated query returning `(page, next_cursor)` bound to the current committed revision (spec 21.3).
    pub fn query_paged(&self, query: &Value, observer: &Observer) -> Result<(ProjectionPage, Option<String>)> {
        let limit = query.get("limit").and_then(Value::as_int).map(|l| l.max(0) as usize);
        let offset = match query.get("cursor").and_then(Value::as_str) {
            Some(cur) => {
                let (rev, off) = cur.split_once(':').ok_or_else(|| bad("cursor must have format r<rev>:<offset>"))?;
                if rev != self.revision() {
                    return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor revision {rev} does not match {}", self.revision())));
                }
                off.parse::<usize>().map_err(|_| bad("cursor offset must be a non-negative integer"))?
            }
            None => 0,
        };
        let mut probe = query.clone();
        if let Value::Map(m) = &mut probe {
            if let Some(l) = limit {
                m.insert("limit".into(), ((l + 1) as i64).into());
            }
        }
        let mut page = self.query(&probe, observer)?;
        let next_cursor = match limit {
            Some(l) if page.items.len() > l => {
                page.items.truncate(l);
                Some(format!("{}:{}", self.revision(), offset + l))
            }
            _ => None,
        };
        Ok((page, next_cursor))
    }

    /// The world journal after `after` through `through` (none: the head) that pass `filter` and that `observer`
    /// may read, examining at most `limit` events (NEXUS 8). The cursor advances past what is not returned.
    pub fn read_events(&self, scope: &str, after: u64, through: Option<u64>, filter: &EventFilter, observer: &Observer, limit: usize) -> Result<EventPage> {
        self.read_events_in(self.journal_view(), scope, after, through, filter, observer, limit)
    }

    /// The retained suffix of the journal, with absolute sequence numbers.
    fn journal_view(&self) -> JournalView<'_> {
        JournalView { events: &self.journal, base: self.journal_base }
    }

    /// [`Self::read_events`] over `journal`, which holds this world's committed events from `journal.base + 1`. A
    /// lost prefix at a valid frontier is a history gap (NEXUS §10). A cursor beyond that
    /// frontier is stale. A `through` at or before `after` requests no history.
    fn read_events_in(&self, journal: JournalView<'_>, scope: &str, after: u64, through: Option<u64>, filter: &EventFilter, observer: &Observer, limit: usize) -> Result<EventPage> {
        if scope != nexus::journal::WORLD {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("the world keeps the {} journal, not {scope}", nexus::journal::WORLD)));
        }
        let head = self.state.next_event_seq - 1;
        let through = through.unwrap_or(head);
        if after > head || through > head {
            return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor beyond the journal head {head}")));
        }
        if through <= after {
            return Ok(EventPage { events: Vec::new(), next_cursor: after, frontier: self.frontier() });
        }
        let base = journal.base as u64;
        if after < base {
            return Err(NexusError::new(ErrorCode::HistoryGap, format!("the world journal is kept from cursor {base}; {after} is before it"))
                .with_details(Value::map([("retained_from", (base as i64).into()), ("head", (head as i64).into())])));
        }
        let end = through.min(after.saturating_add(limit as u64));
        let slice = journal.range(after, end).ok_or_else(|| {
            NexusError::new(ErrorCode::StaleCursor, format!("events {}..={end} are not held here: this reconstruction holds the journal after event {}", after + 1, journal.base))
        })?;
        let events = slice.iter().filter(|e| event_readable(e, observer) && filter.matches(e)).cloned().collect();
        Ok(EventPage { events, next_cursor: end, frontier: self.frontier() })
    }

    /// Reads pending or accepted external tasks, optionally filtered by `kind` (spec 21).
    pub fn read_pending_tasks(&self, kind_filter: Option<&str>) -> Vec<Value> {
        self.state
            .recs("external_tasks")
            .filter(|(_, t)| {
                matches!(t.get("status").and_then(Value::as_str), Some("pending" | "accepted"))
                    && kind_filter.map_or(true, |k| t.get("kind").and_then(Value::as_str) == Some(k))
            })
            .map(|(_, t)| t.clone())
            .collect()
    }

    /// Verifies all world invariants (spec 29.1): references, lifecycle states, memberships & appointments,
    /// resource/reservation bounds, authority validity, relationship bounds, monotonic journal, causal acyclicity,
    /// and schedule consistency.
    pub fn check_invariants(&self) -> Result<()> {
        self.state.validate_references_with_defs(&self.content.resource_defs)?;
        // The dimension table and the records are one and the same (EDICT-WP1): every reader of the table must
        // find what the records hold, so the invariants name the first difference rather than trust the table.
        self.state
            .dims_match_records()
            .map_err(|e| bad(&format!("the relationship-dimension table differs from the records: {e}")))?;
        // Addendum 01: collections, windows and pending operations are well formed, and the content invariants hold.
        crate::general::check_storage(&self.state, &self.content)?;
        self.check_content_invariants()?;
        // Lifecycle states
        for (id, ind) in self.state.recs("individuals") {
            let st = ind.get("status").and_then(Value::as_str).unwrap_or("");
            if !matches!(st, "active" | "unavailable" | "inactive" | "archived") {
                return Err(bad(&format!("individual {id} has invalid lifecycle status {st:?}")));
            }
            if st == "archived" && self.state.entity(id).map_or(false, |e| e.active) {
                return Err(bad(&format!("archived individual {id} still has active entity")));
            }
        }
        // Memberships & appointments consistency
        for (oid, o) in self.state.recs("offices") {
            if let Some(holder) = o.get("holder").and_then(Value::as_str) {
                let inst = o.get("institution").and_then(Value::as_str).unwrap_or("");
                let mid = format!("membership:{inst}:{holder}");
                let is_member = self.state.rec("memberships", &mid).and_then(|m| m.get("active")).and_then(Value::as_bool).unwrap_or(false);
                if !is_member {
                    return Err(bad(&format!("office {oid} holder {holder} is not an active member of {inst}")));
                }
            }
        }
        // Relationship dimension bounds, walked from the table against the definitions (EDICT-WP1)
        for (k, val) in self.state.dims.rows.iter() {
            let Some(d) = self.state.dims.defs.get(k.0.raw()) else { continue };
            if !(d.min..=d.max).contains(val) {
                let (dim, from, to) = (self.state.name(k.0), self.state.name(k.1), self.state.name(k.2));
                return Err(bad(&format!(
                    "relationship dimension {dim} from {from} toward {to} value {val} outside [{}, {}]",
                    d.min, d.max
                )));
            }
        }
        // Ledger conservation for resources declaring `conserved` or `conserved_total` (EDICT 12.2; BA-CAR-001 ED-03.T1).
        // An expired quantity (EDICT 12.1) leaves the accounts through its own sink, `resource.expired`: it is
        // accounted beside consumption, and a declared total is what the accounts hold plus what has expired. The
        // ledger is the whole journal's: in a reconstruction that holds the journal after its checkpoint, what the
        // events before it recorded and the events after it (`Self::ledger_base`; ED-04.T1).
        let base = self.ledger_base.clone().map_err(|m| bad(&m))?;
        let ledger = ledger_sums(&self.content, &self.journal, base).map_err(|m| bad(&m))?;
        for (res, def) in &self.content.resource_defs {
            if !def.conserved && def.conserved_total.is_none() {
                continue;
            }
            let mut actual: i64 = 0;
            if let Some(r) = self.state.label(res) {
                for acct in self.state.accounts.unordered() {
                    actual = actual.checked_add(acct.balance(r)).ok_or_else(|| bad(&format!("conservation total overflow for {res}")))?;
                }
            }
            let LedgerSums { net, consumed, expired } = ledger.get(res).copied().unwrap_or_default();
            // A declared total is conserved as well: the transaction manager holds it to both (`World::ledger_check`).
            if actual != net {
                return Err(bad(&format!(
                    "conservation violated for {res}: account total {actual} differs from produced-minus-consumed-minus-expired {net}"
                )));
            }
            if let Some(expected) = def.conserved_total {
                // Issued up to the declared total, never beyond it, and never destroyed: once issued in full, what the
                // accounts hold plus what has expired is the declared total.
                if consumed > 0 {
                    return Err(bad(&format!("conservation violated for {res}: {consumed} consumed of a resource whose conserved total is declared ({expected})")));
                }
                if actual.checked_add(expired).map_or(true, |t| t > expected) {
                    return Err(bad(&format!(
                        "conservation violated for {res}: account total {actual} (with {expired} expired) exceeds the declared conserved total {expected}"
                    )));
                }
            }
        }
        // Monotonic event sequence & causal acyclicity, over the journal this world holds (from `journal_base`).
        if (self.journal_base + self.journal.len()) as u64 != self.state.next_event_seq - 1 {
            return Err(bad("journal length does not match next_event_seq"));
        }
        for (i, e) in self.journal.iter().enumerate() {
            if e.sequence != (self.journal_base + i) as u64 + 1 {
                return Err(bad(&format!("non-monotonic event sequence at index {i}")));
            }
            for c in &e.cause_event_ids {
                let n = c.strip_prefix("event:").and_then(|x| x.parse::<u64>().ok());
                if !n.map_or(false, |n| n >= 1 && n < e.sequence) {
                    return Err(bad(&format!("event {} has invalid or forward cause {c}", e.event_id)));
                }
            }
        }
        // Schedule consistency: a running scheduled action whose due tick has passed was not resolved (spec 15.4).
        for (id, r) in self.state.recs("scheduled_actions") {
            if r.get("status").and_then(Value::as_str) == Some("running") && r.get("due_tick").and_then(Value::as_int).map_or(false, |d| d <= self.state.tick) {
                return Err(bad(&format!("scheduled action {id} was due at tick {} and still runs", r.get("due_tick").and_then(Value::as_int).unwrap_or(0))));
            }
        }
        for ((t, _), _) in self.state.scheduled.iter() {
            if *t <= self.state.tick {
                return Err(bad(&format!("scheduled command at tick {t} was not drained at tick {}", self.state.tick)));
            }
        }
        for ((t, _, _, _), _) in self.state.phase_work.iter() {
            if *t <= self.state.tick {
                return Err(bad(&format!("phase_work at tick {t} was not drained at tick {}", self.state.tick)));
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- persistence

    /// Keep the last N ticks of audit events in subsequent saves. None
    /// preserves the full available journal. Zero retains just required causes.
    /// Live readers continue to use their original cursors until reload.
    pub fn set_history_retention(&mut self, ticks: Option<u64>) -> Result<()> {
        if ticks.is_some_and(|n| n > i64::MAX as u64) {
            return Err(bad("history retention exceeds the tick range"));
        }
        self.retention_ticks = ticks;
        Ok(())
    }

    pub fn history_retention(&self) -> Option<u64> {
        self.retention_ticks
    }

    /// Hold one exact observer-query frontier until its consumer releases it.
    /// Repeated continuations cost no new snapshot. No replay, hash or journal copy.
    pub fn pin_frontier(&mut self, frontier: Option<&Frontier>) -> Result<()> {
        let Some(f) = frontier else {
            self.pinned = None;
            return Ok(());
        };
        if self.pinned.as_ref().is_some_and(|p| p.frontier() == *f) {
            return Ok(());
        }
        if *f != self.frontier() {
            return Err(NexusError::new(ErrorCode::StaleCursor, "can only pin the current or already held frontier"));
        }
        self.pinned = Some(Box::new(self.copy_world(true)));
        Ok(())
    }

    pub fn export_checkpoint(&self) -> Value {
        self.export_checkpoint_after(self.state.next_event_seq - 1)
    }

    /// Keep all events after the earliest acknowledged consumer cursor,
    /// even when the configured retention window would discard them.
    pub fn export_checkpoint_after(&self, unread_from: u64) -> Value {
        let mut body = BTreeMap::new();
        let compact = self.retention_ticks.is_some() || self.journal_base != 0;
        let ack = self.state.receipts.acknowledged();
        let compact = compact || ack;
        body.insert("format_version".into(), Value::Int(if ack { state::ACK_FORMAT_VERSION } else if compact { state::RETAINED_FORMAT_VERSION } else { state::FORMAT_VERSION }));
        body.insert("engine_version".into(), state::ENGINE_VERSION.into());
        body.insert("world_id".into(), self.cfg.world_id.as_str().into());
        body.insert("tick".into(), self.state.tick.into());
        body.insert("revision".into(), (self.state.revision as i64).into());
        body.insert("journal_cursor".into(), ((self.state.next_event_seq - 1) as i64).into());
        body.insert("content_hash".into(), self.content.manifest_hash().into());
        body.insert("state".into(), if compact { self.state.retained_value() } else { self.state.to_value() });
        body.insert("state_hash".into(), self.state.hash().into());
        let mut skip = 0;
        if let Some(n) = self.retention_ticks {
            body.insert("retention_ticks".into(), (n as i64).into());
            let cutoff = self.state.tick.saturating_sub(n as i64);
            skip = self.journal.partition_point(|e| e.tick <= cutoff);
        }
        if let Some(view) = &self.pinned {
            body.insert("pinned_state".into(), view.state.to_value());
            // Keep the suffix from the consumer's cursor, even for a zero window.
            skip = skip.min((view.frontier().cursor as usize).saturating_sub(self.journal_base));
        }
        skip = skip.min((unread_from as usize).saturating_sub(self.journal_base));
        let base = self.journal_base + skip;
        if base > 0 {
            body.insert("journal_base".into(), (base as i64).into());
            let sums = self.ledger_base.clone().and_then(|s| ledger_sums(&self.content, &self.journal[..skip], s))
                .expect("committed ledger balances");
            let ledger: BTreeMap<_, _> = sums.into_iter().map(|(key, v)| (nexus::Text::from(key), Value::map([
                ("net", v.net.into()), ("consumed", v.consumed.into()), ("expired", v.expired.into()),
            ]))).collect();
            body.insert("ledger_base".into(), Value::Map(ledger.into()));
            let causes = self.required_causes(&self.state, self.journal.len());
            body.insert("prior_events".into(), Value::List(causes.values().filter(|e| e.sequence <= base as u64).map(|e| e.to_value()).collect()));
        }
        body.insert("journal".into(), Value::List(self.journal[skip..].iter().map(|e| e.to_value()).collect()));
        // Each entry is the accepted command with the tick it was accepted at (`accepted_tick`).
        let tick = self.state.tick;
        let log_entries: Vec<Value> = self
            .log
            .iter()
            .zip(&self.log_accepted)
            .filter(|(i, _)| self.cfg.checkpoint_full_log || in_suffix(i, tick))
            .map(|(i, accepted)| {
                let mut v = i.to_value();
                if let Value::Map(m) = &mut v {
                    m.insert("accepted_tick".into(), (*accepted).into());
                }
                v
            })
            .collect();
        body.insert("command_log".into(), Value::List(log_entries));
        // The decision authority epochs (E12.3): who decides for which scope, at which epoch, and whether it is active.
        // The command fence and the reference module's standing down read them, and the log suffix no longer holds
        // a lease granted before the checkpoint's tick.
        body.insert("decision_leases".into(), Value::List(self.decision_leases.iter().map(lease_value).collect()));
        let checksum = json::hash(&Value::Map(body.clone().into()));
        body.insert("checksum".into(), checksum.into());
        Value::Map(body.into())
    }

    /// Records a checkpoint at the current frontier for later historical queries (`query_at`) and returns it. The
    /// world keeps the state it was written from and the length of its journal and log then, not the export: the
    /// journal and the log are its own, so a reconstruction from it reads their prefixes ([`Self::restore_point`]).
    pub fn record_checkpoint(&mut self) -> Value {
        let cp = self.export_checkpoint();
        let tick = self.state.tick;
        let after_inputs = self.log_accepted.last().is_some_and(|&a| a >= tick);
        let point = HistoryPoint {
            state: std::sync::Arc::new(self.state.clone()),
            journal_len: self.journal.len(),
            log_len: self.log.len(),
            leases: self.decision_leases.iter().cloned().collect(),
            ledger: self.ledger_base.clone().and_then(|s| ledger_sums(&self.content, &self.journal, s)),
        };
        self.history_checkpoints.insert((tick, after_inputs as u8), point);
        cp
    }

    /// What this world retains for its historical queries ([`HistoryFootprint`]).
    pub fn history_footprint(&self) -> HistoryFootprint {
        let mut segments: BTreeSet<usize> = BTreeSet::new();
        let mut retained = 0usize;
        for p in self.history_checkpoints.values() {
            retained += json::encode(&p.state.to_value_without_receipts()).len() + p.state.receipts.head_bytes();
            for seg in p.state.receipts.segments() {
                if segments.insert(std::sync::Arc::as_ptr(seg) as usize) {
                    retained += state::Receipts::segment_bytes(seg);
                }
            }
        }
        HistoryFootprint {
            checkpoints: self.history_checkpoints.len(),
            checkpoint_bytes: self.history_checkpoints.values().map(|p| json::encode(&p.state.to_value()).len()).sum(),
            retained_bytes: retained,
            journal_events: self.journal.len(),
            journal_bytes: self.journal.iter().map(|e| json::encode(&e.to_value()).len()).sum(),
        }
    }

    pub fn restore(cfg: WorldConfig, content: Content, checkpoint: &Value) -> Result<World> {
        Self::restore_in(cfg, content, checkpoint, nexus::Labels::default())
    }

    /// As [`Self::restore`], the world's names numbered in `labels` (see [`Self::create_in`]).
    pub fn restore_in(cfg: WorldConfig, mut content: Content, checkpoint: &Value, labels: nexus::Labels) -> Result<World> {
        let incompatible = |m: &str| NexusError::new(ErrorCode::IncompatibleVersion, m);
        let mut body = checkpoint.as_map().ok_or_else(|| bad("checkpoint must be an object"))?.clone();
        let stored = match body.remove("checksum") {
            Some(Value::Str(s)) => s,
            _ => return Err(bad("checkpoint has no checksum")),
        };
        if json::hash(&Value::Map(body.into())) != stored {
            return Err(bad("checkpoint checksum mismatch"));
        }
        let version = req_int(checkpoint, "format_version")?;
        if version > state::ACK_FORMAT_VERSION || version < 1 {
            return Err(incompatible(&format!("unsupported checkpoint format version {version} (supported 1..={})", state::ACK_FORMAT_VERSION)));
        }
        if version == state::RETAINED_FORMAT_VERSION && checkpoint.get("retention_ticks").is_none() && checkpoint.get("journal_base").is_none() {
            return Err(incompatible("checkpoint format 5 requires a retention window or a retained journal suffix"));
        }
        let cp_world = req_str(checkpoint, "world_id")?;
        if cp_world != cfg.world_id {
            return Err(incompatible(&format!("checkpoint world {cp_world} differs from {}", cfg.world_id)));
        }
        let cp_content = req_str(checkpoint, "content_hash")?;
        if cp_content != content.manifest_hash() {
            return Err(incompatible(&format!("content manifest {} differs from checkpoint {cp_content}", content.manifest_hash())));
        }
        let mut state_value = req(checkpoint, "state")?.clone();
        if (version == state::ACK_FORMAT_VERSION) != state_value.get("receipt_ack").is_some() {
            return Err(incompatible("receipt acknowledgements require checkpoint format 6"));
        }
        if version >= state::RETAINED_FORMAT_VERSION {
            state::expand_receipts(&mut state_value)?;
        }
        if json::hash(&state_value) != req_str(checkpoint, "state_hash")? {
            return Err(bad("checkpoint state hash mismatch"));
        }
        for from in version..state::FORMAT_VERSION {
            migrate_state(from, &mut state_value)?;
        }
        let mut st = State::from_value_in(&state_value, &content.resource_defs, labels)?;
        content.compile(&st.labels);
        st.lay_out(&content.entity_types);
        let journal = req(checkpoint, "journal")?
            .as_list()
            .ok_or_else(|| bad("journal must be a list"))?
            .iter()
            .map(|e| Event::from_value(e).map(Shared::new))
            .collect::<Result<Vec<_>>>()?;
        let count = |key| checkpoint.get(key).map(|v| v.as_int().filter(|n| *n >= 0)
            .map(|n| n as u64).ok_or_else(|| bad("invalid journal retention field"))).transpose();
        let retention_ticks = count("retention_ticks")?;
        let journal_base = usize::try_from(count("journal_base")?.unwrap_or(0)).map_err(|_| bad("invalid journal base"))?;
        let mut ledger_base = BTreeMap::new();
        let mut prior_events = BTreeMap::new();
        if journal_base != 0 {
            for (name, row) in req(checkpoint, "ledger_base")?.as_map().ok_or_else(|| bad("invalid ledger base"))?.iter() {
                let number = |k| row.get(k).and_then(Value::as_int).ok_or_else(|| bad("invalid ledger summary"));
                let sums = LedgerSums { net: number("net")?, consumed: number("consumed")?, expired: number("expired")? };
                if sums.expired < 0 || sums.consumed < 0 || !content.resource_defs.contains_key(name.as_str()) {
                    return Err(bad("invalid ledger resource or totals"));
                }
                ledger_base.insert(name.to_string(), sums);
            }
            for row in req(checkpoint, "prior_events")?.as_list().ok_or_else(|| bad("invalid earlier causes"))? {
                let event = Event::from_value(row)?;
                if event.sequence == 0 || event.sequence > journal_base as u64 || event.tick > st.tick ||
                    prior_events.insert(event.sequence, Shared::new(event)).is_some() {
                    return Err(bad("invalid earlier event"));
                }
            }
        }
        if (journal_base as u64).checked_add(journal.len() as u64) != st.next_event_seq.checked_sub(1)
            || journal.iter().enumerate().any(|(i, e)| e.sequence != (journal_base + i) as u64 + 1) {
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
        // v1 checkpoints (and legacy v2 checkpoints) carry no `command_log`; migration supplies an empty log.
        let restored_tick = st.tick;
        let (mut log, mut log_accepted) = (Vec::new(), Vec::new());
        match checkpoint.get("command_log") {
            None | Some(Value::Null) => {}
            Some(v) => {
                for entry in v.as_list().ok_or_else(|| bad("command_log must be a list"))? {
                    log.push(Intent::from_value(entry)?);
                    // An entry written before the field existed was accepted by the checkpoint's tick at the latest.
                    log_accepted.push(entry.get("accepted_tick").and_then(Value::as_int).unwrap_or(restored_tick).min(restored_tick));
                }
            }
        }
        World::rebuild_ledger_totals(&content, &mut st, &journal);
        for (res, sums) in &ledger_base {
            let totals = st.ledger_totals.get_mut(res).ok_or_else(|| bad("unexpected conserved resource"))?;
            totals.1 = totals.1.checked_add(sums.expired).ok_or_else(|| bad("expiry overflow"))?;
        }
        // A version 1 or 2 checkpoint has no leases: none is held.
        let leases = match checkpoint.get("decision_leases") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => v.as_list().ok_or_else(|| bad("decision_leases must be a list"))?.iter().map(lease_from_value).collect::<Result<Vec<_>>>()?,
        };
        let mut decision_leases = nexus::LeaseManager::new();
        decision_leases.restore(leases.clone());
        let rules_by_event = index_rules(&content, &st.labels);
        let triggers = index_triggers(&content, &st.labels);
        let stab_watch = index_stabilization_watch(&content, &st.labels);
        let flags = content_flags(&content);
        // The checkpoint a world is restored from is a recorded frontier of it: a later historical query replays
        // from it with the log after it. What lies before it is not retained here (`query_at_frontier`).
        let after_inputs = log_accepted.iter().any(|&a| a >= restored_tick);
        let point = HistoryPoint { state: std::sync::Arc::new(st.clone()), journal_len: journal.len(), log_len: log.len(), leases, ledger: ledger_sums(&content, &journal, ledger_base.clone()) };
        let history_checkpoints = BTreeMap::from([((restored_tick, after_inputs as u8), point)]);
        let mut world = World {
            cfg,
            content,
            triggers,
            stab_watch,
            stabilization_evals: 0,
            flags,
            state: st,
            journal,
            log,
            log_accepted,
            tick_events: 0,
            modules: ModuleRegistry::default(),
            traces: Vec::new(),
            rule_traces: Vec::new(),
            decision_hook: None,
            decision_observer: Observer::unrestricted("edict:decision"),
            current_phase: 0,
            decision_leases,
            rules_by_event,
            history_checkpoints,
            pinned: None,
            retention_ticks,
            history_cache: std::cell::RefCell::new(None),
            lineage_index: std::cell::RefCell::new(LineageIndex::default()),
            journal_base,
            prior_events,
            ledger_base: Ok(ledger_base),
            restored_from_tick: Some(restored_tick),
            recorded_decisions: BTreeMap::new(),
            fault: None,
            commit_points: 0,
            settled: None,
        };
        // Validate the fully migrated state before making it available (base 23.2 step 4, 29.1).
        if let Some(v) = checkpoint.get("pinned_state") {
            let mut view = world.copy_world(true);
            view.state = State::from_value_in(v, &world.content.resource_defs, world.state.labels.clone())?;
            view.state.lay_out(&world.content.entity_types);
            if view.state.tick > world.state.tick || view.state.revision > world.state.revision ||
                view.state.next_event_seq > world.state.next_event_seq || view.state.next_event_seq <= journal_base as u64 {
                return Err(bad("invalid pinned frontier"));
            }
            world.pinned = Some(Box::new(view));
        }
        if world.state.deferred.iter().any(|id| id.strip_prefix("event:").and_then(|v| v.parse().ok()).is_some_and(|seq| world.event_at(seq).is_none())) {
            return Err(bad("missing deferred event"));
        }
        world.check_invariants()?;
        Ok(world)
    }

    /// Rebuilds a world from its configuration and accepted command log.
    pub fn replay(cfg: WorldConfig, content: Content, log: &[Intent], to_tick: Tick) -> Result<World> {
        World::replay_with(cfg, content, ModuleRegistry::default(), log, to_tick)
    }

    pub fn replay_with(cfg: WorldConfig, content: Content, modules: ModuleRegistry, log: &[Intent], to_tick: Tick) -> Result<World> {
        let mut w = World::create(cfg, content)?;
        w.attach_modules(modules)?;
        for i in log {
            w.replay_entry(i)?;
        }
        w.advance_to(to_tick, None)?;
        Ok(w)
    }

    /// Re-executes one accepted input of a log: a command is submitted again (it is queued for its tick); a
    /// procedure boundary ([`RESOLVE_BOUNDARY`]) runs again at its tick, after the clock reaches it, unless the
    /// world already holds it (its starting revision is behind the world's). A rejected command, or a boundary
    /// that does not reach the revision it reached before, aborts and names the input.
    fn replay_entry(&mut self, i: &Intent) -> Result<()> {
        let tick = i.effective_tick.unwrap_or(self.state.tick);
        let param = |k: &str| i.parameters.get(k).cloned().unwrap_or(Value::Null);
        let text = |k: &str| i.parameters.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match i.action_type.as_str() {
            // Outputs collected at phase 6 of `tick`: resolved there, unless the world already ran that tick.
            DECISION_OUTPUTS => {
                if tick <= self.state.tick {
                    return Ok(());
                }
                self.advance_to(tick - 1, None)?;
                let intents = param("intents").as_list().map(|l| l.iter().map(autonomous_from_value).collect::<Result<Vec<_>>>()).transpose()?.unwrap_or_default();
                self.recorded_decisions.entry(tick).or_default().extend(intents);
                return Ok(());
            }
            ACK_RECEIPTS => {
                self.advance_to(tick, None)?;
                let ids = param("ids").as_list().ok_or_else(|| bad("missing acknowledged ids"))?.iter()
                    .map(|id| id.as_str().map(str::to_owned).ok_or_else(|| bad("invalid receipt id"))).collect::<Result<Vec<_>>>()?;
                let keep = param("keep").as_int().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad("invalid receipt window"))?;
                let pending = param("pending").as_list().ok_or_else(|| bad("missing pending ids"))?.iter()
                    .map(|id| id.as_str().map(str::to_owned).ok_or_else(|| bad("invalid pending id"))).collect::<Result<Vec<_>>>()?;
                return self.acknowledge_receipts_with_pending(&ids, keep, &pending);
            }
            CANCEL_COMMAND => {
                self.advance_to(tick, None)?;
                let id = text("operation_id");
                // Already cancelled; or, under the withdraw reason, already withdrawn (the index no longer has the id).
                let held = self.state.receipts.get(&id).map(|r| r.receipt.status);
                if held == Some(Status::Cancelled) || (held.is_none() && text("reason") == nexus::contract::WITHDRAW_REASON) {
                    return Ok(());
                }
                self.cancel_command(&id, &text("reason")).map_err(|e| NexusError::new(e.code, format!("replayed cancellation of {id} failed: {}", e.message)))?;
                return Ok(());
            }
            SCHEDULE_WORK => {
                self.advance_to(tick, None)?;
                let work = Intent::from_value(&param("intent"))?;
                if self.state.receipts.contains_key(&work.operation_id) || self.state.receipts.retired(&work.operation_id) {
                    return Ok(());
                }
                let phase = param("phase").as_int().and_then(|p| Phase::from_u8(p as u8)).ok_or_else(|| bad("recorded work names no phase"))?;
                let due = param("due_tick").as_int().ok_or_else(|| bad("recorded work names no due tick"))?;
                self.schedule_work(due, phase, param("priority").as_int().unwrap_or(0), work)?;
                return Ok(());
            }
            HOST_TRIGGER => {
                let before = param("revision_before").as_int().unwrap_or(0);
                if before < self.state.revision as i64 {
                    return Ok(());
                }
                self.advance_to(tick, None)?;
                if before != self.state.revision as i64 {
                    return Err(NexusError::new(ErrorCode::Internal, format!("replayed host trigger {} starts at r{before}; the world is at {}", text("trigger"), self.revision())));
                }
                self.trigger_host_rules(&text("trigger"), param("payload")).map_err(|e| NexusError::new(e.code, format!("replayed host trigger {} failed: {}", text("trigger"), e.message)))?;
                return Ok(());
            }
            RESERVATION_HELD => {
                self.advance_to(tick, None)?;
                let rec = param("reservation");
                let id = rec.get("reservation_id").and_then(Value::as_str).ok_or_else(|| bad("recorded reservation has no id"))?.to_string();
                let carried = self.log.iter().any(|x| x.action_type == "core:reserve" && x.operation_id == id && x.parameters.get("reservation").is_some());
                if !carried {
                    self.state.collection_mut("reservations").insert(id, std::sync::Arc::new(rec));
                }
                return Ok(());
            }
            REFUSED_COMMAND => {
                self.advance_to(tick, None)?;
                let refused = Intent::from_value(&param("intent"))?;
                if self.state.receipts.contains_key(&refused.operation_id) || self.state.receipts.retired(&refused.operation_id) {
                    return Ok(());
                }
                let r = self.submit_command(&refused)?;
                if r.status != Status::Rejected {
                    return Err(NexusError::new(ErrorCode::Internal, format!("replayed command {} was refused when it was submitted and is {} now", refused.operation_id, r.status.as_str())));
                }
                return Ok(());
            }
            DECISION_LEASE => {
                self.advance_to(tick, None)?;
                let l = param("lease");
                let scope = l.get("scope").and_then(Value::as_str).ok_or_else(|| bad("recorded lease has no scope"))?.to_string();
                let epoch = l.get("epoch").and_then(Value::as_int).unwrap_or(0) as u64;
                let active = l.get("active").and_then(Value::as_bool).unwrap_or(true);
                // Skip only when the world already holds a strictly newer epoch, or the same epoch already at or
                // past this state: an active=false revocation at the same epoch MUST still be applied (I-14).
                if self.decision_leases.current(&scope).is_some_and(|c| c.epoch > epoch || (c.epoch == epoch && (!c.active || active))) {
                    return Ok(());
                }
                let lease = nexus::Lease {
                    scope: scope.clone(),
                    holder: l.get("holder").and_then(Value::as_str).unwrap_or("").to_string(),
                    epoch,
                    active,
                };
                let mut leases: Vec<nexus::Lease> = self.decision_leases.iter().filter(|x| x.scope != scope).cloned().collect();
                leases.push(lease.clone());
                self.decision_leases.restore(leases);
                self.log_lease(&lease);
                return Ok(());
            }
            RESERVATION_DROPPED => {
                self.advance_to(tick, None)?;
                let id = text("reservation_id");
                let carried = self.log.iter().any(|x| x.action_type == "core:release" && x.parameters.get("reservation_id").and_then(Value::as_str) == Some(id.as_str()));
                if !carried && self.state.has_collection("reservations") {
                    self.state.collection_mut("reservations").remove(&id);
                }
                return Ok(());
            }
            nexus::contract::REGISTER_DECISION_PROVIDER_ACTION | nexus::contract::REVOKE_DECISION_PROVIDER_ACTION => {
                self.advance_to(tick, None)?;
                if self.state.receipts.contains_key(&i.operation_id) || self.state.receipts.retired(&i.operation_id) {
                    return Ok(());
                }
                let r = self.submit_command(i).map_err(|e| NexusError::new(e.code, format!("replayed command {} rejected: {}", i.operation_id, e.message)))?;
                if r.status == Status::Rejected {
                    return Err(NexusError::new(ErrorCode::Internal, format!("replayed command {} rejected: {}", i.operation_id, r.message)));
                }
                return Ok(());
            }
            _ => {}
        }
        if i.action_type == RESOLVE_BOUNDARY {
            let before = i.parameters.get("revision_before").and_then(Value::as_int).unwrap_or(0);
            if before < self.state.revision as i64 {
                return Ok(());
            }
            self.advance_to(i.effective_tick.unwrap_or(self.state.tick), None)?;
            if before != self.state.revision as i64 {
                return Err(NexusError::new(ErrorCode::Internal, format!("replayed boundary {} starts at r{before}; the world is at {}", i.operation_id, self.revision())));
            }
            let requests = i.parameters.get("requests").and_then(Value::as_list).map(|l| l.iter().map(Intent::from_value).collect::<Result<Vec<_>>>()).transpose()?.unwrap_or_default();
            let limit = i.parameters.get("work_limit").and_then(Value::as_int).map(|l| l as u64);
            self.resolve_boundary(&requests, limit).map_err(|e| NexusError::new(e.code, format!("replayed boundary {} failed: {}", i.operation_id, e.message)))?;
            return Ok(());
        }
        let r = self.submit_command(i).map_err(|e| NexusError::new(e.code, format!("replayed command {} rejected: {}", i.operation_id, e.message)))?;
        if r.status == Status::Rejected {
            return Err(NexusError::new(ErrorCode::Internal, format!("replayed command {} rejected: {}", i.operation_id, r.message)));
        }
        Ok(())
    }

    /// Reconstructs a world from a checkpoint and the accepted command log after it up to `to_tick`
    /// (EDICT 18, 20; addendum E12.3; BA-CAR-001 ED-04.T1). A rejected log entry aborts the replay and names the command.
    pub fn replay_from(cfg: WorldConfig, content: Content, checkpoint: &Value, log: &[Intent], to_tick: Tick) -> Result<World> {
        World::replay_from_with(cfg, content, ModuleRegistry::default(), checkpoint, log, to_tick)
    }

    pub fn replay_from_with(
        cfg: WorldConfig,
        content: Content,
        modules: ModuleRegistry,
        checkpoint: &Value,
        log: &[Intent],
        to_tick: Tick,
    ) -> Result<World> {
        let mut w = World::restore(cfg, content, checkpoint)?;
        w.attach_modules(modules)?;
        // The checkpoint's own log suffix is what its state already holds (queued commands, a cancellation, a lease
        // granted in its tick). A log after the checkpoint that begins with that suffix (`command_log_after` of the
        // checkpoint's tick, taken later) is replayed from where the suffix ends: offering those entries to the state
        // again would, for a withdrawal and its retry, submit the withdrawn payload against the retry and withdraw
        // the retry (NEXUS 9). Any other log is replayed whole.
        let tick = w.state.tick;
        let held: Vec<&Intent> = w.log.iter().filter(|i| in_suffix(i, tick)).collect();
        let skip = if log.len() >= held.len() && log.iter().zip(&held).all(|(a, b)| a == *b) { held.len() } else { 0 };
        for i in &log[skip..] {
            w.replay_entry(i)?;
        }
        w.advance_to(to_tick, None)?;
        Ok(w)
    }

    /// Queries authoritative state at a recorded frontier `target_tick`, reconstructing past frontiers by replay
    /// from the nearest recorded checkpoint (or genesis) and caching one reconstruction (EDICT 20, 21.3; BA-CAR-001 ED-04.T1).
    /// Returns the projection page alongside observer-readable causal lineage references. `nexus::Provider::query_at`
    /// delegates past-frontier reads here. The recorded checkpoints are those of [`Self::record_checkpoint`] and,
    /// for a restored world, the checkpoint it was restored from: a frontier before that one is `STALE_CURSOR`
    /// (spec 21.3: "Return a stale-cursor error if the requested revision is no longer available"), because the
    /// world holds the log after its checkpoint and not the history that led to it.
    pub fn query_at_frontier(&self, target_tick: Tick, query: &Value, observer: &Observer) -> Result<HistoricalQueryResult> {
        if target_tick > self.state.tick {
            return Err(NexusError::new(
                ErrorCode::PreconditionFailed,
                format!("frontier tick {target_tick} is in the future (world at {})", self.state.tick),
            ));
        }
        // The frontier of the current tick is the state as it stands, unless inputs were accepted after the tick ran
        // (a command, a boundary, a cancellation...): then it is reconstructed like any past frontier.
        if target_tick == self.state.tick && !self.log_accepted.last().is_some_and(|&a| a >= target_tick) {
            let page = self.query(query, observer)?;
            let lineage = self.lineage(self.journal_base + self.journal.len(), query, &page, observer);
            return Ok(HistoricalQueryResult {
                tick: self.state.tick,
                revision: self.state.revision,
                cursor: self.state.next_event_seq - 1,
                state_hash: self.state.hash(),
                page,
                lineage,
            });
        }
        self.with_past(target_tick, |past, hash| {
            let page = past.query_in(query, observer, self.journal_to(past))?;
            let lineage = self.lineage((past.state.next_event_seq - 1) as usize, query, &page, observer);
            Ok(HistoricalQueryResult {
                tick: past.state.tick,
                revision: past.state.revision,
                cursor: past.state.next_event_seq - 1,
                state_hash: hash.to_string(),
                page,
                lineage,
            })
        })?
    }

    /// Reads the world as it stood at the frontier of `target_tick`, with its state hash: reconstructed once, and kept
    /// for the questions that follow about the same frontier.
    fn with_past<T>(&self, target_tick: Tick, read: impl FnOnce(&World, &str) -> T) -> Result<T> {
        if self.history_cache.borrow().as_ref().map_or(true, |(tick, ..)| *tick != target_tick) {
            let past = self.reconstruct(target_tick, false)?;
            let hash = past.state.hash();
            *self.history_cache.borrow_mut() = Some((target_tick, Box::new(past), hash));
        }
        let kept = self.history_cache.borrow();
        let (_, past, hash) = kept.as_ref().expect("reconstructed above");
        Ok(read(past, hash))
    }

    /// This world's journal up to `frontier`'s cursor: the journal a reconstruction of one of its frontiers had then.
    /// The journal only grows and its events are immutable (EDICT 20), so its prefix is that journal, and a journal
    /// read at a recorded frontier is answered from it, whatever part of it the reconstruction itself holds.
    fn journal_to<'a>(&'a self, frontier: &World) -> JournalView<'a> {
        let cursor = ((frontier.state.next_event_seq - 1) as usize).saturating_sub(self.journal_base).min(self.journal.len());
        JournalView { events: &self.journal[..cursor], base: self.journal_base }
    }

    /// The world as it stood at the frontier of `target_tick`, at or before the current tick: restored from the
    /// nearest recorded checkpoint at or before it (or created from genesis by a world never restored) and
    /// brought forward by the accepted commands. The frontier of a tick is the state that tick committed: the
    /// commands the world had accepted before it reached `target_tick`, each submitted at the tick it was accepted
    /// at, so the reconstruction's schedule and receipts are that frontier's as well as its records. What was
    /// accepted while the world stood at `target_tick` came after its frontier. The other accepted inputs are
    /// re-executed the same way: a cancellation, a host trigger, work a host scheduled and a reservation's record
    /// at the tick they were made, and a decision hook's outputs at the tick that collected them. No decision hook
    /// is installed: a reconstruction asks nobody, and resolves the outputs recorded for each tick.
    ///
    /// `full_journal`: the reconstruction holds the journal to its frontier, as a branch must; otherwise (a
    /// historical query) it holds the events after its checkpoint and the earlier ones a tick may read, so its cost
    /// does not grow with the world's age ([`Self::restore_point`]).
    pub(crate) fn reconstruct(&self, target_tick: Tick, full_journal: bool) -> Result<World> {
        if target_tick > self.state.tick {
            return Err(NexusError::new(
                ErrorCode::PreconditionFailed,
                format!("frontier tick {target_tick} is in the future (world at {})", self.state.tick),
            ));
        }
        // The inputs a recorded checkpoint was taken after are in its state: they are not replayed on top of it (an id
        // withdrawn and offered again before it would otherwise be withdrawn again).
        let mut applied = 0;
        let mut reconstructed = match self.history_checkpoints.range(..=(target_tick, 0)).next_back() {
            Some((_, point)) => {
                applied = point.log_len;
                self.restore_point(point, full_journal)?
            }
            None => {
                if self.restored_from_tick.is_some() {
                    return Err(NexusError::new(
                        ErrorCode::StaleCursor,
                        format!("no checkpoint available at or before frontier tick {target_tick}"),
                    ));
                }
                let mut w = World::create(self.cfg.clone(), self.content.clone())?;
                w.attach_modules(self.modules.clone())?;
                w
            }
        };
        let from_tick = reconstructed.state.tick;
        for (i, accepted) in self.log.iter().zip(&self.log_accepted).skip(applied) {
            // What the checkpoint's world had already run is in its state; what it still held queued is answered
            // from its receipt and not queued twice.
            // A boundary shares the tick it ran at with the end of that tick; the frontier at a tick is the state its
            // tick left, before any boundary that followed it. Whether the checkpoint holds a boundary is read off
            // the revision it started from (`Self::replay_entry`).
            if *accepted >= target_tick || !in_suffix(i, from_tick) {
                continue;
            }
            reconstructed.advance_to((*accepted).max(from_tick), None)?;
            reconstructed.replay_entry(i)?;
        }
        reconstructed.advance_to(target_tick, None)?;
        Ok(reconstructed)
    }

    /// The world restored from a checkpoint this world recorded: what [`Self::restore`] gives for the checkpoint
    /// [`Self::export_checkpoint`] wrote then (its state, the journal to its cursor, the accepted inputs it carried),
    /// built from the state it kept and the prefixes of this world's journal and log, with the modules attached.
    ///
    /// With `full_journal` false the world holds the journal after the checkpoint and, from before it, only the events
    /// a tick may read again ([`Self::prior_events_for`]), and what the ledger events before it recorded
    /// ([`HistoryPoint::ledger`]): what a historical query reconstructs. Its journal is not the whole journal: a
    /// journal read at its frontier is answered from this world's ([`Self::journal_to`]), and its own invariant checks
    /// count the events before the checkpoint from the ledger the checkpoint kept.
    fn restore_point(&self, point: &HistoryPoint, full_journal: bool) -> Result<World> {
        let tick = point.state.tick;
        let (log, log_accepted): (Vec<Intent>, Vec<Tick>) = self.log[..point.log_len]
            .iter()
            .zip(&self.log_accepted[..point.log_len])
            .filter(|(i, _)| self.cfg.checkpoint_full_log || in_suffix(i, tick))
            .map(|(i, a)| (i.clone(), *a))
            .unzip();
        let after_inputs = log_accepted.iter().any(|&a| a >= tick);
        let mut w = World {
            cfg: self.cfg.clone(),
            content: self.content.clone(),
            state: (*point.state).clone(),
            journal: if full_journal { self.journal[..point.journal_len].to_vec() } else { Vec::new() },
            log,
            log_accepted,
            tick_events: 0,
            modules: ModuleRegistry::default(),
            traces: Vec::new(),
            rule_traces: Vec::new(),
            decision_hook: None,
            decision_observer: Observer::unrestricted("edict:decision"),
            current_phase: 0,
            decision_leases: { let mut m = nexus::LeaseManager::new(); m.restore(point.leases.clone()); m },
            rules_by_event: self.rules_by_event.clone(),
            triggers: self.triggers.clone(),
            stab_watch: self.stab_watch.clone(),
            stabilization_evals: self.stabilization_evals,
            flags: self.flags.clone(),
            history_checkpoints: BTreeMap::from([((tick, after_inputs as u8), point.clone())]),
            pinned: None,
            retention_ticks: None,
            history_cache: std::cell::RefCell::new(None),
            lineage_index: std::cell::RefCell::new(LineageIndex::default()),
            journal_base: self.journal_base + if full_journal { 0 } else { point.journal_len },
            prior_events: if full_journal { self.prior_events.clone() } else { self.prior_events_for(point) },
            ledger_base: if full_journal { self.ledger_base.clone() } else { point.ledger.clone() },
            restored_from_tick: Some(tick),
            recorded_decisions: BTreeMap::new(),
            fault: None,
            commit_points: 0,
            settled: None,
        };
        w.attach_modules(self.modules.clone())?;
        Ok(w)
    }

    /// Installs modules in dependency order. Modules with persisted state (after `restore`) have it restored,
    /// migrated if the schema is older; new modules are initialised. State is stored in `module_state`.
    pub fn attach_modules(&mut self, mut registry: ModuleRegistry) -> Result<()> {
        let backup = self.state.clone();
        for l in registry.ordered.iter_mut() {
            let man = l.module.manifest();
            let saved = self.state.rec("module_state", &man.id).cloned();
            let init = match saved {
                Some(s) => {
                    let ver = s.get("version").and_then(Value::as_int).unwrap_or(0);
                    let mut data = s.get("state").cloned().unwrap_or(Value::Null);
                    if ver > man.state_schema_version {
                        self.state = backup;
                        return Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("module {} state is newer than supported", man.id)));
                    }
                    for v in ver..man.state_schema_version {
                        data = match l.module.migrate_state(v, data) {
                            Ok(data) => data,
                            Err(e) => {
                                self.state = backup;
                                return Err(e);
                            }
                        };
                    }
                    if let Err(e) = l.module.restore_state(&data) {
                        self.state = backup;
                        return Err(e);
                    }
                    l.module.export_state()
                }
                None => {
                    let ctx = ModuleContext::new(&self.state, &man.id);
                    match l.module.initialize(&ctx, &l.config) {
                        Ok(data) => data,
                        Err(e) => {
                            self.state = backup;
                            return Err(e);
                        }
                    }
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
            .collection_mut("module_state")
            .insert(id.to_string(), std::sync::Arc::new(Value::map([("id", id.into()), ("version", version.into()), ("state", data)])));
    }

    /// Runs `f` for each module in order, applies the returned effects and returns the events committed.
    fn run_modules(
        &mut self,
        causes: &[String],
        corr: Option<String>,
        f: &mut dyn FnMut(&mut dyn Module, &ModuleContext) -> Result<Batch>,
    ) -> Result<Vec<Shared<Event>>> {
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
                    let r = Op::parse(&fx.command, &fx.params).and_then(|op| self.transact(&[op], causes, corr.clone(), None, domain::REASON_MODULE));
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

/// The subjects a query's lineage follows: those the query names and those of the page's items.
fn lineage_subjects(query: &Value, page: &ProjectionPage) -> BTreeSet<String> {
    let mut subjects: BTreeSet<String> = BTreeSet::new();
    for key in ["id", "account", "from", "to", "individual", "entity"] {
        if let Some(s) = query.get(key).and_then(Value::as_str) {
            subjects.insert(s.to_string());
        }
    }
    for item in &page.items {
        if let Some(s) = item.get("id").and_then(Value::as_str) {
            subjects.insert(s.to_string());
        }
    }
    subjects
}

/// Extracts observer-readable causal lineage references for the subjects touched by `query` and `page`, scanning
/// `journal` (the reference definition [`World::lineage`] reads off its index).
fn lineage_for_query(journal: &[Shared<Event>], query: &Value, page: &ProjectionPage, observer: &Observer) -> Vec<LineageRef> {
    let subjects = lineage_subjects(query, page);
    let mut included: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for e in journal {
        if !event_readable(e, observer) {
            continue;
        }
        let direct = subjects.is_empty() || e.subject_ids.iter().any(|s| subjects.contains(s));
        let caused = e.cause_event_ids.iter().any(|c| included.contains(c));
        if direct || caused {
            included.insert(e.event_id.clone());
            out.push(LineageRef {
                event_id: e.event_id.clone(),
                sequence: e.sequence,
                tick: e.tick,
                event_type: e.event_type.clone(),
                cause_event_ids: e.cause_event_ids.clone(),
                correlation_id: e.correlation_id.clone(),
            });
        }
    }
    out
}

/// Registered checkpoint state migrations: each step upgrades `from` to `from + 1`.
fn migrate_state(from: i64, v: &mut Value) -> Result<()> {
    match from {
        1 => match v {
            Value::Map(m) => {
                m.entry("records".into()).or_insert_with(|| Value::Map(BTreeMap::new().into()));
                Ok(())
            }
            _ => Err(bad("state must be an object")),
        },
        // Version 3 adds the envelope's `decision_leases`; the state is unchanged (a missing list is none).
        2 => Ok(()),
        // Version 4 names a completed external task `completed` (spec 19) where earlier formats wrote `resolved`.
        3 => {
            let Value::Map(m) = v else { return Err(bad("state must be an object")) };
            let records = m.entry("records".into()).or_insert_with(|| Value::Map(BTreeMap::new().into()));
            let Value::Map(records) = records else { return Err(bad("records must be an object")) };
            if let Some(Value::Map(tasks)) = records.get_mut("external_tasks") {
                for task in tasks.values_mut() {
                    if let Value::Map(t) = task {
                        if t.get("status").and_then(Value::as_str) == Some("resolved") {
                            t.insert("status".into(), "completed".into());
                        }
                    }
                }
            }
            Ok(())
        },
        other => Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("no migration from checkpoint format {other}"))),
    }
}

fn internal(m: &str) -> NexusError {
    NexusError::new(ErrorCode::Internal, m)
}

impl World {
    fn query_shared(&self, sq: nexus::SharedQuery, observer: &Observer) -> Result<ProjectionPage> {
        const RECORD_COLLECTIONS: &[&str] = &["individuals", "places", "institutions", "offices", "facts", "commitments", "goals"];
        let rev = self.revision();
        let authority = self.instance_id();
        let items = match sq {
            // Facts the observer may read (Addendum 01 E8): a fact whose policy the observer does not hold is not
            // in the answer, whichever of these queries asks for it.
            nexus::SharedQuery::Facts { subject, predicate } => self
                .state
                .recs("facts")
                .filter(|(_, f)| {
                    domain::fact_readable(f, observer)
                        && f.get("kind").and_then(Value::as_str) != Some("historical")
                        && f.get("superseded_by").map_or(true, |x| *x == Value::Null)
                        && subject.as_deref().map_or(true, |s| f.get("subject").and_then(Value::as_str) == Some(s))
                        && predicate.as_deref().map_or(true, |p| f.get("predicate").and_then(Value::as_str) == Some(p))
                })
                .filter_map(|(_, f)| {
                    let s = f.get("subject").and_then(Value::as_str)?;
                    let p = f.get("predicate").and_then(Value::as_str)?;
                    let v = f.get("value").cloned().unwrap_or(Value::Null);
                    Some(nexus::Fact::new(s, p, v, self.state.tick, &rev, &authority).to_value())
                })
                .collect(),
            nexus::SharedQuery::EntitiesOfType { entity_type } => match self.state.label(&entity_type) {
                None => Vec::new(),
                Some(t) => self
                    .state
                    .entities_of(t)
                    .into_iter()
                    .map(|e| {
                        let id = self.state.name(e.id);
                        let avail = self.state.rec("individuals", &id).and_then(|ind| ind.get("status").and_then(Value::as_str)).map_or(e.active, |s| s == "active");
                        Value::map([("id", (&*id).into()), ("entity_type", entity_type.as_str().into()), ("available", avail.into())])
                    })
                    .collect(),
            },
            nexus::SharedQuery::EntityAvailable { entity_id } => {
                let avail = if let Some(ind) = self.state.rec("individuals", &entity_id) {
                    ind.get("status").and_then(Value::as_str) == Some("active")
                } else {
                    self.state.entity(&entity_id).map_or(false, |e| e.active)
                };
                vec![Value::map([("available", avail.into())])]
            }
            nexus::SharedQuery::EntityAttr { entity_id, key } => {
                if key.starts_with("private.") && !observer.unrestricted {
                    Vec::new()
                } else if let Some(v) = self.state.attr(&entity_id, key.as_str()) {
                    vec![Value::map([("value", v)])]
                } else if let Some(v) = RECORD_COLLECTIONS
                    .iter()
                    .find_map(|c| self.state.rec(c, &entity_id).filter(|r| *c != "facts" || domain::fact_readable(r, observer)).and_then(|r| r.get(&key)).cloned())
                {
                    vec![Value::map([("value", v)])]
                } else {
                    Vec::new()
                }
            }
            nexus::SharedQuery::Relationship { from, to, dimension } => {
                // The value comes from the dimension table (crate::dims): the row held, else the definition's
                // initial; a dimension never defined holds nothing.
                match self.state.dim_value(&from, &to, &dimension) {
                    Value::Int(v) => vec![Value::map([("value", v.into())])],
                    _ => Vec::new(),
                }
            }
            nexus::SharedQuery::ObserverKnows { observer_id, predicate } => {
                if !observer.may_read(&crate::domain::belief_policy(&observer_id)) {
                    Vec::new()
                } else {
                    // What the holder believes about the proposition (its predicate), or about a fact named by id.
                    let knows = self.state.recs("beliefs").any(|(_, b)| {
                        b.get("holder").and_then(Value::as_str) == Some(observer_id.as_str())
                            && (b.get("predicate").and_then(Value::as_str) == Some(predicate.as_str()) || b.get("fact").and_then(Value::as_str) == Some(predicate.as_str()))
                    });
                    vec![Value::map([("knows", knows.into())])]
                }
            }
            nexus::SharedQuery::WorldFact { predicate, subject } => {
                let found = if let Some(subj) = subject.as_deref() {
                    self.state
                        .recs("facts")
                        .find(|(_, f)| {
                            domain::fact_readable(f, observer)
                                && f.get("subject").and_then(Value::as_str) == Some(subj)
                                && f.get("predicate").and_then(Value::as_str) == Some(predicate.as_str())
                                && f.get("kind").and_then(Value::as_str) != Some("historical")
                                && f.get("superseded_by").map_or(true, |x| *x == Value::Null)
                        })
                        .and_then(|(_, f)| f.get("value").cloned())
                } else if let Some(f) = self.state.rec("facts", &predicate) {
                    f.get("value").filter(|_| domain::fact_readable(f, observer)).cloned()
                } else if let Some((subj, pred)) = predicate.rsplit_once('.') {
                    self.state
                        .recs("facts")
                        .find(|(_, f)| {
                            domain::fact_readable(f, observer)
                                && f.get("subject").and_then(Value::as_str) == Some(subj)
                                && f.get("predicate").and_then(Value::as_str) == Some(pred)
                                && f.get("kind").and_then(Value::as_str) != Some("historical")
                                && f.get("superseded_by").map_or(true, |x| *x == Value::Null)
                        })
                        .and_then(|(_, f)| f.get("value").cloned())
                } else {
                    None
                };
                found.map(|v| vec![Value::map([("value", v)])]).unwrap_or_default()
            }
            // What a holder believes, as the world keeps it (NEXUS 7: the world owns persistent beliefs in the
            // integrated profile). The holder's belief policy scopes it: another holder's observer reads nothing.
            // What a holder pursues, as the world keeps it (NEXUS 7: persistent goals are the world's, with authorised
            // updates from agency); the status is the world's: active, completed, expired or cancelled.
            nexus::SharedQuery::Goals { holder, name } => self
                .state
                .recs("goals")
                .filter(|(_, g)| {
                    g.get("individual").and_then(Value::as_str) == Some(holder.as_str()) && name.as_deref().map_or(true, |n| g.get("name").and_then(Value::as_str) == Some(n))
                })
                .map(|(id, g)| {
                    let mut m = std::collections::BTreeMap::new();
                    m.insert("id".into(), id.into());
                    m.insert("holder".into(), holder.as_str().into());
                    for k in ["name", "status", "deadline_tick", "priority"] {
                        if let Some(v) = g.get(k) {
                            m.insert(k.into(), v.clone());
                        }
                    }
                    Value::Map(m.into())
                })
                .collect(),
            nexus::SharedQuery::Beliefs { holder, subject } => {
                if !observer.may_read(&crate::domain::belief_policy(&holder)) {
                    Vec::new()
                } else {
                    self.state
                        .recs("beliefs")
                        .filter(|(_, b)| {
                            b.get("holder").and_then(Value::as_str) == Some(holder.as_str())
                                && subject.as_deref().map_or(true, |s| b.get("subject").and_then(Value::as_str) == Some(s))
                        })
                        .map(|(id, b)| {
                            let mut m = std::collections::BTreeMap::new();
                            m.insert("id".into(), id.into());
                            for k in ["holder", "subject", "predicate", "value", "confidence", "sources", "fact", "last_channel"] {
                                if let Some(v) = b.get(k) {
                                    m.insert(k.into(), v.clone());
                                }
                            }
                            Value::Map(m.into())
                        })
                        .collect()
                }
            }
        };
        Ok(ProjectionPage { frontier: self.frontier(), items })
    }
}

/// `budget` bounds the ticks the clock moves, executed or crossed (`World::advance_to`'s work limit). An advance the
/// budget stops short answers the frontier it reached, whose tick is before `target`: that is how the contract,
/// which returns a frontier and nothing else, carries `AdvanceResult::complete == false` (the composition reads it
/// so: NEXUS `compose.rs`, "the world stopped short of the authorized tick").
impl nexus::Advance for World {
    fn advance_to(&mut self, target: Tick, budget: usize) -> Result<Frontier> {
        World::advance_to(self, target, Some(budget as u64))?;
        Ok(self.frontier())
    }
}


/// Reservations at the authoritative owner (NEXUS §13, `reservation.acquire`). `owner` names the account; the
/// receipt's operation id is the reservation id; the hold is recorded under that id so release can find it, and a
/// release must come from the lease epoch that acquired it (fencing).
impl nexus::ReservationProvider for World {
    fn acquire_reservation(&mut self, req: nexus::Reservation) -> Result<Receipt> {
        let actor = self.state.account(&req.owner).map(|a| self.state.name(a.owner).to_string()).ok_or_else(|| state::unknown(&req.owner))?;
        let intent = Intent {
            operation_id: req.reservation_id.clone(),
            issuer_id: RESERVATION_ISSUER.into(),
            actor_ref: Some(actor),
            action_type: "core:reserve".into(),
            schema_version: 1,
            effective_tick: None,
            expected_revisions: Default::default(),
            execution_epoch: Some(req.lease_epoch),
            parameters: Value::map([("account", req.owner.as_str().into()), ("resource", req.resource.as_str().into()), ("quantity", req.quantity.into()), ("reservation", req.to_value())]),
        };
        let r = self.submit_command(&intent)?;
        if r.status != Status::Rejected {
            let tick = self.state.tick;
            self.log_input(RESERVATION_HELD, Value::map([("reservation", req.to_value())]), tick, tick);
        }
        Ok(r)
    }

    fn release_reservation(&mut self, reservation_id: &str, lease_epoch: u64) -> Result<Receipt> {
        let rec = self.state.rec("reservations", reservation_id).cloned().ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown reservation {reservation_id}")))?;
        let req = nexus::Reservation::from_value(&rec)?;
        if req.lease_epoch != lease_epoch {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("reservation {reservation_id} was acquired under lease epoch {}; a release under epoch {} is refused", req.lease_epoch, lease_epoch)));
        }
        let actor = self.state.account(&req.owner).map(|a| self.state.name(a.owner).to_string()).ok_or_else(|| state::unknown(&req.owner))?;
        let intent = Intent {
            operation_id: format!("{reservation_id}:release"),
            issuer_id: RESERVATION_ISSUER.into(),
            actor_ref: Some(actor),
            action_type: "core:release".into(),
            schema_version: 1,
            effective_tick: None,
            expected_revisions: Default::default(),
            execution_epoch: Some(lease_epoch),
            parameters: Value::map([("account", req.owner.as_str().into()), ("resource", req.resource.as_str().into()), ("quantity", req.quantity.into()), ("reservation_id", reservation_id.into())]),
        };
        let r = self.submit_command(&intent)?;
        let tick = self.state.tick;
        self.log_input(RESERVATION_DROPPED, Value::map([("reservation_id", reservation_id.into())]), tick, tick);
        Ok(r)
    }
}

impl nexus::Checkpoint for World {
    fn state_hash(&self) -> String {
        World::state_hash(self)
    }

    fn export_checkpoint(&self) -> Result<Value> {
        Ok(World::export_checkpoint(self))
    }

    fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        let restored = World::restore_in(self.cfg.clone(), self.content.clone(), checkpoint, self.state.labels.clone())?;
        *self = restored;
        Ok(())
    }
}

impl Provider for World {
    fn entity_hooks(&self, after: Option<nexus::HookCursor>, at: Option<&Frontier>, _observer: &Observer, labels: &nexus::Labels) -> Option<nexus::EntityHooks> {
        // EntityAvailable and EntitiesOfType are public projections. Never
        // answer for a historical view with the current world's change keys.
        if !self.state.labels.same_space(labels) || at.is_some_and(|f| f != &self.frontier()) {
            return None;
        }
        Some(self.state.availability.since(after))
    }

    fn relation_hooks(&self, after: Option<nexus::HookCursor>, at: Option<&Frontier>, _observer: &Observer, labels: &nexus::Labels) -> Option<nexus::RelationHooks> {
        // SharedQuery::Relationship answers every observer alike, so no key is withheld.
        if !self.state.labels.same_space(labels) || at.is_some_and(|f| f != &self.frontier()) {
            return None;
        }
        Some(self.state.relations.since(after))
    }

    fn entity_is(&self, entity_id: &str, entity_type: &str, at: Option<&Frontier>, _observer: &Observer) -> Option<bool> {
        // EntitiesOfType is a public projection.
        let of = |state: &State| {
            let t = state.label(entity_type);
            t.is_some() && state.entity(entity_id).map(|e| e.etype) == t
        };
        match at.filter(|f| **f != self.frontier()) {
            None => Some(of(&self.state)),
            Some(f) if self.pinned.as_ref().is_some_and(|p| p.frontier() == *f) => self.pinned.as_ref().map(|p| of(&p.state)),
            Some(f) => self.with_past(f.tick, |past, _| (rev_string(past.state.revision) == f.revision.0).then(|| of(&past.state))).ok().flatten(),
        }
    }

    fn join_wire(&mut self, wire: &nexus::Wire) {
        if self.state.labels.same_space(wire.labels()) { return; }
        // Joining is a load boundary. Keep hooks, modules, leases, journal
        // suffixes and command receipts in place. Historical reconstructions
        // must use the same label space as the recompiled rules.
        let rebind = |state: &State| {
            let mut next = State::from_value_in(&state.to_value(), &self.content.resource_defs, wire.labels().clone())
                .expect("committed state must round-trip at the load boundary");
            next.ledger_totals = state.ledger_totals.clone();
            next
        };
        self.state = rebind(&self.state);
        for point in self.history_checkpoints.values_mut() {
            point.state = std::sync::Arc::new(rebind(&point.state));
        }
        self.history_cache.get_mut().take();
        if let Some(view) = &mut self.pinned { view.join_wire(wire); }
        self.content.compile(wire.labels());
        self.state.lay_out(&self.content.entity_types);
        self.rules_by_event = index_rules(&self.content, wire.labels());
        self.triggers = index_triggers(&self.content, wire.labels());
        self.stab_watch = index_stabilization_watch(&self.content, wire.labels());
    }

    fn describe(&self) -> ServiceDescriptor {
        use nexus::ownership::family;
        let id = self.instance_id();
        let mut d = ServiceDescriptor::new(&id, "edict", state::ENGINE_VERSION);
        let mut scopes: Vec<String> = [family::ENTITIES, family::RESOURCES, family::INSTITUTIONS, family::MEMBERSHIPS, family::OFFICES, family::FACTS, family::HISTORY, family::RELATIONSHIPS, family::CAPABILITIES]
            .iter()
            .map(|s| s.to_string())
            .collect();
        // Persistent beliefs and goals are the world's where the profile runs their commands (NEXUS 7), with authorised
        // updates from agency: an agency that sees these scopes asks the world to record what its actors believe and
        // pursue, so a world that would refuse them must not declare them (the kernel keeps its own there).
        if self.cfg.profile.supports_society() {
            scopes.extend([family::BELIEFS, family::GOALS].iter().map(|s| s.to_string()));
        }
        d.authority_scopes = scopes;
        // The action schemas a request may name (NEXUS 6, 12.3): the built-in commands and every content action of the
        // loaded world, the world's own permitted changes (spec 14.2), since `submit` accepts each of them. A narrative
        // request for a content action is then validated and committed by the world like a host's.
        d.schemas = COMMAND_TYPES.iter().map(|s| s.to_string()).chain([EMIT.to_string()]).collect();
        for action in &self.content.actions {
            if !d.schemas.contains(&action.id) {
                d.schemas.push(action.id.clone());
            }
        }
        d.capabilities = [
            cap::STATE_QUERY,
            cap::HISTORY_READ,
            cap::ACTION_SUBMIT,
            cap::ACTION_STATUS,
            cap::ACTION_CANCEL,
            cap::RESERVATION_ACQUIRE,
            cap::CHECKPOINT_EXPORT,
            cap::CHECKPOINT_RESTORE,
            cap::BRANCH_CLONE,
            cap::DECISION_COLLECT,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        d.capabilities.extend(crate::topology::capabilities(self.cfg.profile.supports_society()));
        d
    }

    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(self.frontier())
    }

    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        if let Some(f) = frontier {
            if *f != self.frontier() {
                if let Some(view) = self.pinned.as_ref().filter(|p| p.frontier() == *f) {
                    return view.query_in(query, observer, self.journal_to(view));
                }
                // The page and nothing else: a caller of the contract is given no lineage and no state hash, so none is
                // gathered (`World::query_at_frontier` answers with both).
                return self.with_past(f.tick, |past, _| {
                    let reconstructed_rev = nexus::Revision(rev_string(past.state.revision));
                    if reconstructed_rev != f.revision {
                        return Err(NexusError::new(
                            ErrorCode::StaleCursor,
                            format!("frontier revision {} does not match reconstructed {} at tick {}", f.revision.0, reconstructed_rev.0, f.tick),
                        ));
                    }
                    past.query_in(query, observer, self.journal_to(past))
                })?;
            }
        }
        self.query(query, observer)
    }

    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, filter: &nexus::EventFilter, observer: &Observer, limit: usize) -> Result<EventPage> {
        World::read_events(self, scope, after, through, filter, observer, limit)
    }

    fn validate(&self, intent: &Intent) -> Result<ValidationResult> {
        let check = self.check_retired(&intent.operation_id).and_then(|_| self.admit(intent)).and_then(|_| {
            if intent.action_type == nexus::contract::REGISTER_DECISION_PROVIDER_ACTION {
                return self.check_register_decision_provider(intent).map(|_| ());
            }
            if intent.action_type == nexus::contract::REVOKE_DECISION_PROVIDER_ACTION {
                return self.check_revoke_decision_provider(intent).map(|_| ());
            }
            if let Some(actor) = &intent.actor_ref {
                if domain::explicitly_denied(&self.state, actor, &intent.action_type) {
                    return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} is denied {}", intent.action_type)));
                }
                if intent.parameters.get("require_authority").and_then(Value::as_bool) == Some(true)
                    && !domain::authorised(&self.state, actor, &intent.action_type)
                {
                    return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} lacks authority for {}", intent.action_type)));
                }
            }
            let mut scratch = self.state.clone();
            let ops = if let Some(act) = self.content.action(&intent.action_type) {
                let mut act = act.clone();
                std::sync::Arc::make_mut(&mut act).required_capabilities.clear();
                let ai = AutonomousIntent {
                    intent_id: intent.operation_id.clone(),
                    actor_id: intent.actor_ref.clone().unwrap_or_else(|| intent.issuer_id.clone()),
                    action_id: act.id.clone(),
                    parameters: intent.parameters.clone(),
                    priority: 0,
                    due_tick: scratch.tick,
                };
                Self::content_action_ops_in(&mut scratch, &self.instance_id(), &act, &ai)?
            } else {
                self.refuse_if_restricted(&intent.action_type, intent.actor_ref.as_deref())?;
                let mut params = intent.parameters.clone();
                if intent.action_type == "core:grant_authority" {
                    match params.get("grantor").and_then(Value::as_str) {
                        None => {
                            if let Value::Map(m) = &mut params {
                                m.insert("grantor".into(), intent.issuer_id.as_str().into());
                            }
                        }
                        Some(g) if g != intent.issuer_id && !self.grant_subject_exists(g) => return Err(state::unknown(g)),
                        _ => {}
                    }
                }
                vec![Op::parse(&intent.action_type, &params)?]
            };
            let mut pend = Vec::new();
            for op in &ops {
                pend.extend(ops::apply_in(&mut scratch, &self.content, op, domain::REASON_COMMAND)?);
            }
            if !self.content.invariants.is_empty() {
                crate::general::check_content_invariants(&mut scratch, &self.content)?;
            }
            Self::ledger_check_in(&self.content, &scratch, &pend).map_err(|m| NexusError::new(ErrorCode::InvalidTransition, m))?;
            Ok(())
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
