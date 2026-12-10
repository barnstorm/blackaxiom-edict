//! EDICT Addendum 01: Domain profiles, collections, incarnation identity, active rules,
//! continuous derived state, proposed-event replacement/prevention, simultaneous effect groups,
//! stabilization, deferred pending operations, procedural windows, decision authority fencing,
//! and lightweight hypothetical models (E2–E12).

use crate::state::{bad, unknown, State};
use nexus::{json, ErrorCode, NexusError, Observer, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

// ============================================================================
// E2: Domain Profiles (ED-A005, ED-A006, ED-A007, ED-AT-01, ED-AT-02)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DomainProfile {
    Minimal,
    #[default]
    PersistentSociety,
    SpatialGameplay,
    StrategicSimulation,
    AbstractRules,
}

impl DomainProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            DomainProfile::Minimal => "minimal",
            DomainProfile::PersistentSociety => "persistent_society",
            DomainProfile::SpatialGameplay => "spatial_gameplay",
            DomainProfile::StrategicSimulation => "strategic_simulation",
            DomainProfile::AbstractRules => "abstract_rules",
        }
    }

    pub const ALL: [DomainProfile; 5] = [
        DomainProfile::Minimal,
        DomainProfile::PersistentSociety,
        DomainProfile::SpatialGameplay,
        DomainProfile::StrategicSimulation,
        DomainProfile::AbstractRules,
    ];

    pub fn parse(s: &str) -> Option<DomainProfile> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// Returns whether social/institutional commands are active in this profile (ED-A006).
    pub fn supports_society(self) -> bool {
        matches!(self, DomainProfile::PersistentSociety | DomainProfile::StrategicSimulation)
    }

    pub fn supports_collections(self) -> bool {
        true
    }
}

// ============================================================================
// E3: Collections & Incarnation Identity (ED-A008, ED-AT-03, ED-AT-04, ED-AT-05)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Ordered,
    Unordered,
    Keyed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionVisibility {
    Public,
    /// Non-owners see size only, never membership or order (E3.2, ED-AT-22).
    SizeOnly,
    /// Non-owners see nothing.
    OwnerOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionDef {
    pub id: String,
    pub kind: CollectionKind,
    pub owner: Option<String>,
    pub visibility: CollectionVisibility,
    pub capacity: Option<usize>,
    pub renew_incarnation_on_move: bool,
}

/// Creates a named collection inside `State.records["collections"]`.
pub fn create_collection(s: &mut State, def: CollectionDef) -> Result<()> {
    if s.rec("collections", &def.id).is_some() {
        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("collection {} already exists", def.id)));
    }
    let kind_s = match def.kind {
        CollectionKind::Ordered => "ordered",
        CollectionKind::Unordered => "unordered",
        CollectionKind::Keyed => "keyed",
    };
    let vis_s = match def.visibility {
        CollectionVisibility::Public => "public",
        CollectionVisibility::SizeOnly => "size_only",
        CollectionVisibility::OwnerOnly => "owner_only",
    };
    s.put_new(
        "collections",
        &def.id,
        "collection",
        vec![
            ("kind", kind_s.into()),
            ("owner", def.owner.as_deref().map_or(Value::Null, Value::from)),
            ("visibility", vis_s.into()),
            ("capacity", def.capacity.map_or(Value::Null, |c| (c as i64).into())),
            ("renew_incarnation_on_move", def.renew_incarnation_on_move.into()),
            ("items", Value::List(vec![])),
        ],
    );
    Ok(())
}

/// Returns the current incarnation number of `entity_id` (defaults to 1).
pub fn incarnation_of(s: &State, entity_id: &str) -> u64 {
    s.rec("incarnations", entity_id)
        .and_then(|r| r.get("incarnation"))
        .and_then(Value::as_int)
        .unwrap_or(1) as u64
}

/// Validates that `entity_id` is still at `expected_incarnation` (E3.3, ED-AT-05).
pub fn validate_incarnation(s: &State, entity_id: &str, expected: u64) -> Result<()> {
    let cur = incarnation_of(s, entity_id);
    if cur != expected {
        return Err(NexusError::new(
            ErrorCode::InvalidTransition,
            format!("incarnation mismatch for {entity_id}: expected {expected}, current {cur}"),
        ));
    }
    Ok(())
}

fn bump_incarnation(s: &mut State, entity_id: &str) -> u64 {
    let next = incarnation_of(s, entity_id) + 1;
    if s.rec("incarnations", entity_id).is_some() {
        s.update("incarnations", entity_id, vec![("incarnation", (next as i64).into())]);
    } else {
        s.put_new("incarnations", entity_id, "incarnation", vec![("incarnation", (next as i64).into())]);
    }
    next
}

/// Inserts an item into a collection, enforcing capacity and uniqueness.
pub fn collection_insert(s: &mut State, coll_id: &str, item_id: &str) -> Result<()> {
    let c = s.rec("collections", coll_id).ok_or_else(|| unknown(coll_id))?.clone();
    let mut items: Vec<String> = c
        .get("items")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if let Some(cap) = c.get("capacity").and_then(Value::as_int) {
        if items.len() >= cap as usize {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("collection {coll_id} at capacity {cap}")));
        }
    }
    if items.iter().any(|x| x == item_id) {
        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{item_id} already in {coll_id}")));
    }
    items.push(item_id.to_string());
    if c.get("kind").and_then(Value::as_str) == Some("unordered") {
        items.sort();
    }
    s.update("collections", coll_id, vec![("items", Value::List(items.into_iter().map(Value::from).collect()))]);
    Ok(())
}

/// Atomically moves `item_id` from `from_coll` to `to_coll` (ED-AT-03).
/// If `to_coll` has `renew_incarnation_on_move == true`, bumps the entity's incarnation counter (ED-AT-05).
pub fn collection_move(s: &mut State, from_coll: &str, to_coll: &str, item_id: &str) -> Result<u64> {
    let from = s.rec("collections", from_coll).ok_or_else(|| unknown(from_coll))?.clone();
    let to = s.rec("collections", to_coll).ok_or_else(|| unknown(to_coll))?.clone();
    let mut from_items: Vec<String> = from
        .get("items")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let Some(pos) = from_items.iter().position(|x| x == item_id) else {
        return Err(NexusError::new(ErrorCode::UnknownReference, format!("{item_id} not in {from_coll}")));
    };
    let mut to_items: Vec<String> = to
        .get("items")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if let Some(cap) = to.get("capacity").and_then(Value::as_int) {
        if to_items.len() >= cap as usize {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("collection {to_coll} at capacity {cap}")));
        }
    }
    if to_items.iter().any(|x| x == item_id) {
        return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{item_id} already in {to_coll}")));
    }
    from_items.remove(pos);
    to_items.push(item_id.to_string());
    if to.get("kind").and_then(Value::as_str) == Some("unordered") {
        to_items.sort();
    }
    s.update("collections", from_coll, vec![("items", Value::List(from_items.into_iter().map(Value::from).collect()))]);
    s.update("collections", to_coll, vec![("items", Value::List(to_items.into_iter().map(Value::from).collect()))]);
    let renew = to.get("renew_incarnation_on_move").and_then(Value::as_bool).unwrap_or(false);
    let inc = if renew { bump_incarnation(s, item_id) } else { incarnation_of(s, item_id) };
    Ok(inc)
}

/// Deterministic Fisher-Yates shuffle using a named RNG stream (E3.2, ED-AT-04).
pub fn collection_shuffle(s: &mut State, coll_id: &str) -> Result<()> {
    let c = s.rec("collections", coll_id).ok_or_else(|| unknown(coll_id))?.clone();
    let mut items: Vec<String> = c
        .get("items")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let stream_name = format!("collection:{coll_id}");
    for i in (1..items.len()).rev() {
        let j = s.stream(&stream_name).below((i + 1) as u64) as usize;
        items.swap(i, j);
    }
    s.update("collections", coll_id, vec![("items", Value::List(items.into_iter().map(Value::from).collect()))]);
    Ok(())
}

/// Observer-scoped collection read: conceals membership and order for unauthorized observers (E3.2, ED-AT-22).
pub fn read_collection(s: &State, coll_id: &str, observer: &Observer) -> Result<Value> {
    let c = s.rec("collections", coll_id).ok_or_else(|| unknown(coll_id))?;
    let owner = c.get("owner").and_then(Value::as_str).unwrap_or("");
    let vis = c.get("visibility").and_then(Value::as_str).unwrap_or("public");
    let items = c.get("items").and_then(Value::as_list).map(|l| l.len()).unwrap_or(0);
    let authorized = observer.unrestricted || vis == "public" || (!owner.is_empty() && observer.id == owner);
    match (vis, authorized) {
        (_, true) => Ok(c.clone()),
        ("size_only", false) => Ok(Value::map([("id", coll_id.into()), ("size", (items as i64).into())])),
        _ => Err(NexusError::new(ErrorCode::NotAuthorised, format!("collection {coll_id} is concealed"))),
    }
}

// ============================================================================
// E4: Active Rules & Continuous Derived State (ED-AT-06, ED-AT-07, ED-AT-08, ED-AT-09)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrecedenceGroup {
    Base = 0,
    Additive = 1,
    Multiplicative = 2,
    Override = 3,
    Clamp = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombineOp {
    Add,
    Multiply, // fixed-point scale 1000
    Set,
    Min,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveRuleKind {
    DerivedModifier,
    CostModifier,
    Restriction,
    Replacement,
    Prevention,
    Stabilization,
}

/// Active rule instance bound to a source entity (E4.2, E4.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveRule {
    pub id: String,
    pub kind: ActiveRuleKind,
    /// Optional source entity; when source is inactive/archived, this rule automatically ceases to apply (ED-AT-06).
    pub source_entity: Option<String>,
    pub target_entity: Option<String>,
    pub field: String,
    pub precedence: PrecedenceGroup,
    pub combine: CombineOp,
    pub value: i64,
    /// Optional event type for Replacement / Prevention / Restriction rules.
    pub event_type: Option<String>,
    /// Optional replacement event type or suppression flag.
    pub suppress: bool,
    pub max_applications_per_proposal: u32,
    /// Declared dependencies `(entity, field)` for cycle detection (ED-AT-08).
    pub depends_on: Vec<String>,
}

/// Detects cyclic derived dependencies across active rules (E4.3, ED-A011, ED-AT-08).
pub fn validate_derived_dependencies(rules: &[ActiveRule]) -> Result<()> {
    let mut writes_to_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in rules {
        if r.kind == ActiveRuleKind::DerivedModifier {
            let entry = writes_to_deps.entry(r.field.clone()).or_default();
            for d in &r.depends_on {
                entry.insert(d.clone());
            }
        }
    }
    // DFS cycle check
    fn has_cycle(
        node: &str,
        graph: &BTreeMap<String, BTreeSet<String>>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
    ) -> bool {
        if !visiting.insert(node.to_string()) {
            return true;
        }
        if let Some(deps) = graph.get(node) {
            for d in deps {
                if !visited.contains(d) && has_cycle(d, graph, visiting, visited) {
                    return true;
                }
            }
        }
        visiting.remove(node);
        visited.insert(node.to_string());
        false
    }
    let mut visited = BTreeSet::new();
    for k in writes_to_deps.keys() {
        let mut visiting = BTreeSet::new();
        if !visited.contains(k) && has_cycle(k, &writes_to_deps, &mut visiting, &mut visited) {
            return Err(bad(&format!("cyclic derived dependency involving field {k:?}")));
        }
    }
    Ok(())
}

fn rule_source_active(s: &State, rule: &ActiveRule) -> bool {
    match &rule.source_entity {
        None => true,
        Some(src) => s.entities.get(src).map_or(false, |e| {
            e.active && e.attrs.get("status").and_then(Value::as_str).map_or(true, |st| st == "active")
        }),
    }
}

/// Computes a continuous derived value from `base_value` and currently active rules (E4.3, ED-AT-06, ED-AT-07).
/// Removing or deactivating a source entity automatically removes its modifier with zero cumulative drift.
pub fn compute_derived(s: &State, entity_id: &str, field: &str, base_value: i64, rules: &[ActiveRule]) -> i64 {
    let mut applicable: Vec<&ActiveRule> = rules
        .iter()
        .filter(|r| {
            r.kind == ActiveRuleKind::DerivedModifier
                && r.field == field
                && r.target_entity.as_deref().map_or(true, |t| t == entity_id)
                && rule_source_active(s, r)
        })
        .collect();
    applicable.sort_by(|a, b| (a.precedence, &a.id).cmp(&(b.precedence, &b.id)));
    let mut val = base_value;
    for r in applicable {
        val = match r.combine {
            CombineOp::Add => val.saturating_add(r.value),
            CombineOp::Multiply => val.saturating_mul(r.value) / 1000,
            CombineOp::Set => r.value,
            CombineOp::Min => val.min(r.value),
            CombineOp::Max => val.max(r.value),
        };
    }
    val
}

/// Evaluates cost modifiers and hard restrictions before operation commitment (E5.2, ED-AT-09).
pub fn evaluate_cost_and_restrictions(
    s: &State,
    op_type: &str,
    actor: Option<&str>,
    base_cost: i64,
    rules: &[ActiveRule],
) -> Result<i64> {
    for r in rules {
        if r.kind == ActiveRuleKind::Restriction
            && r.event_type.as_deref().map_or(true, |t| t == op_type)
            && r.target_entity.as_deref().map_or(true, |t| Some(t) == actor)
            && rule_source_active(s, r)
        {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("operation {op_type} restricted by rule {}", r.id)));
        }
    }
    let mut cost = base_cost;
    let mut mods: Vec<&ActiveRule> = rules
        .iter()
        .filter(|r| {
            r.kind == ActiveRuleKind::CostModifier
                && r.event_type.as_deref().map_or(true, |t| t == op_type)
                && rule_source_active(s, r)
        })
        .collect();
    mods.sort_by(|a, b| (a.precedence, &a.id).cmp(&(b.precedence, &b.id)));
    for r in mods {
        cost = match r.combine {
            CombineOp::Add => (cost + r.value).max(0),
            CombineOp::Set => r.value.max(0),
            CombineOp::Min => cost.min(r.value).max(0),
            CombineOp::Max => cost.max(r.value),
            CombineOp::Multiply => (cost * r.value / 1000).max(0),
        };
    }
    Ok(cost)
}

// ============================================================================
// E5.3: Proposed Events, Replacement & Prevention Lineage (ED-A013, ED-AT-10, ED-AT-11)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposedEvent {
    pub proposal_id: String,
    pub event_type: String,
    pub target: String,
    pub amount: i64,
    pub suppressed: bool,
    pub applied_counts: BTreeMap<String, u32>,
    pub lineage: Vec<String>,
}

/// Applies active Replacement and Prevention rules to a proposed event respecting lineage application limits (ED-AT-10, ED-AT-11).
pub fn resolve_proposed_event(s: &State, mut prop: ProposedEvent, rules: &[ActiveRule]) -> ProposedEvent {
    let mut sorted: Vec<&ActiveRule> = rules
        .iter()
        .filter(|r| matches!(r.kind, ActiveRuleKind::Replacement | ActiveRuleKind::Prevention) && rule_source_active(s, r))
        .collect();
    sorted.sort_by(|a, b| (a.precedence, &a.id).cmp(&(b.precedence, &b.id)));
    for r in sorted {
        if prop.suppressed {
            break;
        }
        if r.event_type.as_deref().map_or(false, |t| t != prop.event_type) {
            continue;
        }
        if r.target_entity.as_deref().map_or(false, |t| t != prop.target) {
            continue;
        }
        let used = prop.applied_counts.get(&r.id).copied().unwrap_or(0);
        if used >= r.max_applications_per_proposal.max(1) {
            continue;
        }
        prop.applied_counts.insert(r.id.clone(), used + 1);
        prop.lineage.push(r.id.clone());
        match r.kind {
            ActiveRuleKind::Replacement => {
                if r.suppress {
                    prop.suppressed = true;
                } else {
                    prop.amount = match r.combine {
                        CombineOp::Add => prop.amount.saturating_add(r.value),
                        CombineOp::Multiply => prop.amount.saturating_mul(r.value) / 1000,
                        CombineOp::Set => r.value,
                        CombineOp::Min => prop.amount.min(r.value),
                        CombineOp::Max => prop.amount.max(r.value),
                    };
                }
            }
            ActiveRuleKind::Prevention => {
                prop.amount = (prop.amount - r.value).max(0);
                if prop.amount == 0 {
                    prop.suppressed = true;
                }
            }
            _ => {}
        }
    }
    prop
}

// ============================================================================
// E5.4: Simultaneous Effects with Conflict Detection (ED-AT-13)
// ============================================================================

/// Applies simultaneous attribute writes calculated from one snapshot; rejects conflicting writes to the same `(entity, key)`.
pub fn apply_simultaneous_attr_writes(s: &mut State, writes: &[(String, String, Value)]) -> Result<()> {
    let mut seen: BTreeMap<(&str, &str), &Value> = BTreeMap::new();
    for (ent, key, val) in writes {
        if !s.entities.contains_key(ent) {
            return Err(unknown(ent));
        }
        if let Some(prev) = seen.insert((ent.as_str(), key.as_str()), val) {
            if prev != val {
                return Err(NexusError::new(
                    ErrorCode::DuplicateConflict,
                    format!("conflicting simultaneous writes to {ent}.{key}"),
                ));
            }
        }
    }
    let tick = s.tick;
    for (ent, key, val) in writes {
        let e = s.entities.get_mut(ent).unwrap();
        e.attrs.insert(key.clone(), val.clone());
        e.updated_tick = tick;
        e.revision += 1;
    }
    Ok(())
}

// ============================================================================
// E7: Deferred Pending Operations & Procedure Windows (ED-AT-17..ED-AT-20)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingOrder {
    Fifo,
    Lifo,
    Priority,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingOp {
    pub op_id: String,
    pub actor: String,
    pub op_type: String,
    pub parameters: Value,
    pub cost_paid: i64,
    pub priority: i64,
    pub seq: u64,
    pub cancelled: bool,
}

impl PendingOp {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("op_id", self.op_id.as_str().into()),
            ("actor", self.actor.as_str().into()),
            ("op_type", self.op_type.as_str().into()),
            ("parameters", self.parameters.clone()),
            ("cost_paid", self.cost_paid.into()),
            ("priority", self.priority.into()),
            ("seq", (self.seq as i64).into()),
            ("cancelled", self.cancelled.into()),
        ])
    }

    pub fn from_value(v: &Value) -> Option<Self> {
        Some(PendingOp {
            op_id: v.get("op_id")?.as_str()?.to_string(),
            actor: v.get("actor")?.as_str()?.to_string(),
            op_type: v.get("op_type")?.as_str()?.to_string(),
            parameters: v.get("parameters").cloned().unwrap_or(Value::Null),
            cost_paid: v.get("cost_paid").and_then(Value::as_int).unwrap_or(0),
            priority: v.get("priority").and_then(Value::as_int).unwrap_or(0),
            seq: v.get("seq").and_then(Value::as_int).unwrap_or(0) as u64,
            cancelled: v.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// Authoritative procedure window governing priority, permitted ops, and passes (E7.2, ED-AT-18, ED-AT-20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcedureWindow {
    pub window_id: String,
    pub phase: String,
    pub active_actor: String,
    pub permitted_ops: BTreeSet<String>,
    pub passes: BTreeSet<String>,
    pub required_passes: usize,
    pub open: bool,
}

impl ProcedureWindow {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("window_id", self.window_id.as_str().into()),
            ("phase", self.phase.as_str().into()),
            ("active_actor", self.active_actor.as_str().into()),
            ("permitted_ops", Value::List(self.permitted_ops.iter().map(|s| s.as_str().into()).collect())),
            ("passes", Value::List(self.passes.iter().map(|s| s.as_str().into()).collect())),
            ("required_passes", (self.required_passes as i64).into()),
            ("open", self.open.into()),
        ])
    }

    pub fn from_value(v: &Value) -> Option<Self> {
        let list = |k: &str| -> BTreeSet<String> {
            v.get(k)
                .and_then(Value::as_list)
                .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        Some(ProcedureWindow {
            window_id: v.get("window_id")?.as_str()?.to_string(),
            phase: v.get("phase")?.as_str()?.to_string(),
            active_actor: v.get("active_actor")?.as_str()?.to_string(),
            permitted_ops: list("permitted_ops"),
            passes: list("passes"),
            required_passes: v.get("required_passes").and_then(Value::as_int).unwrap_or(2) as usize,
            open: v.get("open").and_then(Value::as_bool).unwrap_or(true),
        })
    }
}

// ============================================================================
// E10.2 & E10.3: Lightweight Hypothetical Model (ED-A022, ED-AT-27, ED-AT-28)
// ============================================================================

/// The operations of the lightweight model interface (Addendum 01 E10.2), as [`LightweightModel::describe_model`]
/// lists them.
pub const MODEL_OPERATIONS: [&str; 12] =
    ["describe_model", "create_root", "enumerate_actions", "fork", "apply", "undo", "sample", "observe", "evaluate", "terminal", "hash", "release"];

/// One declared candidate operation of a model: it applies when every `requires` bound holds, and adds each
/// `changes` amount to the integer it names. A key is `subject|predicate`, the fact it models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelAction {
    pub id: String,
    /// `(key, least value)`: the action is legal while the key's value is at least this.
    pub requires: Vec<(String, i64)>,
    /// `(key, amount)` added when the action is applied. A result below zero rejects the action.
    pub changes: Vec<(String, i64)>,
}

/// What a model is declared to be: the caller's assumptions, never read from concealed state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSpec {
    pub version: String,
    /// The candidate operations, in the order they are enumerated.
    pub actions: Vec<ModelAction>,
    /// `(key, weight)`: [`LightweightModel::evaluate`] is the weighted sum of these values.
    pub objective: Vec<(String, i64)>,
    /// `(key, bound)`: the model is terminal when a key's value is at or below its bound.
    pub terminal_at_or_below: Vec<(String, i64)>,
    /// What the observer cannot read and the model may suppose: for each key, the values it could have. Sampling
    /// picks among these with the model's own stream (E10.3); a key the observer can read is never sampled.
    pub unknowns: BTreeMap<String, Vec<Value>>,
    /// The seed of the model's own random stream.
    pub seed: u64,
    /// What the model leaves out, where it approximates, and for how long it holds (ED-A022).
    pub omitted_rules: Vec<String>,
    pub approximations: Vec<String>,
    pub valid_for_ticks: Option<i64>,
}

/// The key of a modelled fact.
pub fn model_key(subject: &str, predicate: &str) -> String {
    format!("{subject}|{predicate}")
}

type ModelUndo = (BTreeMap<String, Value>, BTreeMap<String, Value>, u64, u64, u64);

/// A compact, reversible hypothetical model (Addendum 01 E10.2). Its root is built through the provider contract
/// from the facts one observer may read at one frontier, so it holds nothing that observer could not have asked
/// for, and it is a value of its own: no model operation reads or changes a world, writes a journal or a receipt,
/// or draws from a world's streams. A result of a model is not a prediction the world is bound by (ED-A022).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightweightModel {
    spec: ModelSpec,
    observer: String,
    frontier: nexus::Frontier,
    /// What the observer read: `subject|predicate` to value.
    facts: BTreeMap<String, Value>,
    /// What was supposed about what the observer cannot read. Never a reading of the world.
    sampled: BTreeMap<String, Value>,
    rng_state: u64,
    rng_draws: u64,
    transitions: u64,
    undo_log: Vec<ModelUndo>,
}

impl LightweightModel {
    /// `describe_model`: the operations this model supports, its numbers, its version and what it declares about
    /// itself. Read before a decision job begins.
    pub fn describe(spec: &ModelSpec) -> Value {
        let strs = |l: &[String]| Value::List(l.iter().map(|s| s.as_str().into()).collect());
        Value::map([
            ("operations", Value::List(MODEL_OPERATIONS.iter().map(|s| Value::from(*s)).collect())),
            ("numeric_semantics", "integer".into()),
            ("model_version", spec.version.as_str().into()),
            ("undo", true.into()),
            ("sample", (!spec.unknowns.is_empty()).into()),
            ("omitted_rules", strs(&spec.omitted_rules)),
            ("approximations", strs(&spec.approximations)),
            ("valid_for_ticks", spec.valid_for_ticks.map_or(Value::Null, Value::from)),
        ])
    }

    pub fn describe_model(&self) -> Value {
        Self::describe(&self.spec)
    }

    /// `create_root`: an isolated model from an authorized context. The context is the provider contract alone:
    /// the facts `observer` may read at `frontier` (`SharedQuery::Facts` through `Provider::query_at`). A fact the
    /// observer may not read is not in the answer, so it is not in the model; the model may only suppose it
    /// ([`Self::sample`]).
    pub fn create_root(provider: &dyn nexus::Provider, observer: &Observer, frontier: &nexus::Frontier, spec: ModelSpec) -> Result<LightweightModel> {
        if spec.actions.iter().map(|a| &a.id).collect::<BTreeSet<_>>().len() != spec.actions.len() {
            return Err(bad("a model's actions have distinct ids"));
        }
        if let Some((k, _)) = spec.unknowns.iter().find(|(_, pool)| pool.is_empty()) {
            return Err(bad(&format!("the unknown {k} has no value it could have")));
        }
        let query = nexus::SharedQuery::Facts { subject: None, predicate: None }.to_value();
        let page = provider.query_at(Some(frontier), &query, observer)?;
        let mut facts = BTreeMap::new();
        for item in &page.items {
            let fact = nexus::Fact::from_value(item)?;
            facts.insert(model_key(&fact.subject, &fact.predicate), fact.value);
        }
        Ok(LightweightModel {
            rng_state: spec.seed,
            spec,
            observer: observer.id.clone(),
            frontier: frontier.clone(),
            facts,
            sampled: BTreeMap::new(),
            rng_draws: 0,
            transitions: 0,
            undo_log: Vec::new(),
        })
    }

    /// The frontier the root was read at.
    pub fn frontier(&self) -> &nexus::Frontier {
        &self.frontier
    }

    /// The model's value for a key: what was read, else what was supposed.
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.facts.get(key).or_else(|| self.sampled.get(key))
    }

    fn int(&self, key: &str) -> Option<i64> {
        self.value(key).and_then(Value::as_int)
    }

    fn legal(&self, a: &ModelAction) -> bool {
        a.requires.iter().all(|(k, least)| self.int(k).is_some_and(|v| v >= *least))
    }

    /// `enumerate_actions`: the ids of the declared actions that are legal in this model, at most `limit`.
    pub fn enumerate_actions(&self, limit: usize) -> Vec<String> {
        self.spec.actions.iter().filter(|a| self.legal(a)).take(limit).map(|a| a.id.clone()).collect()
    }

    /// `fork`: an independent child. It starts as this model stands, draws from a stream of its own derived from
    /// `tag`, and has nothing to undo; neither model changes the other.
    pub fn fork(&self, tag: &str) -> LightweightModel {
        let mut child = self.clone();
        let h = json::sha256_hex(format!("{}:{}:{tag}", self.rng_state, self.rng_draws).as_bytes());
        child.rng_state = u64::from_str_radix(&h[..16], 16).unwrap_or(self.rng_state);
        child.rng_draws = 0;
        child.undo_log.clear();
        child
    }

    fn remember(&mut self) {
        self.undo_log.push((self.facts.clone(), self.sampled.clone(), self.rng_state, self.rng_draws, self.transitions));
    }

    /// `apply`: a model-local transition, or a rejection that leaves the model as it was (ED-A022).
    pub fn apply(&mut self, action: &str) -> Result<()> {
        let a = self.spec.actions.iter().find(|a| a.id == action).cloned().ok_or_else(|| unknown(action))?;
        if !self.legal(&a) {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("{action} is not legal in this model")));
        }
        let mut next: Vec<(String, i64, bool)> = Vec::new();
        for (key, amount) in &a.changes {
            let read = self.facts.contains_key(key);
            let cur = next.iter().rev().find(|(k, ..)| k == key).map(|(_, v, _)| *v).or_else(|| self.int(key)).ok_or_else(|| unknown(key))?;
            let value = cur.checked_add(*amount).ok_or_else(|| bad("model overflow"))?;
            if value < 0 {
                return Err(NexusError::new(ErrorCode::InsufficientResource, format!("{action} would take {key} below zero")));
            }
            next.push((key.clone(), value, read));
        }
        self.remember();
        for (key, value, read) in next {
            if read { &mut self.facts } else { &mut self.sampled }.insert(key, Value::Int(value));
        }
        self.transitions += 1;
        Ok(())
    }

    /// `undo`: the model as it was before the last apply or sample, its stream and counters included (ED-A022).
    pub fn undo(&mut self) -> Result<()> {
        let (facts, sampled, state, draws, transitions) = self.undo_log.pop().ok_or_else(|| NexusError::new(ErrorCode::InvalidTransition, "nothing to undo"))?;
        (self.facts, self.sampled, self.rng_state, self.rng_draws, self.transitions) = (facts, sampled, state, draws, transitions);
        Ok(())
    }

    fn draw(&mut self, bound: u64) -> u64 {
        let mut s = crate::state::RngStream { state: self.rng_state, draws: self.rng_draws };
        let x = s.below(bound);
        (self.rng_state, self.rng_draws) = (s.state, s.draws);
        x
    }

    /// `sample`: supposes a value for each declared unknown the observer could not read, drawn from the values it
    /// could have with the model's own stream (E10.3). What is supposed is kept apart from what was read, and is
    /// never an observation of the world. Returns what was supposed, in key order.
    pub fn sample(&mut self) -> Result<Vec<(String, Value)>> {
        let open: Vec<(String, Vec<Value>)> = self.spec.unknowns.iter().filter(|(k, _)| !self.facts.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        if open.is_empty() {
            return Err(NexusError::new(ErrorCode::Unsupported, "the model declares nothing the observer cannot read"));
        }
        self.remember();
        let mut out = Vec::new();
        for (key, pool) in open {
            let v = pool[self.draw(pool.len() as u64) as usize].clone();
            self.sampled.insert(key.clone(), v.clone());
            out.push((key, v));
        }
        Ok(out)
    }

    /// `observe`: the model as its observer may see it: whose it is, the frontier it was read at, what was read
    /// and what was supposed.
    pub fn observe(&self) -> Value {
        Value::map([
            ("observer", self.observer.as_str().into()),
            ("tick", self.frontier.tick.into()),
            ("revision", self.frontier.revision.0.as_str().into()),
            ("cursor", (self.frontier.cursor as i64).into()),
            ("facts", Value::Map(self.facts.clone())),
            ("sampled", Value::Map(self.sampled.clone())),
        ])
    }

    /// `evaluate`: the declared objective, a weighted sum of the model's integers. A key the model has no integer
    /// for counts nothing.
    pub fn evaluate(&self) -> i64 {
        self.spec.objective.iter().map(|(k, w)| self.int(k).unwrap_or(0).saturating_mul(*w)).fold(0i64, i64::saturating_add)
    }

    /// `terminal`: the first declared terminal condition that holds, with the modelled result, or `None`.
    pub fn terminal(&self) -> Option<Value> {
        self.spec.terminal_at_or_below.iter().find(|(k, bound)| self.int(k).is_some_and(|v| v <= *bound)).map(|(k, bound)| {
            Value::map([("key", k.as_str().into()), ("bound", (*bound).into()), ("value", self.int(k).unwrap_or(0).into()), ("result", self.evaluate().into())])
        })
    }

    /// `hash`: the canonical identity of the model: what it holds and where its stream stands.
    pub fn hash(&self) -> String {
        let v = Value::map([
            ("model_version", self.spec.version.as_str().into()),
            ("observation", self.observe()),
            ("rng_state", (self.rng_state as i64).into()),
            ("rng_draws", (self.rng_draws as i64).into()),
        ]);
        json::hash(&v)
    }

    /// The draws taken from the model's own stream.
    pub fn rng_draws(&self) -> u64 {
        self.rng_draws
    }

    /// `release`: gives the model up and says what it did.
    pub fn release(self) -> Value {
        Value::map([("model_version", self.spec.version.as_str().into()), ("transitions", (self.transitions as i64).into()), ("draws", (self.rng_draws as i64).into())])
    }
}
