//! Addendum 01's general-purpose state as declarative content: collections (E3.2), procedures with their windows and
//! pending operations (E7.1, E7.2), stabilization rules (E6, ED-A015), content invariants (E6) and active rule
//! instances (E4.2, ED-A010).
//!
//! Content says what may exist and what must hold; it is not a program (AGENTS.md rule 3):
//! - a **collection definition** (content `collections`) says what a collection may hold and how it may change: its
//!   kind (`set`, `sequence`, `multiset`, `keyed`), its membership types, capacity, exclusivity, who reads it in full
//!   and what everyone else sees, the mutations it permits, whether entering it renews a record's incarnation (E3.3)
//!   and the random stream a shuffle draws from;
//! - a **procedure definition** (content `procedures`) says which operations each step of a procedure permits, at what
//!   cost and with what disposition when cancelled, how choices are collected (`sequential` with priority and passes,
//!   or `simultaneous` declarations revealed together), in what order pending operations resolve (`lifo`, `fifo`,
//!   `priority`, `selected`) and its deadline or work limit;
//! - a **stabilization rule** (content `stabilization`) says which boundary it is evaluated at, the condition on an
//!   entity of a type, the effects it requires (the same effect templates as rules), its group and how many rounds it
//!   may take before the unit is aborted;
//! - an **invariant** (content `invariants`) says a condition that must hold at every commitment boundary.
//!
//! What exists at run time is state, changed only by the commands of this module through the transaction manager
//! (ED-A004): collection instances, procedure windows, pending operations and active rule instances live in the
//! world's record collections (`collections`, `windows`, `pending_ops`, `active_rules`), so they are hashed,
//! checkpointed, restored and replayed with everything else (E12.3). A world whose content declares none of them
//! runs as before: every section is optional.

use crate::ext::{ActiveRule, ActiveRuleKind, CombineOp, PrecedenceGroup};
use crate::ops::Pending;
use crate::rules::{parse_effects, Code, Content, Effect};
use crate::state::{bad, unknown, State};
use nexus::message::req_str;
use nexus::{ErrorCode, Event, NexusError, Observer, QualifiedId, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The observer policy every observer holds.
const PUBLIC: &str = nexus::provider::PUBLIC_POLICY;

/// The record collections this module keeps.
pub const COLLECTIONS: &str = "collections";
pub const WINDOWS: &str = "windows";
pub const PENDING: &str = "pending_ops";
pub const ACTIVE_RULES: &str = "active_rules";
pub const INCARNATIONS: &str = "incarnations";

/// The mutations a collection definition may permit (E3.2).
pub const MUTATIONS: [&str; 6] = ["insert", "remove", "move", "swap", "reorder", "shuffle"];

/// The commands that open, change and close procedure windows: the operations a procedure boundary
/// ([`crate::World::resolve_boundary`]) accepts (E7.2: "A profile shall declare its permitted boundary types").
pub const BOUNDARY_COMMANDS: &[&str] =
    &["core:open_window", "core:submit_operation", "core:pass_window", "core:cancel_operation", "core:resolve_operation", "core:close_window"];

/// Whether `t` is one of this module's commands.
pub fn is_command(t: &str) -> bool {
    crate::schema::GENERAL_COMMANDS.iter().any(|c| c.command == t)
}

fn precondition(m: String) -> NexusError {
    NexusError::new(ErrorCode::PreconditionFailed, m)
}

fn transition(m: String) -> NexusError {
    NexusError::new(ErrorCode::InvalidTransition, m)
}

pub(crate) fn only(v: &Value, form: &str, allowed: &[&str]) -> Result<()> {
    let m = v.as_map().ok_or_else(|| bad(&format!("{form} must be an object")))?;
    if let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(&format!("{form}: unknown field {k:?} (a {form} holds {})", allowed.join(", "))));
    }
    Ok(())
}

fn opt_str(v: &Value, k: &str) -> Result<Option<String>> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) if !s.is_empty() => Ok(Some(s.to_string())),
        _ => Err(bad(&format!("{k} must be a non-empty string"))),
    }
}

fn opt_int(v: &Value, k: &str) -> Result<Option<i64>> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(i)) => Ok(Some(*i)),
        _ => Err(bad(&format!("{k} must be an integer"))),
    }
}

fn opt_bool(v: &Value, k: &str) -> Result<Option<bool>> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err(bad(&format!("{k} must be a boolean"))),
    }
}

fn str_list(v: &Value, k: &str) -> Result<Vec<String>> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::List(l)) => l.iter().map(|x| x.as_str().filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| bad(&format!("{k} must hold non-empty strings")))).collect(),
        _ => Err(bad(&format!("{k} must be a list of strings"))),
    }
}

fn strs(l: &[String]) -> Value {
    Value::List(l.iter().map(|s| s.as_str().into()).collect())
}

fn list_of(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

// ============================================================================ definitions

/// How a collection orders and counts what it holds (E3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    /// Unique members in canonical (identifier) order.
    Set,
    /// Unique members in the order they were put there; the order is state.
    Sequence,
    /// Members that may repeat, bounded by a capacity, in canonical order.
    Multiset,
    /// Unique members under unique keys, in key order.
    Keyed,
}

impl CollectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CollectionKind::Set => "set",
            CollectionKind::Sequence => "sequence",
            CollectionKind::Multiset => "multiset",
            CollectionKind::Keyed => "keyed",
        }
    }

    pub fn parse(s: &str) -> Option<CollectionKind> {
        [CollectionKind::Set, CollectionKind::Sequence, CollectionKind::Multiset, CollectionKind::Keyed].into_iter().find(|k| k.as_str() == s)
    }

    fn unique(self) -> bool {
        self != CollectionKind::Multiset
    }
}

/// A collection definition (E3.2: "A collection definition shall specify membership types, capacity, uniqueness,
/// order semantics, visibility, and permitted mutations."). Uniqueness and order follow from the kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionDefinition {
    pub id: String,
    pub kind: CollectionKind,
    /// The entity types a member may have; empty admits any entity.
    pub members: Vec<String>,
    pub capacity: Option<i64>,
    /// A record in an exclusive collection is in no other exclusive collection: it reaches another by a move, which
    /// removes and inserts it atomically.
    pub exclusive: bool,
    /// The observer policy whose holders read an instance in full (its members and their order) and its events.
    /// `None`: everyone does.
    pub visibility: Option<String>,
    /// What an observer without that policy sees: `none` (not even that the instance exists), `size`, or `members`
    /// (who is in it, in canonical order, never the concealed order).
    pub others: String,
    pub mutations: BTreeSet<String>,
    /// Entering an instance renews the record's incarnation (E3.3): a reference to the incarnation it had no
    /// longer resolves.
    pub renew_incarnation: bool,
    /// The designated random stream of a shuffle; by default `collection:<instance id>`.
    pub stream: Option<String>,
    pub raw: Value,
}

impl CollectionDefinition {
    pub fn parse(v: &Value) -> Result<CollectionDefinition> {
        only(v, "collection definition", &["id", "kind", "members", "capacity", "exclusive", "visibility", "others", "mutations", "renew_incarnation", "stream"])?;
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let at = |e: NexusError| NexusError::new(e.code, format!("collection {id}: {}", e.message));
        let kind_name = req_str(v, "kind").map_err(at)?;
        let kind = CollectionKind::parse(&kind_name).ok_or_else(|| at(bad(&format!("kind is set, sequence, multiset or keyed, not {kind_name:?}"))))?;
        let capacity = opt_int(v, "capacity").map_err(at)?;
        if capacity.is_some_and(|c| c <= 0) {
            return Err(at(bad("capacity must be a positive integer")));
        }
        if kind == CollectionKind::Multiset && capacity.is_none() {
            return Err(at(bad("a multiset is bounded: it declares a capacity")));
        }
        let visibility = opt_str(v, "visibility").map_err(at)?;
        let others = opt_str(v, "others").map_err(at)?.unwrap_or_else(|| "none".into());
        if !matches!(others.as_str(), "none" | "size" | "members") {
            return Err(at(bad(&format!("others is none, size or members, not {others:?}"))));
        }
        // Left out, a definition permits every mutation its kind can have: a sequence all six, a collection in
        // canonical order insertion, removal and movement.
        let mutations: BTreeSet<String> = match v.get("mutations") {
            None if kind == CollectionKind::Sequence => MUTATIONS.iter().map(|m| m.to_string()).collect(),
            None => ["insert", "remove", "move"].iter().map(|m| m.to_string()).collect(),
            Some(_) => str_list(v, "mutations").map_err(at)?.into_iter().collect(),
        };
        if let Some(m) = mutations.iter().find(|m| !MUTATIONS.contains(&m.as_str())) {
            return Err(at(bad(&format!("unknown mutation {m:?} (one of {})", MUTATIONS.join(", ")))));
        }
        if matches!(kind, CollectionKind::Set | CollectionKind::Multiset | CollectionKind::Keyed) {
            if let Some(m) = mutations.iter().find(|m| matches!(m.as_str(), "swap" | "reorder" | "shuffle")) {
                return Err(at(bad(&format!("a {} keeps a canonical order, so it cannot permit {m}", kind.as_str()))));
            }
        }
        Ok(CollectionDefinition {
            kind,
            members: str_list(v, "members").map_err(at)?,
            capacity,
            exclusive: opt_bool(v, "exclusive").map_err(at)?.unwrap_or(false),
            visibility,
            others,
            mutations,
            renew_incarnation: opt_bool(v, "renew_incarnation").map_err(at)?.unwrap_or(false),
            stream: opt_str(v, "stream").map_err(at)?,
            raw: v.clone(),
            id,
        })
    }

    /// The policy of an instance's events and full reads.
    pub fn policy(&self) -> &str {
        self.visibility.as_deref().unwrap_or(PUBLIC)
    }
}

/// How a procedure collects choices (E7.2: "A window may collect sequential choices, simultaneous declarations, or
/// pass acknowledgments.").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// One actor has priority at a time; it submits or passes, and priority moves on with a pass. When every eligible
    /// actor has passed in succession, the next pending operation resolves, or the step advances when none waits.
    Sequential,
    /// Every eligible actor declares once (or passes), concealed from the others until all have; then the
    /// declarations are revealed and resolve in the procedure's order, and the step advances.
    Simultaneous,
}

/// In which order pending operations resolve (E7.1: "Support FIFO, LIFO, priority, and explicitly selected
/// pending-operation ordering.").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingOrder {
    Fifo,
    Lifo,
    /// Highest `priority` first, then the order of submission.
    Priority,
    /// An eligible actor names the operation to resolve (`core:resolve_operation`) once every actor has passed.
    Selected,
}

impl PendingOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            PendingOrder::Fifo => "fifo",
            PendingOrder::Lifo => "lifo",
            PendingOrder::Priority => "priority",
            PendingOrder::Selected => "selected",
        }
    }
}

/// What happens to a paid cost when a pending operation is cancelled or expires (E5.2: "Costs that were legally paid at
/// an earlier committed initiation boundary shall not be refunded automatically if later resolution fails. Use the
/// domain cancellation or refund policy.").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Keep,
    Refund,
}

/// How a pending operation's cost is taken (E5.2 stage 4: "Compute modified costs and reserve or pay them according
/// to domain policy."; E7.1: "cost and reservation disposition"; E7.4: "commit a pending-operation record and its
/// required resources"):
/// - `Pay` (the default): paid from the submitter's account when the operation is accepted; on cancellation or expiry
///   it is kept or refunded as the class's [`Disposition`] says.
/// - `Reserve`: reserved in the submitter's account when the operation is accepted (its balance is unchanged and its
///   available quantity falls), settled when the operation completes (the reservation is consumed, spec 12.2: "A
///   settlement shall consume the associated reservation."), and released when it is cancelled, expires or fails
///   (spec 12.2: "Release unused reservations on cancellation or expiry."; 15.4: "Release unused reservations.").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostPolicy {
    Pay,
    Reserve,
}

/// An operation a procedure step permits: the content action or command it runs when it resolves, its cost (after
/// the active cost modifiers, paid or reserved from the submitter's account when it is accepted: `cost_policy`),
/// what happens to a paid cost on cancellation, and a condition revalidated at resolution.
#[derive(Clone, Debug)]
pub struct OperationClass {
    pub action: String,
    pub cost: Vec<(String, i64)>,
    pub cost_policy: CostPolicy,
    pub on_cancel: Disposition,
    pub resume_condition: Option<Code>,
}

#[derive(Clone, Debug)]
pub struct ProcedureStep {
    pub id: String,
    pub operations: Vec<OperationClass>,
}

/// A procedure definition (E7.2: "procedure ID, instance ID, phase or step, eligible actors, permitted operation
/// classes, selection policy, deadline or work limit, and transition rules"). The instance, its eligible actors and
/// its step are the window's; the transition rules are the steps in order: a step advances to the next when nothing
/// is pending and every eligible actor has passed, and the window closes after the last.
#[derive(Clone, Debug)]
pub struct ProcedureDefinition {
    pub id: String,
    pub steps: Vec<ProcedureStep>,
    pub selection: Selection,
    pub order: PendingOrder,
    /// A submission clears the passes (the others must pass again before anything resolves).
    pub reset_passes_on_submit: bool,
    /// At most this many operations resolve in one window; the window closes when they have.
    pub work_limit: Option<i64>,
    /// A window expires this many ticks after it opens, unless its opening names a deadline.
    pub deadline_ticks: Option<i64>,
    pub raw: Value,
}

impl ProcedureDefinition {
    pub fn parse(v: &Value) -> Result<ProcedureDefinition> {
        only(v, "procedure", &["id", "steps", "selection", "order", "reset_passes_on_submit", "work_limit", "deadline_ticks"])?;
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let at = |e: NexusError| NexusError::new(e.code, format!("procedure {id}: {}", e.message));
        let selection = match opt_str(v, "selection").map_err(at)?.as_deref() {
            None | Some("sequential") => Selection::Sequential,
            Some("simultaneous") => Selection::Simultaneous,
            Some(o) => return Err(at(bad(&format!("selection is sequential or simultaneous, not {o:?}")))),
        };
        let order = match opt_str(v, "order").map_err(at)?.as_deref() {
            None | Some("lifo") => PendingOrder::Lifo,
            Some("fifo") => PendingOrder::Fifo,
            Some("priority") => PendingOrder::Priority,
            Some("selected") => PendingOrder::Selected,
            Some(o) => return Err(at(bad(&format!("order is lifo, fifo, priority or selected, not {o:?}")))),
        };
        let steps_v = v.get("steps").and_then(Value::as_list).filter(|l| !l.is_empty()).ok_or_else(|| at(bad("steps must be a non-empty list")))?;
        let mut steps: Vec<ProcedureStep> = Vec::new();
        for sv in steps_v {
            only(sv, "procedure step", &["id", "operations"]).map_err(at)?;
            let sid = req_str(sv, "id").map_err(at)?;
            if steps.iter().any(|s| s.id == sid) {
                return Err(at(bad(&format!("step {sid} is declared twice"))));
            }
            let mut operations: Vec<OperationClass> = Vec::new();
            for ov in sv.get("operations").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
                only(ov, "operation class", &["action", "cost", "cost_policy", "on_cancel", "resume_condition"]).map_err(at)?;
                let action = req_str(ov, "action").map_err(at)?;
                if operations.iter().any(|o| o.action == action) {
                    return Err(at(bad(&format!("step {sid} permits {action} twice"))));
                }
                let mut cost = Vec::new();
                for c in ov.get("cost").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
                    only(c, "cost", &["resource", "quantity"]).map_err(at)?;
                    let q = opt_int(c, "quantity").map_err(at)?.filter(|q| *q > 0).ok_or_else(|| at(bad("a cost quantity is a positive integer")))?;
                    cost.push((req_str(c, "resource").map_err(at)?, q));
                }
                let on_cancel = match opt_str(ov, "on_cancel").map_err(at)?.as_deref() {
                    None | Some("keep") => Disposition::Keep,
                    Some("refund") => Disposition::Refund,
                    Some(o) => return Err(at(bad(&format!("on_cancel is keep or refund, not {o:?}")))),
                };
                let cost_policy = match opt_str(ov, "cost_policy").map_err(at)?.as_deref() {
                    None | Some("pay") => CostPolicy::Pay,
                    Some("reserve") => CostPolicy::Reserve,
                    Some(o) => return Err(at(bad(&format!("cost_policy is pay or reserve, not {o:?}")))),
                };
                if cost_policy == CostPolicy::Reserve && ov.get("on_cancel").is_some() {
                    return Err(at(bad(&format!("{action} reserves its cost, which is released when it is cancelled or expires (spec 12.2): on_cancel applies to a paid cost"))));
                }
                let resume_condition = ov.get("resume_condition").map(Code::parse).transpose().map_err(at)?;
                operations.push(OperationClass { action, cost, cost_policy, on_cancel, resume_condition });
            }
            steps.push(ProcedureStep { id: sid, operations });
        }
        let positive = |k: &str| -> Result<Option<i64>> {
            match opt_int(v, k).map_err(at)? {
                Some(n) if n <= 0 => Err(at(bad(&format!("{k} must be a positive integer")))),
                o => Ok(o),
            }
        };
        Ok(ProcedureDefinition {
            steps,
            selection,
            order,
            reset_passes_on_submit: opt_bool(v, "reset_passes_on_submit").map_err(at)?.unwrap_or(true),
            work_limit: positive("work_limit")?,
            deadline_ticks: positive("deadline_ticks")?,
            raw: v.clone(),
            id,
        })
    }

    pub fn step(&self, id: &str) -> Option<&ProcedureStep> {
        self.steps.iter().find(|s| s.id == id)
    }
}

/// The boundary a stabilization rule is evaluated at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    /// The end of each tick's resolution and reactions (phase 8).
    Tick,
    /// After each procedure boundary and each pending operation it resolves.
    Procedure,
    Both,
}

impl Boundary {
    pub fn applies_at(self, at: Boundary) -> bool {
        self == Boundary::Both || self == at
    }
}

/// A stabilization rule (ED-A015: "A stabilization rule shall specify its evaluation boundary, condition, effects,
/// priority or simultaneous group, and termination policy."). The condition is evaluated for each active entity of
/// `entity_type`, bound as the event field `entity`; the effects are the rule effect templates, evaluated with the same
/// binding. Rules of one group are evaluated from one snapshot and their effects applied together; then every
/// condition is evaluated again, from the lowest group, until none applies. The termination policy: a rule that
/// applies in more than `max_iterations` rounds of one boundary aborts the unit (the tick or the procedure boundary),
/// so no invalid final state is published.
#[derive(Clone, Debug)]
pub struct StabilizationRule {
    pub id: String,
    pub boundary: Boundary,
    pub group: i64,
    pub entity_type: String,
    pub condition: Code,
    pub effects: Vec<Effect>,
    pub max_iterations: i64,
    /// Set when the content is compiled: the attributes the condition reads of the binding entity, when nothing
    /// else it reads can change between rounds without a write the watcher sees. None -- the safe fallback -- when
    /// it reads anything else: another entity's attribute, a record, a belief, a balance, a dimension, a derived
    /// value, a query, the tick, or a draw. A fallback rule is evaluated for every subject of its type each
    /// round, as stabilization always was; a watched rule only for the subjects whose cells changed.
    pub watches: Option<Vec<String>>,
    pub raw: Value,
}

impl StabilizationRule {
    pub fn parse(v: &Value) -> Result<StabilizationRule> {
        only(v, "stabilization rule", &["id", "boundary", "group", "entity_type", "condition", "effects", "max_iterations", "on_limit"])?;
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let at = |e: NexusError| NexusError::new(e.code, format!("stabilization {id}: {}", e.message));
        let boundary = match opt_str(v, "boundary").map_err(at)?.as_deref() {
            None | Some("both") => Boundary::Both,
            Some("tick") => Boundary::Tick,
            Some("procedure") => Boundary::Procedure,
            Some(o) => return Err(at(bad(&format!("boundary is tick, procedure or both, not {o:?}")))),
        };
        match opt_str(v, "on_limit").map_err(at)?.as_deref() {
            None | Some("abort") => {}
            Some(o) => return Err(at(NexusError::new(ErrorCode::MissingCapability, format!("on_limit {o:?} is not supported: a stabilization limit aborts the unit")))),
        }
        let effects = parse_effects(v.get("effects").and_then(Value::as_list).filter(|l| !l.is_empty()).ok_or_else(|| at(bad("effects must be a non-empty list")))?).map_err(at)?;
        let max_iterations = opt_int(v, "max_iterations").map_err(at)?.unwrap_or(8);
        if max_iterations <= 0 {
            return Err(at(bad("max_iterations must be a positive integer")));
        }
        Ok(StabilizationRule {
            boundary,
            group: opt_int(v, "group").map_err(at)?.unwrap_or(0),
            entity_type: req_str(v, "entity_type").map_err(at)?,
            condition: Code::parse(v.get("condition").ok_or_else(|| at(bad("condition is required")))?).map_err(at)?,
            effects,
            max_iterations,
            watches: None,
            raw: v.clone(),
            id,
        })
    }
}

/// A content invariant: a condition that holds at every commitment boundary (E6: "Storage invariants must hold at
/// every commitment boundary."), for each active entity of `entity_type` (bound as the event field `entity`) or, with
/// no type, once. A transaction that would break it is refused and leaves the state as it was.
#[derive(Clone, Debug)]
pub struct InvariantDef {
    pub id: String,
    pub entity_type: Option<String>,
    pub condition: Code,
    pub raw: Value,
}

impl InvariantDef {
    pub fn parse(v: &Value) -> Result<InvariantDef> {
        only(v, "invariant", &["id", "entity_type", "condition"])?;
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let at = |e: NexusError| NexusError::new(e.code, format!("invariant {id}: {}", e.message));
        Ok(InvariantDef {
            entity_type: opt_str(v, "entity_type").map_err(at)?,
            condition: Code::parse(v.get("condition").ok_or_else(|| at(bad("condition is required")))?).map_err(at)?,
            raw: v.clone(),
            id,
        })
    }
}

/// Checks what the general sections of `content` refer to (E12.2: "Validate reference types, authority, rule
/// dependencies, lifecycle transitions, procedure gates, operation bounds, and visibility before loading a pack."): an
/// operation a procedure permits is a content action or a command, and a cost names a declared resource.
pub fn validate(content: &Content) -> Result<()> {
    for p in &content.procedures {
        for s in &p.steps {
            for o in &s.operations {
                let known = content.action(&o.action).is_some() || crate::ops::COMMAND_TYPES.contains(&o.action.as_str()) || o.action == crate::ops::EMIT;
                if !known {
                    return Err(NexusError::new(ErrorCode::UnknownReference, format!("procedure {}: step {} permits {}, which is no content action or command", p.id, s.id, o.action)));
                }
                if let Some((r, _)) = o.cost.iter().find(|(r, _)| !content.resources.contains(r)) {
                    return Err(NexusError::new(ErrorCode::UnknownReference, format!("procedure {}: the cost of {} names {r}, which is no declared resource", p.id, o.action)));
                }
            }
        }
    }
    Ok(())
}

// ============================================================================ evaluation bindings

/// The event a stabilization rule, an invariant or a resume condition is evaluated against: its payload binds the
/// names the condition reads as event fields.
pub fn binding(tick: nexus::Tick, kind: &str, payload: Value, subjects: Vec<String>) -> Event {
    Event {
        event_id: format!("{kind}:binding"),
        source: "edict".into(),
        sequence: 0,
        tick,
        event_type: kind.into(),
        actor_id: None,
        subject_ids: subjects,
        payload,
        cause_event_ids: vec![],
        correlation_id: None,
        visibility: PUBLIC.into(),
        schema_version: 1,
    }
}

/// Every content invariant holds in `s`: `Err(INVALID_TRANSITION)` naming the first that does not, and for whom.
pub fn check_content_invariants(s: &mut State, content: &Content) -> Result<()> {
    for inv in &content.invariants {
        let subjects: Vec<Option<String>> = match &inv.entity_type {
            Some(t) => s.label(t).map_or(Vec::new(), |t| s.entities_of(t).into_iter().filter(|e| e.active).map(|e| Some(s.name(e.id).to_string())).collect()),
            None => vec![None],
        };
        for who in subjects {
            let ev = binding(s.tick, "invariant", who.as_deref().map_or(Value::Map(BTreeMap::new().into()), |w| Value::map([("entity", w.into())])), who.iter().cloned().collect());
            match inv.condition.eval(s, Some(&ev)) {
                Ok(Value::Bool(true)) => {}
                Ok(other) => {
                    return Err(transition(format!(
                        "invariant {} does not hold{} (it is {})",
                        inv.id,
                        who.as_deref().map_or(String::new(), |w| format!(" for {w}")),
                        if other == Value::Unknown { "unknown".to_string() } else { format!("{other:?}") }
                    )))
                }
                Err(e) => return Err(transition(format!("invariant {}: {}", inv.id, e.message))),
            }
        }
    }
    Ok(())
}

// ============================================================================ active rule instances (E4.2)

fn rule_kind(s: &str) -> Option<ActiveRuleKind> {
    Some(match s {
        "derived_modifier" => ActiveRuleKind::DerivedModifier,
        "cost_modifier" => ActiveRuleKind::CostModifier,
        "restriction" => ActiveRuleKind::Restriction,
        "replacement" => ActiveRuleKind::Replacement,
        "prevention" => ActiveRuleKind::Prevention,
        "stabilization" => ActiveRuleKind::Stabilization,
        _ => return None,
    })
}

fn precedence(s: &str) -> Option<PrecedenceGroup> {
    Some(match s {
        "base" => PrecedenceGroup::Base,
        "additive" => PrecedenceGroup::Additive,
        "multiplicative" => PrecedenceGroup::Multiplicative,
        "override" => PrecedenceGroup::Override,
        "clamp" => PrecedenceGroup::Clamp,
        _ => return None,
    })
}

fn combine(s: &str) -> Option<CombineOp> {
    Some(match s {
        "add" => CombineOp::Add,
        "multiply" => CombineOp::Multiply,
        "set" => CombineOp::Set,
        "min" => CombineOp::Min,
        "max" => CombineOp::Max,
        _ => return None,
    })
}

/// The active rule instance a `core:activate_rule` names.
pub fn active_rule_of(p: &Value) -> Result<ActiveRule> {
    let id = req_str(p, "id")?;
    let kind_name = req_str(p, "kind")?;
    let kind = rule_kind(&kind_name).ok_or_else(|| bad(&format!("rule kind {kind_name:?} is none of derived_modifier, cost_modifier, restriction, replacement, prevention, stabilization")))?;
    let prec_name = opt_str(p, "precedence")?.unwrap_or_else(|| "additive".into());
    let comb_name = opt_str(p, "combine")?.unwrap_or_else(|| "add".into());
    let max = opt_int(p, "max_applications")?.unwrap_or(1);
    if max <= 0 {
        return Err(bad("max_applications must be a positive integer"));
    }
    Ok(ActiveRule {
        id,
        kind,
        source_entity: opt_str(p, "source")?,
        target_entity: opt_str(p, "target")?,
        field: opt_str(p, "field")?.unwrap_or_default(),
        precedence: precedence(&prec_name).ok_or_else(|| bad(&format!("precedence {prec_name:?} is none of base, additive, multiplicative, override, clamp")))?,
        combine: combine(&comb_name).ok_or_else(|| bad(&format!("combine {comb_name:?} is none of add, multiply, set, min, max")))?,
        value: opt_int(p, "value")?.unwrap_or(0),
        event_type: opt_str(p, "event_type")?,
        suppress: opt_bool(p, "suppress")?.unwrap_or(false),
        max_applications_per_proposal: max as u32,
        depends_on: str_list(p, "depends_on")?,
    })
}

/// The active rule instances of a world, in the order they were activated.
pub fn active_rules(s: &State) -> Vec<ActiveRule> {
    let mut out: Vec<(i64, ActiveRule)> = s
        .recs(ACTIVE_RULES)
        .filter(|(_, r)| r.get("active") == Some(&Value::Bool(true)))
        .filter_map(|(_, r)| Some((r.get("sequence").and_then(Value::as_int).unwrap_or(0), active_rule_of(r.get("definition")?).ok()?)))
        .collect();
    out.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    out.into_iter().map(|(_, r)| r).collect()
}

// ============================================================================ commands

fn collection_def<'a>(content: &'a Content, id: &str) -> Result<&'a CollectionDefinition> {
    content.collection_defs.iter().find(|d| d.id == id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{id} is no collection definition")))
}

fn procedure_def<'a>(content: &'a Content, id: &str) -> Result<&'a ProcedureDefinition> {
    content.procedures.iter().find(|d| d.id == id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{id} is no procedure definition")))
}

/// A collection instance: its record and its definition.
fn instance<'a>(s: &State, content: &'a Content, id: &str) -> Result<(Value, &'a CollectionDefinition)> {
    let rec = s.rec(COLLECTIONS, id).cloned().ok_or_else(|| unknown(id))?;
    let def = collection_def(content, text(&rec, "definition"))?;
    Ok((rec, def))
}

fn permits(def: &CollectionDefinition, id: &str, mutation: &str) -> Result<()> {
    if def.mutations.contains(mutation) {
        Ok(())
    } else {
        Err(NexusError::new(ErrorCode::NotAuthorised, format!("{id} ({}) does not permit {mutation}", def.id)))
    }
}

fn ev(t: &str, subjects: Vec<String>, payload: Value, visibility: &str) -> Pending {
    Pending { event_type: t.into(), subjects, payload, visibility: visibility.into() }
}

fn renew(s: &mut State, item: &str, collection: &str, policy: &str) -> Pending {
    let next = crate::ext::incarnation_of(s, item) as i64 + 1;
    if s.rec(INCARNATIONS, item).is_some() {
        s.update(INCARNATIONS, item, vec![("incarnation", next.into())]);
    } else {
        s.put_new(INCARNATIONS, item, "incarnation", vec![("incarnation", next.into())]);
    }
    ev("incarnation.renewed", vec![item.to_string()], Value::map([("item", item.into()), ("incarnation", next.into()), ("collection", collection.into())]), policy)
}

/// The exclusive collection instance that holds `item`, other than `except`.
fn exclusive_home(s: &State, content: &Content, item: &str, except: &str) -> Option<String> {
    // The instances are read by their cells -- the items list, the definition -- not as whole records: what a
    // move command pays follows the instances, not the collection table's size.
    let table = s.table_of(COLLECTIONS)?;
    let (items, definition) = (table.schema().col("items")?, table.schema().col("definition")?);
    table
        .rows()
        .filter(|r| r.text() != except && matches!(r.cell(items), nexus::Cell::Data(v) if v.as_list().is_some_and(|l| l.iter().any(|x| x.as_str() == Some(item)))))
        .find(|r| match r.cell(definition) {
            nexus::Cell::Data(v) => v.as_str().and_then(|d| collection_def(content, d).ok()).is_some_and(|d| d.exclusive),
            _ => false,
        })
        .map(|r| r.text().to_string())
}

/// Checks that `item` may enter an instance of `def` holding `items`, and returns where it goes.
fn check_entry(s: &State, content: &Content, coll: &str, def: &CollectionDefinition, rec: &Value, item: &str, position: Option<i64>, key: Option<&str>, moving_from: Option<&str>) -> Result<usize> {
    let etype = s.name(s.entity(item).ok_or_else(|| unknown(item))?.etype).to_string();
    if !def.members.is_empty() && !def.members.contains(&etype) {
        return Err(precondition(format!("{item} is a {}; {coll} ({}) holds {}", etype, def.id, def.members.join(", "))));
    }
    let items = list_of(rec, "items");
    if let Some(cap) = def.capacity {
        if items.len() as i64 >= cap {
            return Err(precondition(format!("{coll} is at its capacity of {cap}")));
        }
    }
    if def.kind.unique() && items.iter().any(|x| x == item) {
        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{item} is already in {coll}")));
    }
    if def.exclusive {
        if let Some(home) = exclusive_home(s, content, item, coll).filter(|h| Some(h.as_str()) != moving_from) {
            return Err(precondition(format!("{item} is in the exclusive collection {home}: move it with core:collection_move")));
        }
    }
    match def.kind {
        CollectionKind::Keyed => {
            let key = key.ok_or_else(|| bad(&format!("{coll} is keyed: an entry names its key")))?;
            if rec.get("keys").and_then(|k| k.get(key)).is_some() {
                return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{coll} already has the key {key}")));
            }
            Ok(0)
        }
        CollectionKind::Sequence => match position {
            None => Ok(items.len()),
            Some(p) if p >= 0 && p as usize <= items.len() => Ok(p as usize),
            Some(p) => Err(precondition(format!("position {p} is outside {coll}, which holds {}", items.len()))),
        },
        _ => {
            if position.is_some() {
                return Err(bad(&format!("{coll} is a {}: its order is canonical, so an entry names no position", def.kind.as_str())));
            }
            Ok(0)
        }
    }
}

/// Puts `item` into an instance whose entry was checked: returns the new items (and keys).
fn entered(def: &CollectionDefinition, rec: &Value, item: &str, at: usize, key: Option<&str>) -> (Vec<String>, BTreeMap<nexus::Text, Value>) {
    let mut items = list_of(rec, "items");
    let mut keys = rec.get("keys").and_then(Value::as_map).cloned().unwrap_or_default();
    match def.kind {
        CollectionKind::Sequence => items.insert(at, item.to_string()),
        CollectionKind::Keyed => {
            keys.insert(key.unwrap_or_default().into(), item.into());
            items = keys.values().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
        _ => {
            items.push(item.to_string());
            items.sort();
        }
    }
    (items, keys)
}

fn left(def: &CollectionDefinition, rec: &Value, item: &str) -> Option<(Vec<String>, BTreeMap<nexus::Text, Value>, usize)> {
    let mut items = list_of(rec, "items");
    let at = items.iter().position(|x| x == item)?;
    items.remove(at);
    let mut keys = rec.get("keys").and_then(Value::as_map).cloned().unwrap_or_default();
    if def.kind == CollectionKind::Keyed {
        keys.retain(|_, v| v.as_str() != Some(item));
    }
    Some((items, keys, at))
}

fn write_items(s: &mut State, coll: &str, items: Vec<String>, keys: BTreeMap<nexus::Text, Value>) {
    let mut fields = vec![("items", Value::List(items.into_iter().map(Value::from).collect()))];
    if !keys.is_empty() || s.rec(COLLECTIONS, coll).and_then(|r| r.get("keys")).is_some() {
        fields.push(("keys", Value::Map(keys.into())));
    }
    s.update(COLLECTIONS, coll, fields);
}

fn size_of(s: &State, coll: &str) -> i64 {
    s.rec(COLLECTIONS, coll).map_or(0, |r| list_of(r, "items").len() as i64)
}

/// Checks a command's parameters for shape (spec 21.1: reject commands with invalid schemas at admission).
pub fn check(cmd: &str, p: &Value) -> Result<()> {
    if !matches!(p, Value::Map(_)) {
        return Err(bad("parameters must be an object"));
    }
    let spec = crate::schema::command(cmd).ok_or_else(|| bad(&format!("unknown command type {cmd:?}")))?;
    for param in spec.params {
        let v = p.get(param.name);
        if param.required && matches!(v, None | Some(Value::Null)) {
            return Err(bad(&format!("parameter {:?} is required", param.name)));
        }
        let Some(v) = v.filter(|v| !matches!(v, Value::Null)) else { continue };
        let ok = match param.kind {
            "integer" => matches!(v, Value::Int(_)),
            "bool" => matches!(v, Value::Bool(_)),
            "string_list" => v.as_list().is_some_and(|l| l.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty()))),
            "value" => true,
            _ => v.as_str().is_some_and(|s| !s.is_empty()),
        };
        if !ok {
            return Err(bad(&format!("parameter {:?} must be a {}", param.name, param.kind)));
        }
    }
    if cmd == "core:activate_rule" {
        active_rule_of(p)?;
    }
    Ok(())
}

/// Applies one command of this module to `s` inside a transaction. Each command validates before it writes; the
/// transaction manager restores the state if a later operation of the same transaction fails.
pub fn apply(s: &mut State, content: &Content, cmd: &str, p: &Value) -> Result<Vec<Pending>> {
    check(cmd, p)?;
    let req = |k: &str| req_str(p, k);
    match cmd {
        "core:create_collection" => {
            let id = req("id")?;
            QualifiedId::parse(&id)?;
            if s.rec(COLLECTIONS, &id).is_some() {
                return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{id} already exists")));
            }
            let def = collection_def(content, &req("definition")?)?;
            let owner = opt_str(p, "owner")?;
            if let Some(o) = &owner {
                s.entity(o).ok_or_else(|| unknown(o))?;
            }
            s.put_new(COLLECTIONS, &id, "collection", vec![("definition", def.id.as_str().into()), ("owner", owner.as_deref().map_or(Value::Null, Value::from)), ("items", Value::List(vec![]))]);
            let items = str_list(p, "items")?;
            let keys = str_list(p, "keys")?;
            if def.kind == CollectionKind::Keyed && keys.len() != items.len() {
                return Err(bad(&format!("{id} is keyed: keys names one key for each item")));
            }
            for (i, item) in items.iter().enumerate() {
                let rec = s.rec(COLLECTIONS, &id).cloned().unwrap();
                let key = keys.get(i).map(String::as_str);
                let at = check_entry(s, content, &id, def, &rec, item, None, key, None)?;
                let (items, keys) = entered(def, &rec, item, at, key);
                write_items(s, &id, items, keys);
            }
            let size = size_of(s, &id);
            Ok(vec![ev(
                "collection.created",
                vec![id.clone()],
                Value::map([("id", id.as_str().into()), ("definition", def.id.as_str().into()), ("owner", owner.map_or(Value::Null, Value::from)), ("size", size.into())]),
                def.policy(),
            )])
        }
        "core:collection_insert" => {
            let coll = req("collection")?;
            let (rec, def) = instance(s, content, &coll)?;
            permits(def, &coll, "insert")?;
            let item = req("item")?;
            let key = opt_str(p, "key")?;
            let at = check_entry(s, content, &coll, def, &rec, &item, opt_int(p, "position")?, key.as_deref(), None)?;
            let (items, keys) = entered(def, &rec, &item, at, key.as_deref());
            let position = items.iter().position(|x| x == &item).unwrap_or(at) as i64;
            write_items(s, &coll, items, keys);
            let mut out = vec![ev(
                "collection.inserted",
                vec![coll.clone(), item.clone()],
                Value::map([("collection", coll.as_str().into()), ("item", item.as_str().into()), ("position", position.into()), ("key", key.map_or(Value::Null, Value::from)), ("size", size_of(s, &coll).into())]),
                def.policy(),
            )];
            if def.renew_incarnation {
                out.push(renew(s, &item, &coll, def.policy()));
            }
            Ok(out)
        }
        "core:collection_remove" => {
            let coll = req("collection")?;
            let (rec, def) = instance(s, content, &coll)?;
            permits(def, &coll, "remove")?;
            let item = req("item")?;
            let (items, keys, _) = left(def, &rec, &item).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{item} is not in {coll}")))?;
            write_items(s, &coll, items, keys);
            Ok(vec![ev(
                "collection.removed",
                vec![coll.clone(), item.clone()],
                Value::map([("collection", coll.as_str().into()), ("item", item.as_str().into()), ("size", size_of(s, &coll).into())]),
                def.policy(),
            )])
        }
        "core:collection_move" => {
            // E3.2: "Moving a record between exclusive collections shall remove and insert it atomically."
            let (from, to, item) = (req("from")?, req("to")?, req("item")?);
            if from == to {
                return Err(bad("a move names two collections; reorder one with core:collection_reorder"));
            }
            let (from_rec, from_def) = instance(s, content, &from)?;
            let (to_rec, to_def) = instance(s, content, &to)?;
            permits(from_def, &from, "move")?;
            permits(to_def, &to, "move")?;
            let (rest, rest_keys, _) = left(from_def, &from_rec, &item).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{item} is not in {from}")))?;
            let key = opt_str(p, "key")?;
            let at = check_entry(s, content, &to, to_def, &to_rec, &item, opt_int(p, "position")?, key.as_deref(), Some(&from))?;
            let (items, keys) = entered(to_def, &to_rec, &item, at, key.as_deref());
            let position = items.iter().position(|x| x == &item).unwrap_or(at) as i64;
            write_items(s, &from, rest, rest_keys);
            write_items(s, &to, items, keys);
            let mut out = vec![
                ev(
                    "collection.removed",
                    vec![from.clone(), item.clone()],
                    Value::map([("collection", from.as_str().into()), ("item", item.as_str().into()), ("size", size_of(s, &from).into())]),
                    from_def.policy(),
                ),
                ev(
                    "collection.inserted",
                    vec![to.clone(), item.clone()],
                    Value::map([("collection", to.as_str().into()), ("item", item.as_str().into()), ("position", position.into()), ("key", key.map_or(Value::Null, Value::from)), ("size", size_of(s, &to).into())]),
                    to_def.policy(),
                ),
            ];
            if to_def.renew_incarnation {
                out.push(renew(s, &item, &to, to_def.policy()));
            }
            Ok(out)
        }
        "core:collection_swap" | "core:collection_reorder" => {
            let coll = req("collection")?;
            let (rec, def) = instance(s, content, &coll)?;
            let mut items = list_of(&rec, "items");
            if cmd == "core:collection_swap" {
                permits(def, &coll, "swap")?;
                let (a, b) = (req("a")?, req("b")?);
                let ia = items.iter().position(|x| x == &a).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{a} is not in {coll}")))?;
                let ib = items.iter().position(|x| x == &b).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{b} is not in {coll}")))?;
                items.swap(ia, ib);
            } else {
                permits(def, &coll, "reorder")?;
                let order = str_list(p, "items")?;
                let (mut want, mut have) = (order.clone(), items.clone());
                want.sort();
                have.sort();
                if want != have {
                    return Err(precondition(format!("a reorder of {coll} names each of its members once")));
                }
                items = order;
            }
            write_items(s, &coll, items.clone(), BTreeMap::new());
            Ok(vec![ev("collection.reordered", vec![coll.clone()], Value::map([("collection", coll.as_str().into()), ("items", strs(&items))]), def.policy())])
        }
        "core:collection_shuffle" => {
            // E3.2: "A shuffle shall use a designated deterministic random stream."
            let coll = req("collection")?;
            let (rec, def) = instance(s, content, &coll)?;
            permits(def, &coll, "shuffle")?;
            let mut items = list_of(&rec, "items");
            let stream = def.stream.clone().unwrap_or_else(|| format!("collection:{coll}"));
            for i in (1..items.len()).rev() {
                let j = s.stream(&stream).below((i + 1) as u64) as usize;
                items.swap(i, j);
            }
            let n = items.len() as i64;
            write_items(s, &coll, items, BTreeMap::new());
            Ok(vec![ev("collection.shuffled", vec![coll.clone()], Value::map([("collection", coll.as_str().into()), ("stream", stream.as_str().into()), ("size", n.into())]), def.policy())])
        }
        "core:activate_rule" => {
            // ED-A010: "Activate and deactivate rule instances through validated effects. A rule instance shall not
            // acquire authority beyond its source and registered definition."
            let rule = active_rule_of(p)?;
            QualifiedId::parse(&rule.id)?;
            if s.rec(ACTIVE_RULES, &rule.id).is_some() {
                return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{} already exists", rule.id)));
            }
            for e in rule.source_entity.iter().chain(rule.target_entity.iter()) {
                s.entity(e).ok_or_else(|| unknown(e))?;
            }
            let mut all = active_rules(s);
            all.push(rule.clone());
            crate::ext::validate_derived_dependencies(&all)?;
            let sequence = s.recs(ACTIVE_RULES).count() as i64 + 1;
            s.put_new(ACTIVE_RULES, &rule.id, "active_rule", vec![("definition", p.clone()), ("active", true.into()), ("sequence", sequence.into())]);
            Ok(vec![ev("rule.activated", vec![rule.id.clone()], Value::map([("id", rule.id.as_str().into()), ("definition", p.clone())]), PUBLIC)])
        }
        "core:deactivate_rule" => {
            let id = req("id")?;
            let rec = s.rec(ACTIVE_RULES, &id).ok_or_else(|| unknown(&id))?;
            if rec.get("active") != Some(&Value::Bool(true)) {
                return Err(transition(format!("{id} is not active")));
            }
            s.update(ACTIVE_RULES, &id, vec![("active", false.into())]);
            Ok(vec![ev("rule.deactivated", vec![id.clone()], Value::map([("id", id.as_str().into())]), PUBLIC)])
        }
        "core:open_window" => {
            let id = req("id")?;
            QualifiedId::parse(&id)?;
            if s.rec(WINDOWS, &id).is_some() {
                return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{id} already exists")));
            }
            let proc_ = procedure_def(content, &req("procedure")?)?;
            let actors = str_list(p, "actors")?;
            if actors.is_empty() || actors.iter().collect::<BTreeSet<_>>().len() != actors.len() {
                return Err(bad("actors names each eligible actor once, at least one"));
            }
            let step = match opt_str(p, "step")? {
                Some(st) => proc_.step(&st).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("{} has no step {st}", proc_.id)))?.id.clone(),
                None => proc_.steps[0].id.clone(),
            };
            let deadline = match opt_int(p, "deadline_tick")? {
                Some(d) if d <= s.tick => return Err(precondition(format!("deadline tick {d} has passed (world at {})", s.tick))),
                Some(d) => Some(d),
                None => proc_.deadline_ticks.map(|n| s.tick + n),
            };
            s.put_new(
                WINDOWS,
                &id,
                "window",
                vec![
                    ("procedure", proc_.id.as_str().into()),
                    ("step", step.as_str().into()),
                    ("actors", strs(&actors)),
                    ("priority", 0.into()),
                    ("passes", Value::List(vec![])),
                    ("declared", Value::List(vec![])),
                    ("status", "open".into()),
                    ("opened_tick", s.tick.into()),
                    ("deadline_tick", deadline.map_or(Value::Null, Value::from)),
                    ("resolved", 0.into()),
                    ("selected", Value::Null),
                ],
            );
            Ok(vec![ev(
                "window.opened",
                vec![id.clone()],
                Value::map([("id", id.as_str().into()), ("procedure", proc_.id.as_str().into()), ("step", step.as_str().into()), ("actors", strs(&actors)), ("priority", actors[0].as_str().into())]),
                PUBLIC,
            )])
        }
        "core:submit_operation" => submit_operation(s, content, p),
        "core:pass_window" => {
            let (wid, actor) = (req("window")?, req("actor")?);
            let (w, proc_) = open_window(s, content, &wid)?;
            let actors = list_of(&w, "actors");
            if !actors.contains(&actor) {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} is not eligible in {wid}")));
            }
            let mut passes = list_of(&w, "passes");
            let mut fields = vec![];
            match proc_.selection {
                Selection::Sequential => {
                    let holder = priority_holder(&w);
                    if holder != actor {
                        return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} does not have priority in {wid}; {holder} has")));
                    }
                    let i = w.get("priority").and_then(Value::as_int).unwrap_or(0);
                    fields.push(("priority", ((i + 1) % actors.len() as i64).into()));
                }
                Selection::Simultaneous => {
                    if passes.contains(&actor) || list_of(&w, "declared").contains(&actor) {
                        return Err(transition(format!("{actor} has already declared or passed in {wid}")));
                    }
                }
            }
            if !passes.contains(&actor) {
                passes.push(actor.clone());
            }
            fields.push(("passes", strs(&passes)));
            s.update(WINDOWS, &wid, fields);
            Ok(vec![ev("window.passed", vec![wid.clone()], Value::map([("window", wid.as_str().into()), ("actor", actor.as_str().into()), ("passes", (passes.len() as i64).into())]), PUBLIC)])
        }
        "core:cancel_operation" => {
            let id = req("operation")?;
            let op = s.rec(PENDING, &id).cloned().ok_or_else(|| unknown(&id))?;
            let status = text(&op, "status").to_string();
            lifecycle(&id, &status, "cancelled")?;
            let mut out = dispose_cost(s, content, &op)?;
            s.update(PENDING, &id, vec![("status", "cancelled".into())]);
            out.push(ev(
                "operation.cancelled",
                vec![id.clone()],
                Value::map([("id", id.as_str().into()), ("window", text(&op, "window").into()), ("refunded", (!out.is_empty()).into())]),
                PUBLIC,
            ));
            Ok(out)
        }
        "core:resolve_operation" => {
            let (wid, id) = (req("window")?, req("operation")?);
            let (w, proc_) = open_window(s, content, &wid)?;
            if proc_.order != PendingOrder::Selected {
                return Err(transition(format!("{wid} resolves in {} order; an operation is selected only in selected order", proc_.order.as_str())));
            }
            if !all_passed(&w, proc_) {
                return Err(transition(format!("not every eligible actor of {wid} has passed")));
            }
            let op = s.rec(PENDING, &id).cloned().ok_or_else(|| unknown(&id))?;
            if text(&op, "window") != wid || text(&op, "status") != "waiting" {
                return Err(transition(format!("{id} is not waiting in {wid}")));
            }
            s.update(WINDOWS, &wid, vec![("selected", id.as_str().into())]);
            Ok(vec![ev("operation.selected", vec![id.clone()], Value::map([("id", id.as_str().into()), ("window", wid.as_str().into())]), PUBLIC)])
        }
        "core:close_window" => {
            let wid = req("window")?;
            open_window(s, content, &wid)?;
            close(s, content, &wid, "closed", opt_str(p, "reason")?.as_deref().unwrap_or("closed"))
        }
        other => Err(bad(&format!("unknown command type {other:?}"))),
    }
}

fn open_window<'a>(s: &State, content: &'a Content, wid: &str) -> Result<(Value, &'a ProcedureDefinition)> {
    let w = s.rec(WINDOWS, wid).cloned().ok_or_else(|| unknown(wid))?;
    if text(&w, "status") != "open" {
        return Err(transition(format!("{wid} is {}", text(&w, "status"))));
    }
    let proc_ = procedure_def(content, text(&w, "procedure"))?;
    Ok((w, proc_))
}

fn priority_holder(w: &Value) -> String {
    let actors = list_of(w, "actors");
    let i = w.get("priority").and_then(Value::as_int).unwrap_or(0).max(0) as usize;
    actors.get(i % actors.len().max(1)).cloned().unwrap_or_default()
}

/// Every eligible actor of a window has passed (sequential) or has declared or passed (simultaneous).
pub fn all_passed(w: &Value, proc_: &ProcedureDefinition) -> bool {
    let actors = list_of(w, "actors");
    let passes = list_of(w, "passes");
    let declared = list_of(w, "declared");
    match proc_.selection {
        Selection::Sequential => actors.iter().all(|a| passes.contains(a)),
        Selection::Simultaneous => actors.iter().all(|a| passes.contains(a) || declared.contains(a)),
    }
}

/// The pending-operation lifecycle of the reference procedure (E7.1: "A profile shall declare legal transitions and
/// terminal states."): `proposed` (a concealed declaration) and `waiting` (on the stack) are open; `resolving` lasts
/// the resolution's transaction; `completed`, `failed`, `cancelled` and `expired` are terminal. `accepted` and `ready`
/// are not entered by this procedure.
pub const LIFECYCLE: &[(&str, &[&str])] = &[
    ("proposed", &["waiting", "cancelled", "expired"]),
    ("waiting", &["resolving", "cancelled", "expired"]),
    ("resolving", &["completed", "failed"]),
    ("completed", &[]),
    ("failed", &[]),
    ("cancelled", &[]),
    ("expired", &[]),
];

/// Whether `from` may become `to`; `INVALID_TRANSITION` otherwise.
pub fn lifecycle(id: &str, from: &str, to: &str) -> Result<()> {
    if LIFECYCLE.iter().any(|(f, tos)| *f == from && tos.contains(&to)) {
        Ok(())
    } else {
        Err(transition(format!("{id} is {from}; it cannot become {to}")))
    }
}

/// Whether a pending operation's cost was reserved rather than paid ([`CostPolicy::Reserve`]).
fn reserves(op: &Value) -> bool {
    text(op, "cost_policy") == "reserve"
}

/// The ledger operations on each positive quantity of a pending operation's cost, from its account.
fn on_cost(s: &mut State, content: &Content, op: &Value, mut f: impl FnMut(String, String, i64) -> Vec<crate::ops::Op>) -> Result<Vec<Pending>> {
    let account = text(op, "account").to_string();
    let mut out = Vec::new();
    for c in op.get("cost").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        let (r, q) = (text(c, "resource").to_string(), c.get("quantity").and_then(Value::as_int).unwrap_or(0));
        if q > 0 {
            for o in f(account.clone(), r, q) {
                out.extend(crate::ops::apply_with_defs(s, &content.resources, &content.resource_defs, &o)?);
            }
        }
    }
    Ok(out)
}

/// What becomes of a pending operation's cost when it is cancelled or expires: a reserved cost is released; a paid
/// cost is returned to its account when its class refunds on cancellation, and kept otherwise.
fn dispose_cost(s: &mut State, content: &Content, op: &Value) -> Result<Vec<Pending>> {
    if reserves(op) {
        return on_cost(s, content, op, |account, resource, quantity| vec![crate::ops::Op::Release { account, resource, quantity }]);
    }
    refund_if(s, content, op)
}

/// The paid cost of a pending operation returned to its account when its class refunds on cancellation.
fn refund_if(s: &mut State, content: &Content, op: &Value) -> Result<Vec<Pending>> {
    if text(op, "on_cancel") != "refund" {
        return Ok(Vec::new());
    }
    let account = text(op, "account").to_string();
    let mut out = Vec::new();
    for c in op.get("cost").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        let (r, q) = (text(c, "resource").to_string(), c.get("quantity").and_then(Value::as_int).unwrap_or(0));
        if q <= 0 {
            continue;
        }
        let (tick, res) = (s.tick, s.intern(&r));
        let a = s.account(&account).ok_or_else(|| unknown(&account))?;
        // A refund is a credit: of a type that expires, it expires `expiry_ticks` from now (EDICT 12.1).
        let balance = a.balance(res).checked_add(q).ok_or_else(|| bad("balance overflow"))?;
        s.accounts.change(a.id, res, |a| {
            a.set_balance(res, balance, tick, crate::ops::expiry(&content.resource_defs, &r));
            a.updated_tick = tick;
            a.revision += 1;
        });
        out.push(ev("resource.produced", vec![account.clone()], Value::map([("account", account.as_str().into()), ("resource", r.as_str().into()), ("quantity", q.into()), ("balance", balance.into())]), PUBLIC));
    }
    Ok(out)
}

fn submit_operation(s: &mut State, content: &Content, p: &Value) -> Result<Vec<Pending>> {
    let (wid, actor, action, id) = (req_str(p, "window")?, req_str(p, "actor")?, req_str(p, "operation")?, req_str(p, "id")?);
    QualifiedId::parse(&id)?;
    if s.rec(PENDING, &id).is_some() {
        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{id} already exists")));
    }
    let (w, proc_) = open_window(s, content, &wid)?;
    // E5.2 stage 2: the window, the actor and the operation are validated before anything is paid.
    let actors = list_of(&w, "actors");
    if !actors.contains(&actor) {
        return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} is not eligible in {wid}")));
    }
    match proc_.selection {
        Selection::Sequential => {
            let holder = priority_holder(&w);
            if holder != actor {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} does not have priority in {wid}; {holder} has")));
            }
        }
        Selection::Simultaneous => {
            if list_of(&w, "declared").contains(&actor) || list_of(&w, "passes").contains(&actor) {
                return Err(transition(format!("{actor} has already declared or passed in {wid}")));
            }
        }
    }
    let step = text(&w, "step").to_string();
    let class = proc_.step(&step).and_then(|st| st.operations.iter().find(|o| o.action == action)).ok_or_else(|| precondition(format!("{action} is not permitted in step {step} of {wid}")))?;
    let mut targets = Vec::new();
    for t in p.get("targets").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        let tid = req_str(t, "id")?;
        s.entity(&tid).ok_or_else(|| unknown(&tid))?;
        let inc = opt_int(t, "incarnation")?;
        if let Some(i) = inc {
            crate::ext::validate_incarnation(s, &tid, i as u64)?;
        }
        targets.push(Value::map([("id", tid.as_str().into()), ("incarnation", inc.map_or(Value::Null, Value::from))]));
    }
    // E5.2 stages 3-4: restrictions, then the modified cost, paid or reserved now from the submitter's account.
    let rules = active_rules(s);
    let mut cost = Vec::new();
    for (r, q) in &class.cost {
        let q = crate::ext::evaluate_cost_and_restrictions(s, &action, Some(&actor), *q, &rules)?;
        cost.push((r.clone(), q));
    }
    if class.cost.is_empty() {
        crate::ext::evaluate_cost_and_restrictions(s, &action, Some(&actor), 0, &rules)?;
    }
    let account = opt_str(p, "account")?;
    let mut out = Vec::new();
    if cost.iter().any(|(_, q)| *q > 0) {
        let acct = account.clone().ok_or_else(|| bad(&format!("{action} has a cost: the submission names the account that pays it")))?;
        // ED-A025: a submission does not acquire authority over another's account.
        let owner = s.account(&acct).map(|a| s.name(a.owner)).ok_or_else(|| unknown(&acct))?;
        if *owner != *actor {
            return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{actor} cannot pay from {acct}, which is {owner}'s")));
        }
        for (r, q) in cost.iter().filter(|(_, q)| *q > 0) {
            let (account, resource, quantity) = (acct.clone(), r.clone(), *q);
            let ledger = match class.cost_policy {
                CostPolicy::Pay => crate::ops::Op::Consume { account, resource, quantity },
                CostPolicy::Reserve => crate::ops::Op::Reserve { account, resource, quantity },
            };
            out.extend(crate::ops::apply_with_defs(s, &content.resources, &content.resource_defs, &ledger)?);
        }
    }
    let status = match proc_.selection {
        Selection::Sequential => "waiting",
        Selection::Simultaneous => "proposed",
    };
    s.put_new(
        PENDING,
        &id,
        "pending_operation",
        vec![
            ("window", wid.as_str().into()),
            ("procedure", proc_.id.as_str().into()),
            ("step", step.as_str().into()),
            ("actor", actor.as_str().into()),
            ("owner", opt_str(p, "owner")?.unwrap_or_else(|| actor.clone()).into()),
            ("definition", action.as_str().into()),
            ("parameters", p.get("parameters").cloned().unwrap_or_else(|| Value::Map(BTreeMap::new().into()))),
            ("targets", Value::List(targets)),
            ("initiation_revision", (s.revision as i64).into()),
            ("account", account.map_or(Value::Null, Value::from)),
            ("cost", Value::List(cost.iter().map(|(r, q)| Value::map([("resource", r.as_str().into()), ("quantity", (*q).into())])).collect())),
            ("on_cancel", if class.on_cancel == Disposition::Refund { "refund" } else { "keep" }.into()),
            ("cost_policy", if class.cost_policy == CostPolicy::Reserve { "reserve" } else { "pay" }.into()),
            ("status", status.into()),
            ("priority", opt_int(p, "priority")?.unwrap_or(0).into()),
            ("sequence", (s.recs(PENDING).count() as i64 + 1).into()),
            ("continuation", p.get("continuation").cloned().unwrap_or(Value::Null)),
            ("correlation_id", id.as_str().into()),
        ],
    );
    let mut fields = vec![];
    match proc_.selection {
        Selection::Sequential => {
            if proc_.reset_passes_on_submit {
                fields.push(("passes", Value::List(vec![])));
            }
        }
        Selection::Simultaneous => {
            let mut declared = list_of(&w, "declared");
            declared.push(actor.clone());
            fields.push(("declared", strs(&declared)));
        }
    }
    if !fields.is_empty() {
        s.update(WINDOWS, &wid, fields);
    }
    out.push(match proc_.selection {
        // A declaration is concealed until every eligible actor has declared or passed: who declared is public,
        // what was declared is not (E7.2: "reveal declarations").
        Selection::Simultaneous => ev("operation.declared", vec![id.clone()], Value::map([("id", id.as_str().into()), ("window", wid.as_str().into()), ("actor", actor.as_str().into())]), PUBLIC),
        Selection::Sequential => ev(
            "operation.accepted",
            vec![id.clone()],
            Value::map([
                ("id", id.as_str().into()),
                ("window", wid.as_str().into()),
                ("actor", actor.as_str().into()),
                ("operation", action.as_str().into()),
                ("parameters", p.get("parameters").cloned().unwrap_or_else(|| Value::Map(BTreeMap::new().into()))),
                ("cost", Value::List(cost.iter().map(|(r, q)| Value::map([("resource", r.as_str().into()), ("quantity", (*q).into())])).collect())),
            ]),
            PUBLIC,
        ),
    });
    Ok(out)
}

/// Closes a window: its open operations are cancelled (or expire), each with its cost's disposition.
pub fn close(s: &mut State, content: &Content, wid: &str, status: &str, reason: &str) -> Result<Vec<Pending>> {
    let mut out = Vec::new();
    let to = if status == "expired" { "expired" } else { "cancelled" };
    let open: Vec<(String, Value)> = s.recs(PENDING).filter(|(_, o)| text(o, "window") == wid && matches!(text(o, "status"), "waiting" | "proposed")).map(|(k, v)| (k.to_string(), v.clone())).collect();
    for (id, op) in open {
        out.extend(dispose_cost(s, content, &op)?);
        s.update(PENDING, &id, vec![("status", to.into())]);
        let refunded = reserves(&op) || text(&op, "on_cancel") == "refund";
        out.push(ev(&format!("operation.{to}"), vec![id.clone()], Value::map([("id", id.as_str().into()), ("window", wid.into()), ("refunded", refunded.into())]), PUBLIC));
    }
    s.update(WINDOWS, wid, vec![("status", status.into())]);
    out.push(ev(if status == "expired" { "window.expired" } else { "window.closed" }, vec![wid.to_string()], Value::map([("window", wid.into()), ("reason", reason.into())]), PUBLIC));
    Ok(out)
}

/// Phase 3 work: windows whose deadline has come expire, and so do their open operations.
pub fn expire_windows(s: &mut State, content: &Content) -> Result<Vec<Pending>> {
    let tick = s.tick;
    let due: Vec<String> = s.due(crate::table::windows::T, tick);
    let mut out = Vec::new();
    for wid in due {
        out.extend(close(s, content, &wid, "expired", "deadline")?);
    }
    Ok(out)
}

/// The earliest deadline of an open window: the next tick at which phase 3 has work for this module.
pub fn next_deadline(s: &State) -> Option<nexus::Tick> {
    s.next_due(crate::table::windows::T)
}

/// What a window's procedure does next once every eligible actor has passed, if anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settlement {
    /// Reveal these concealed declarations (simultaneous selection), in resolution order.
    Reveal(Vec<String>),
    /// Resolve this pending operation.
    Resolve(String),
    /// Nothing is pending: advance to this step.
    Advance(String),
    /// Nothing is pending after the last step: close the window.
    Close,
    /// Wait: an actor must still act, or (selected order) name the operation to resolve.
    Wait,
}

/// The waiting operations of a window, in the procedure's resolution order.
pub fn resolution_order(s: &State, wid: &str, order: PendingOrder) -> Vec<String> {
    let mut ops: Vec<(i64, i64, String)> = s
        .recs(PENDING)
        .filter(|(_, o)| text(o, "window") == wid && text(o, "status") == "waiting")
        .map(|(k, o)| (o.get("sequence").and_then(Value::as_int).unwrap_or(0), o.get("priority").and_then(Value::as_int).unwrap_or(0), k.to_string()))
        .collect();
    match order {
        PendingOrder::Fifo | PendingOrder::Selected => ops.sort_by(|a, b| (a.0, &a.2).cmp(&(b.0, &b.2))),
        PendingOrder::Lifo => ops.sort_by(|a, b| (b.0, &b.2).cmp(&(a.0, &a.2))),
        PendingOrder::Priority => ops.sort_by(|a, b| (b.1, a.0, &a.2).cmp(&(a.1, b.0, &b.2))),
    }
    ops.into_iter().map(|(_, _, k)| k).collect()
}

/// The next settlement step of an open window.
pub fn settlement(s: &State, content: &Content, wid: &str) -> Result<Settlement> {
    let w = s.rec(WINDOWS, wid).cloned().ok_or_else(|| unknown(wid))?;
    if text(&w, "status") != "open" {
        return Ok(Settlement::Wait);
    }
    let proc_ = procedure_def(content, text(&w, "procedure"))?;
    if !all_passed(&w, proc_) {
        return Ok(Settlement::Wait);
    }
    let proposed: Vec<String> = {
        let mut v: Vec<(i64, String)> = s.recs(PENDING).filter(|(_, o)| text(o, "window") == wid && text(o, "status") == "proposed").map(|(k, o)| (o.get("sequence").and_then(Value::as_int).unwrap_or(0), k.to_string())).collect();
        v.sort();
        v.into_iter().map(|(_, k)| k).collect()
    };
    if !proposed.is_empty() {
        return Ok(Settlement::Reveal(proposed));
    }
    let waiting = resolution_order(s, wid, proc_.order);
    if let Some(first) = waiting.first() {
        if proc_.order == PendingOrder::Selected {
            return Ok(match w.get("selected").and_then(Value::as_str) {
                Some(sel) if waiting.iter().any(|x| x == sel) => Settlement::Resolve(sel.to_string()),
                _ => Settlement::Wait,
            });
        }
        return Ok(Settlement::Resolve(first.clone()));
    }
    let step = text(&w, "step");
    let at = proc_.steps.iter().position(|st| st.id == step).unwrap_or(0);
    Ok(match proc_.steps.get(at + 1) {
        Some(next) => Settlement::Advance(next.id.clone()),
        None => Settlement::Close,
    })
}

/// Reveals concealed declarations: each becomes a waiting operation.
pub fn reveal(s: &mut State, wid: &str, ids: &[String]) -> Vec<Pending> {
    let mut out = Vec::new();
    for id in ids {
        let op = s.rec(PENDING, id).cloned().unwrap_or(Value::Null);
        s.update(PENDING, id, vec![("status", "waiting".into())]);
        out.push(ev(
            "operation.revealed",
            vec![id.clone()],
            Value::map([("id", id.as_str().into()), ("window", wid.into()), ("actor", text(&op, "actor").into()), ("operation", text(&op, "definition").into()), ("parameters", op.get("parameters").cloned().unwrap_or(Value::Null))]),
            PUBLIC,
        ));
    }
    out
}

/// After a resolution: the passes and the selection are cleared and priority returns to the first eligible actor.
pub fn after_resolution(s: &mut State, content: &Content, wid: &str) -> Result<Vec<Pending>> {
    let w = s.rec(WINDOWS, wid).cloned().ok_or_else(|| unknown(wid))?;
    let proc_ = procedure_def(content, text(&w, "procedure"))?;
    let resolved = w.get("resolved").and_then(Value::as_int).unwrap_or(0) + 1;
    s.update(WINDOWS, wid, vec![("passes", Value::List(vec![])), ("priority", 0.into()), ("selected", Value::Null), ("resolved", resolved.into())]);
    if proc_.work_limit.is_some_and(|l| resolved >= l) {
        return close(s, content, wid, "closed", "work_limit");
    }
    Ok(Vec::new())
}

/// Advances a window to `step`: passes, declarations and priority start again.
pub fn advance(s: &mut State, wid: &str, step: &str) -> Vec<Pending> {
    s.update(WINDOWS, wid, vec![("step", step.into()), ("passes", Value::List(vec![])), ("declared", Value::List(vec![])), ("priority", 0.into()), ("selected", Value::Null)]);
    vec![ev("window.advanced", vec![wid.to_string()], Value::map([("window", wid.into()), ("step", step.into())]), PUBLIC)]
}

/// Ends a pending operation's resolution: `completed` with the events its operation committed, or `failed` with why.
/// A failure is not an unfavourable outcome: an operation that ran and achieved little is completed. A reserved cost
/// is settled when the operation completes (its reservation consumed) and released when it fails.
pub fn finish(s: &mut State, content: &Content, id: &str, outcome: std::result::Result<Vec<String>, NexusError>) -> Result<Vec<Pending>> {
    let op = s.rec(PENDING, id).cloned().ok_or_else(|| unknown(id))?;
    lifecycle(id, text(&op, "status"), "resolving")?;
    let wid = text(&op, "window").to_string();
    let mut ledger = Vec::new();
    if reserves(&op) {
        ledger = on_cost(s, content, &op, |account, resource, quantity| match &outcome {
            Ok(_) => vec![crate::ops::Op::Release { account: account.clone(), resource: resource.clone(), quantity }, crate::ops::Op::Consume { account, resource, quantity }],
            Err(_) => vec![crate::ops::Op::Release { account, resource, quantity }],
        })?;
    }
    Ok(ledger.into_iter().chain(match outcome {
        Ok(events) => {
            lifecycle(id, "resolving", "completed")?;
            s.update(PENDING, id, vec![("status", "completed".into())]);
            vec![ev("operation.completed", vec![id.to_string()], Value::map([("id", id.into()), ("window", wid.as_str().into()), ("events", strs(&events))]), PUBLIC)]
        }
        Err(e) => {
            lifecycle(id, "resolving", "failed")?;
            s.update(PENDING, id, vec![("status", "failed".into())]);
            vec![ev("operation.failed", vec![id.to_string()], Value::map([("id", id.into()), ("window", wid.as_str().into()), ("code", e.code.as_str().into()), ("message", e.message.as_str().into())]), PUBLIC)]
        }
    }).collect())
}

/// Revalidates a pending operation before it resolves (E7.1: "Revalidate relevant conditions at resolution."): each
/// target named at an incarnation still has it, and the class's resume condition holds.
pub fn revalidate(s: &mut State, content: &Content, id: &str) -> Result<()> {
    let op = s.rec(PENDING, id).cloned().ok_or_else(|| unknown(id))?;
    for t in op.get("targets").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        if let Some(i) = t.get("incarnation").and_then(Value::as_int) {
            crate::ext::validate_incarnation(s, text(t, "id"), i as u64)?;
        }
    }
    let proc_ = procedure_def(content, text(&op, "procedure"))?;
    let class = proc_.step(text(&op, "step")).and_then(|st| st.operations.iter().find(|o| o.action == text(&op, "definition")));
    if let Some(cond) = class.and_then(|c| c.resume_condition.as_ref()) {
        let mut payload = op.get("parameters").and_then(Value::as_map).cloned().unwrap_or_default();
        payload.insert("operation".into(), id.into());
        payload.insert("actor".into(), text(&op, "actor").into());
        let b = binding(s.tick, "resume", Value::Map(payload.into()), vec![id.to_string()]);
        match cond.eval(s, Some(&b))? {
            Value::Bool(true) => {}
            _ => return Err(precondition(format!("the resume condition of {id} does not hold"))),
        }
    }
    Ok(())
}

// ============================================================================ observer-scoped reads (E3.2, E8)

/// A collection instance as `observer` may see it (E3.2: "Permit observer-specific visibility of collection existence,
/// size, order, membership, and record fields. A visible size shall not imply visible membership. Do not expose
/// concealed order through pagination, sort order, IDs, or derived values."). `None`: the observer may not know it
/// exists.
pub fn collection_view(s: &State, content: &Content, id: &str, observer: &Observer) -> Option<Value> {
    let rec = s.rec(COLLECTIONS, id)?;
    let def = collection_def(content, text(rec, "definition")).ok()?;
    if observer.may_read(def.policy()) {
        return Some(rec.clone());
    }
    let mut items = list_of(rec, "items");
    let size = items.len() as i64;
    let base = |extra: Vec<(&str, Value)>| {
        let mut m: BTreeMap<nexus::Text, Value> = [("id", Value::from(id)), ("definition", def.id.as_str().into()), ("owner", rec.get("owner").cloned().unwrap_or(Value::Null)), ("size", size.into())]
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect();
        m.extend(extra.into_iter().map(|(k, v)| (k.into(), v)));
        Value::Map(m.into())
    };
    match def.others.as_str() {
        "size" => Some(base(vec![])),
        "members" => {
            // Canonical order: who is in it, never where.
            items.sort();
            Some(base(vec![("members", strs(&items))]))
        }
        _ => None,
    }
}

/// A pending operation as `observer` may see it: a concealed declaration shows who declared it and nothing of what,
/// except to the declaring actor.
pub fn pending_view(op: &Value, observer: &Observer) -> Value {
    if text(op, "status") != "proposed" || observer.unrestricted || observer.id == text(op, "actor") {
        return op.clone();
    }
    Value::map([("id", op.get("id").cloned().unwrap_or(Value::Null)), ("window", op.get("window").cloned().unwrap_or(Value::Null)), ("actor", op.get("actor").cloned().unwrap_or(Value::Null)), ("status", "proposed".into())])
}

// ============================================================================ storage invariants (spec 29.1)

/// The storage invariants of this module's records: every collection names its definition, holds existing records of
/// its membership types within its capacity, unique where its kind is, and no record is in two exclusive collections;
/// every window names its procedure and step; every pending operation is in a lifecycle state and in a window.
pub fn check_storage(s: &State, content: &Content) -> Result<()> {
    let broken = |m: String| NexusError::new(ErrorCode::Internal, m);
    let mut homes: BTreeMap<String, String> = BTreeMap::new();
    for (id, rec) in s.recs(COLLECTIONS) {
        let def = collection_def(content, text(rec, "definition")).map_err(|e| broken(format!("{id}: {}", e.message)))?;
        let items = list_of(rec, "items");
        if def.capacity.is_some_and(|c| items.len() as i64 > c) {
            return Err(broken(format!("{id} holds more than its capacity")));
        }
        if def.kind.unique() && items.iter().collect::<BTreeSet<_>>().len() != items.len() {
            return Err(broken(format!("{id} holds a member twice")));
        }
        if matches!(def.kind, CollectionKind::Set | CollectionKind::Multiset) && items.windows(2).any(|w| w[0] > w[1]) {
            return Err(broken(format!("{id} is out of canonical order")));
        }
        for item in &items {
            let etype = s.name(s.entity(item).ok_or_else(|| broken(format!("{id} holds {item}, which does not exist")))?.etype).to_string();
            if !def.members.is_empty() && !def.members.contains(&etype) {
                return Err(broken(format!("{id} holds {item}, a {}", etype)));
            }
            if def.exclusive {
                if let Some(other) = homes.insert(item.clone(), id.to_string()) {
                    return Err(broken(format!("{item} is in two exclusive collections, {other} and {id}")));
                }
            }
        }
    }
    for (id, w) in s.recs(WINDOWS) {
        let p = procedure_def(content, text(w, "procedure")).map_err(|e| broken(format!("{id}: {}", e.message)))?;
        if p.step(text(w, "step")).is_none() {
            return Err(broken(format!("{id} is at step {}, which {} does not have", text(w, "step"), p.id)));
        }
    }
    for (id, o) in s.recs(PENDING) {
        if !LIFECYCLE.iter().any(|(st, _)| *st == text(o, "status")) {
            return Err(broken(format!("{id} is in no lifecycle state ({})", text(o, "status"))));
        }
        if s.rec(WINDOWS, text(o, "window")).is_none() {
            return Err(broken(format!("{id} names the window {}, which does not exist", text(o, "window"))));
        }
    }
    Ok(())
}
