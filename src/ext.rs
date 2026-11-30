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
// E10.2 & E10.3: Lightweight Hypothetical Model with Undo & Hidden-State Sampling (ED-AT-27, ED-AT-28)
// ============================================================================

/// Compact reversible hypothetical model supporting undo (restoring hash + RNG counter)
/// and belief-based hidden-state sampling without reading concealed truth (E10.2, E10.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightweightModel {
    pub values: BTreeMap<String, i64>,
    pub hidden_pool: Vec<String>,
    pub rng_state: u64,
    pub rng_draws: u64,
    undo_log: Vec<(BTreeMap<String, i64>, Vec<String>, u64, u64)>,
}

impl LightweightModel {
    /// Constructs a model root purely from permitted observations (never copies concealed truth; ED-AT-28).
    pub fn from_permitted_observations(known_values: BTreeMap<String, i64>, unknown_candidates: Vec<String>, seed: u64) -> Self {
        LightweightModel {
            values: known_values,
            hidden_pool: unknown_candidates,
            rng_state: seed,
            rng_draws: 0,
            undo_log: Vec::new(),
        }
    }

    pub fn hash(&self) -> String {
        let v = Value::map([
            ("values", Value::Map(self.values.iter().map(|(k, v)| (k.clone(), Value::Int(*v))).collect())),
            ("hidden_pool", Value::List(self.hidden_pool.iter().map(|s| s.as_str().into()).collect())),
            ("rng_state", (self.rng_state as i64).into()),
            ("rng_draws", (self.rng_draws as i64).into()),
        ]);
        json::hash(&v)
    }

    /// Applies a reversible delta; invalid operations leave the model completely unchanged (ED-A022, ED-AT-27).
    pub fn apply_delta(&mut self, key: &str, delta: i64) -> Result<()> {
        let cur = self.values.get(key).copied().ok_or_else(|| unknown(key))?;
        let next = cur.checked_add(delta).ok_or_else(|| bad("model overflow"))?;
        if next < 0 {
            return Err(NexusError::new(ErrorCode::InsufficientResource, "model value cannot be negative"));
        }
        self.undo_log.push((self.values.clone(), self.hidden_pool.clone(), self.rng_state, self.rng_draws));
        self.values.insert(key.into(), next);
        Ok(())
    }

    /// Samples a hypothetical hidden element from the permitted candidate pool using the model's isolated RNG (ED-AT-28).
    pub fn sample_hidden(&mut self) -> Option<String> {
        if self.hidden_pool.is_empty() {
            return None;
        }
        self.undo_log.push((self.values.clone(), self.hidden_pool.clone(), self.rng_state, self.rng_draws));
        self.rng_draws += 1;
        self.rng_state = self.rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let idx = (self.rng_state % self.hidden_pool.len() as u64) as usize;
        Some(self.hidden_pool.remove(idx))
    }

    /// Undoes the last operation, restoring all state including RNG counters and exact model hash (ED-AT-27).
    pub fn undo(&mut self) -> Result<()> {
        let (vals, pool, rs, rd) = self
            .undo_log
            .pop()
            .ok_or_else(|| NexusError::new(ErrorCode::InvalidTransition, "nothing to undo"))?;
        self.values = vals;
        self.hidden_pool = pool;
        self.rng_state = rs;
        self.rng_draws = rd;
        Ok(())
    }
}
