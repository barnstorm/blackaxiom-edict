//! EDICT and the shared vocabulary (NEXUS specification 15; authoring guidance 6, AA-020 to AA-028).
//!
//! Three things, and no more:
//! - the names the engine itself defines, as a `nexus::Vocabulary` ([`builtin_vocabulary`]);
//! - every use of a shared name in a world package ([`WorldPackage::references`]);
//! - a check of those uses against a vocabulary when a package is loaded
//!   ([`WorldPackage::from_value_with_vocabulary`]).
//!
//! This module lists names and looks them up. It does not change what a package means or what a world does, and
//! a package loads without any vocabulary exactly as before: the engine runs alone.
//!
//! What counts as a shared name here: entity types, attributes, resources, units, relationship kinds and
//! dimensions, fact predicates, commands and content actions, event types, capabilities, authority scopes and
//! observer policies. Identifiers of single records (an entity, an account, a place, a fact) and names private to
//! the engine (rules, projections, end-of-tick conditions, report templates, goals, random streams, record
//! collections and their fields) are not shared names and are not listed.

use crate::domain::{BELIEF_POLICY_PREFIX, INDIVIDUAL_TYPE};
use crate::initial::{key_of, InitialRecords, INITIAL_COLLECTIONS};
use crate::ops::EMIT;
use crate::package::WorldPackage;
use crate::rules::{Code, Content, Effect, Expr, RuleTrigger, DEFAULT_UNIT};
use crate::schema::{self, CommandSpec, EventSpec, NameShape};
use nexus::ownership::family;
use nexus::{ErrorCode, Intent, NexusError, Reference, Result, Symbol, SymbolKind, Value, Vocabulary};
use std::collections::{BTreeMap, BTreeSet};

/// The owner of every name the engine itself defines.
pub const OWNER: &str = "edict:core";

/// The owner of the topology capability names: the kinds of space a world can serve (ANIMUS 6.4). The world
/// knows and describes its facts, so the names are the world's and not agency's (D6 follow-up, ruled
/// 2026-12-04). A world advertises which of them it serves; the contract's queries for them are not answered yet.
pub const TOPOLOGY_OWNER: &str = "edict:topology";

/// The kinds of topology a world can serve, as `capability` names a world advertises and a consumer asks for.
pub mod topology {
    pub const LOCATIONS: &str = "topology.locations";
    pub const CONNECTIVITY: &str = "topology.connectivity";
    pub const ROUTE: &str = "topology.route";
    pub const PROXIMITY: &str = "topology.proximity";
    pub const CONDITIONS: &str = "topology.conditions";
    pub const OPPORTUNITIES: &str = "topology.opportunities";
}

/// Fields of the engine's domain records that hold a shared name: `(collection, field, kind)`. A record query
/// that matches one of them against a literal (`{"count": {"collection": "facts", "where": {"predicate": ...}}}`)
/// uses that name.
pub const RECORD_FIELD_SYMBOLS: &[(&str, &str, SymbolKind)] = &[
    ("facts", "predicate", SymbolKind::Predicate),
    ("fact_definitions", "predicate", SymbolKind::Predicate),
    ("dimensions", "name", SymbolKind::Relationship),
    ("relationship_dimensions", "dimension", SymbolKind::Relationship),
    ("commitments", "resource", SymbolKind::Resource),
    ("authority_grants", "action", SymbolKind::Action),
    ("authority_grants", "scope", SymbolKind::AuthorityScope),
];

/// The shared state family (`nexus::ownership::family`) each part of the world's state belongs to: the state's own
/// maps (`entities`, `accounts`, `relationships`) and the record collections commands write. A command's `writes`
/// ([`crate::schema::CommandSpec::writes`]) are the families of what it changes. The engine's own bookkeeping (the
/// clock, identifiers, sequences, random streams, schedules, receipts) and what it derives for itself (projections,
/// end conditions, rule cooldowns, module state) belong to no family: no command asks for them.
pub const RECORD_FAMILIES: &[(&str, &str)] = &[
    ("entities", family::ENTITIES),
    ("individuals", family::ENTITIES),
    ("places", family::ENTITIES),
    ("place_links", family::ENTITIES),
    ("offers", family::ENTITIES),
    ("offer_slots", family::ENTITIES),
    (crate::general::COLLECTIONS, family::ENTITIES),
    (crate::general::INCARNATIONS, family::ENTITIES),
    ("accounts", family::RESOURCES),
    ("commitments", family::RESOURCES),
    ("reservations", family::RESOURCES),
    ("relationships", family::RELATIONSHIPS),
    ("dimensions", family::RELATIONSHIPS),
    ("relationship_dimensions", family::RELATIONSHIPS),
    ("institutions", family::INSTITUTIONS),
    ("memberships", family::MEMBERSHIPS),
    ("offices", family::OFFICES),
    ("appointments", family::OFFICES),
    ("authority_grants", family::CAPABILITIES),
    ("holds", family::CAPABILITIES),
    (crate::general::ACTIVE_RULES, family::CAPABILITIES),
    ("fact_definitions", family::FACTS),
    ("facts", family::FACTS),
    ("channels", family::FACTS),
    ("pending_deliveries", family::FACTS),
    ("beliefs", family::BELIEFS),
    ("goals", family::GOALS),
    ("external_tasks", family::HISTORY),
    ("scheduled_actions", family::HISTORY),
    ("deferred_intents", family::HISTORY),
    (crate::general::WINDOWS, family::HISTORY),
    (crate::general::PENDING, family::HISTORY),
];

fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Map(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn field_type(kind: &str) -> nexus::FieldType {
    match kind {
        "bool" => nexus::FieldType::Bool,
        "integer" | "quantity" => nexus::FieldType::Int,
        "string" | "new_id" => nexus::FieldType::String,
        "entity" | "individual" | "account" | "relationship" | "record" => nexus::FieldType::Entity,
        "entity_type" | "resource" | "relationship_kind" | "dimension" | "event_type" | "predicate" | "action" | "authority_scope" => nexus::FieldType::Symbol,
        "string_list" | "capability_list" | "action_list" | "reservation_list" | "belief_list" => nexus::FieldType::List,
        "map" | "attribute_map" => nexus::FieldType::Map,
        "value" | "expression" => nexus::FieldType::Any,
        other => panic!("unmapped EDICT schema kind {other:?}"),
    }
}

fn action_symbol(c: &CommandSpec) -> Symbol {
    let parameters = c
        .params
        .iter()
        .map(|p| {
            let mut entry = vec![("name", p.name.into()), ("type", field_type(p.kind).as_str().into()), ("required", p.required.into())];
            if p.kind == "individual" {
                entry.push(("entity_type", INDIVIDUAL_TYPE.into()));
            }
            object(entry)
        })
        .collect();
    let emits = c.emits.iter().map(|e| Value::from(*e)).collect();
    // The state families the command changes (NEXUS 7, 15): an `authority_scope` NEXUS defines for each. A
    // composition reads them to judge who may ask for the command (`nexus::compose::Composition::declare_operations`):
    // a command that changes only the beliefs or goals the world keeps for agency is an authorised update of an actor's
    // decision state; any other is an action.
    let authority = c.writes.iter().map(|f| Value::from(*f)).collect();
    let definition = object(vec![("parameters", Value::List(parameters)), ("emits", Value::List(emits)), ("authority", Value::List(authority))]);
    builtin(SymbolKind::Action, c.command, definition).with_label(c.summary)
}

fn event_symbol(e: &EventSpec) -> Symbol {
    let fields = e.fields.iter().map(|(name, kind)| object(vec![("name", (*name).into()), ("type", field_type(kind).as_str().into())])).collect();
    builtin(SymbolKind::Event, e.event_type, object(vec![("fields", Value::List(fields))])).with_label(e.summary)
}

fn builtin(kind: SymbolKind, id: &str, definition: Value) -> Symbol {
    Symbol::new(kind, id, OWNER, env!("CARGO_PKG_VERSION"), definition).expect("the engine's own names are well formed")
}

/// Every name the engine itself defines and that content or another part may use, owned by `edict:core` at the
/// crate's version. Built from the catalog in [`crate::schema`] and the engine's constants:
/// - an `action` for each core and society command, with its parameters, the events it can commit and, as its
///   `authority`, the shared state families it changes (NEXUS's `authority_scope` names: the vocabulary resolves with
///   NEXUS's own, [`nexus::builtin_vocabulary`]);
/// - an `event` for each event type the engine commits by itself, with its payload fields;
/// - the `entity_type` of the entity behind an individual;
/// - no `observer_policy`: `public` and `witnessed` are the provider contract's, owned by NEXUS;
/// - the `unit` of a resource whose definition names none.
///
/// The engine defines no resource, attribute, relationship, predicate, authority scope, result type,
/// time type or transition: those are content. The exception is [`topology`]: the six `capability` names of the
/// kinds of space a world can serve, owned by [`TOPOLOGY_OWNER`] as the world's names (D6, ruled 2026-12-04).
pub fn builtin_vocabulary() -> Vocabulary {
    let mut v = Vocabulary::new();
    let mut define = |s: Symbol| v.define(s).expect("the engine's own names do not conflict");
    for c in schema::CORE_COMMANDS.iter().chain(schema::SOCIETY_COMMANDS.iter()).chain(schema::GENERAL_COMMANDS.iter()) {
        define(action_symbol(c));
    }
    for e in schema::CORE_EVENTS.iter().chain(schema::SOCIETY_EVENTS.iter()).chain(schema::GENERAL_EVENTS.iter()) {
        define(event_symbol(e));
    }
    define(builtin(SymbolKind::EntityType, INDIVIDUAL_TYPE, object(vec![])).with_label("An entity that can hold goals, beliefs, resources and relationships"));
    define(builtin(SymbolKind::Unit, DEFAULT_UNIT, object(vec![])).with_label("The unit of a resource that names none"));
    // The kinds of topology a world can serve (ANIMUS 6.4), as `capability` names a world advertises and a
    // consumer asks for. The world knows and describes its facts, so the names are the world's (D6, ruled
    // 2026-12-04). Which kinds this engine serves it advertises through the contract; it answers none yet.
    for (name, label) in [
        (topology::LOCATIONS, "Semantic locations and containment"),
        (topology::CONNECTIVITY, "Connectivity and traversal cost"),
        (topology::ROUTE, "Route estimation and route validation"),
        (topology::PROXIMITY, "Spatial queries and proximity"),
        (topology::CONDITIONS, "Environmental conditions"),
        (topology::OPPORTUNITIES, "Resource availability and interaction opportunities"),
    ] {
        let symbol = Symbol::new(SymbolKind::Capability, name, TOPOLOGY_OWNER, env!("CARGO_PKG_VERSION"), object(vec![]))
            .expect("a topology name is well formed")
            .with_label(label);
        define(symbol);
    }
    v
}

/// Collects references in the order they are met, each `(kind, name, place)` once.
struct Collector<'a> {
    content: &'a Content,
    out: Vec<Reference>,
    seen: BTreeSet<(SymbolKind, String, String)>,
}

impl<'a> Collector<'a> {
    fn new(content: &'a Content) -> Self {
        Collector { content, out: Vec::new(), seen: BTreeSet::new() }
    }

    fn name(&mut self, kind: SymbolKind, name: &str, at: &str) {
        // `*` stands for every operation. A belief policy is made by the engine for one holder: it is that
        // holder's identifier, not a shared name.
        let skip = name.is_empty() || (kind == SymbolKind::Action && name == "*") || (kind == SymbolKind::ObserverPolicy && name.starts_with(BELIEF_POLICY_PREFIX));
        if !skip && self.seen.insert((kind, name.to_string(), at.to_string())) {
            self.out.push(Reference::new(kind, name, at));
        }
    }

    /// The names a literal value gives in a position that holds names of `kind`.
    fn literal(&mut self, (kind, shape): (SymbolKind, NameShape), v: &Value, at: &str) {
        match (shape, v) {
            (NameShape::One, Value::Str(name)) => self.name(kind, name, at),
            (NameShape::List, Value::List(l)) => l.iter().filter_map(Value::as_str).for_each(|name| self.name(kind, name, at)),
            (NameShape::Keys, Value::Map(m)) => m.keys().for_each(|name| self.name(kind, name, at)),
            (NameShape::ListField(field), Value::List(l)) => l.iter().filter_map(|x| x.get(field).and_then(Value::as_str)).for_each(|name| self.name(kind, name, at)),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr, at: &str) {
        match e {
            Expr::Lit(_) | Expr::EventField(_) | Expr::Rand(..) => {}
            Expr::Attr(entity, key) | Expr::Derived(entity, key) => {
                self.expr(entity, at);
                self.name(SymbolKind::Attribute, key, at);
            }
            Expr::Balance(account, resource) => {
                self.expr(account, at);
                self.name(SymbolKind::Resource, resource, at);
            }
            Expr::MapOf(m) => m.values().for_each(|x| self.expr(x, at)),
            Expr::Call(_, args) => args.iter().for_each(|x| self.expr(x, at)),
            Expr::Record { id, .. } => self.expr(id, at),
            Expr::Dimension { from, to, name } => {
                self.expr(from, at);
                self.expr(to, at);
                self.name(SymbolKind::Relationship, name, at);
            }
            Expr::Belief { holder, fact } => {
                self.expr(holder, at);
                self.expr(fact, at);
            }
            Expr::Query { collection, filter, .. } => {
                for (field, x) in filter {
                    if let (Some((_, _, kind)), Expr::Lit(Value::Str(name))) = (RECORD_FIELD_SYMBOLS.iter().find(|(c, f, _)| c == collection && f == field), x) {
                        self.name(*kind, name, at);
                    }
                    self.expr(x, at);
                }
            }
        }
    }

    /// Arguments of `command` given as expressions: a rule's or an action's effect, or an action's parameters.
    /// A name is collected where it is written out; a computed argument names nothing that can be read here.
    fn arguments(&mut self, command: &str, args: &BTreeMap<String, Code>, at: &str) {
        for (param, e) in args {
            if let Some(symbol) = schema::param_symbol(command, param) {
                match &**e {
                    Expr::Lit(v) => self.literal(symbol, v, at),
                    // `{"map": {name: expression}}` builds an object whose keys are written out.
                    Expr::MapOf(m) if symbol.1 == NameShape::Keys => m.keys().for_each(|name| self.name(symbol.0, name, at)),
                    _ => {}
                }
            }
            self.expr(e, at);
        }
    }

    fn effects(&mut self, effects: &[Effect], at: &str) {
        for fx in effects {
            self.name(SymbolKind::Action, &fx.op_type, at);
            self.arguments(&fx.op_type, &fx.args, at);
        }
    }

    fn content(&mut self) {
        let c = self.content;
        for r in &c.resources {
            self.name(SymbolKind::Resource, r, &format!("resources/{r}"));
        }
        for d in c.resource_defs.values() {
            let at = format!("resource_defs/{}", d.id);
            self.name(SymbolKind::Resource, &d.id, &at);
            self.name(SymbolKind::Unit, &d.unit, &at);
        }
        for r in &c.rules {
            let at = format!("rules/{}", r.id);
            match &r.trigger_kind {
                RuleTrigger::Event(event_type) | RuleTrigger::StateTransition { event_type } => self.name(SymbolKind::Event, event_type, &at),
                // A scheduled rule names nothing. The name of a host trigger is left out: see the module's report.
                RuleTrigger::Scheduled { .. } | RuleTrigger::Host(_) => {}
            }
            if let Some(condition) = &r.condition {
                self.expr(condition, &at);
            }
            self.effects(&r.effects, &at);
        }
        for a in &c.actions {
            let at = format!("actions/{}", a.id);
            self.name(SymbolKind::Action, &a.id, &at);
            self.name(SymbolKind::Action, &a.command, &at);
            // An action that only emits, and gives no event type, commits an event named after itself.
            if a.command == EMIT && !a.parameters.contains_key("event_type") {
                self.name(SymbolKind::Event, &a.id, &at);
            }
            for capability in &a.required_capabilities {
                self.name(SymbolKind::Capability, capability, &at);
            }
            if let Some(precondition) = &a.precondition {
                self.expr(precondition, &at);
            }
            self.arguments(&a.command, &a.parameters, &at);
            self.effects(&a.effects, &at);
        }
        for p in &c.projections {
            self.expr(&p.expr, &format!("projections/{}", p.id));
        }
        for x in &c.conditions {
            self.expr(&x.when, &format!("conditions/{}", x.id));
        }
        for t in &c.witnessed_events {
            self.name(SymbolKind::Event, t, &format!("witnessed_events/{t}"));
        }
        for r in &c.reports {
            self.name(SymbolKind::Event, &r.event_type, &format!("reports/{}", r.id));
        }
    }

    /// The names in the parameters of `command` at `at`: a literal in a parameter that holds names, and the
    /// names inside an expression parameter (a goal's condition is kept as written and evaluated later).
    fn command_parameters(&mut self, command: &str, params: &Value, at: &str) {
        let Some(spec) = schema::command(command) else { return };
        for (param, v) in params.as_map().into_iter().flatten() {
            if let Some(symbol) = schema::param_symbol(command, param) {
                self.literal(symbol, v, at);
            }
            if spec.params.iter().any(|p| p.name == param && p.kind == "expression") {
                if let Ok(e) = Expr::parse(v) {
                    self.expr(&e, at);
                }
            }
        }
    }

    fn setup(&mut self, commands: &[Intent]) {
        for i in commands {
            let at = format!("setup/{}", i.operation_id);
            self.name(SymbolKind::Action, &i.action_type, &at);
            // A setup command may name a content action; its parameters are then those of the action's command.
            let command = self.content.actions.iter().find(|a| a.id == i.action_type).map_or(i.action_type.as_str(), |a| a.command.as_str());
            self.command_parameters(command, &i.parameters, &at);
        }
    }

    /// The names in the initial records, at `initial_records/<collection>/<key>`. A record uses its command's
    /// parameter names, so it names what the command names; an account's `balances` name their resources.
    fn initial(&mut self, initial: &InitialRecords) {
        for c in INITIAL_COLLECTIONS {
            for entry in initial.entries(c.collection) {
                let key = key_of(c, entry).expect("an entry is checked when it is added");
                let at = format!("initial_records/{}/{}", c.collection, key);
                self.command_parameters(c.command, entry, &at);
                if let Some(b) = entry.get("balances").and_then(Value::as_map) {
                    for resource in b.keys() {
                        self.name(SymbolKind::Resource, resource, &at);
                    }
                }
            }
        }
    }
}

impl Content {
    /// Every use of a shared name in the content, in the order of the manifest's sections: `resources`,
    /// `resource_defs`, `rules`, `actions`, `projections`, `conditions`, `witnessed_events`, `reports`. Each
    /// reference says where it is used as `<section>/<definition id>`.
    pub fn references(&self) -> Vec<Reference> {
        let mut c = Collector::new(self);
        c.content();
        c.out
    }
}

impl WorldPackage {
    /// Every use of a shared name in the package: those of its content ([`Content::references`]), then those of
    /// its initial records, at `initial_records/<collection>/<key>`, then those of its setup commands, at
    /// `setup/<operation id>`. A name used several times in one definition or record is listed once for it.
    /// See the module documentation for what is and is not a shared name.
    pub fn references(&self) -> Vec<Reference> {
        let mut c = Collector::new(&self.content);
        c.content();
        c.initial(&self.initial);
        c.setup(&self.setup);
        c.out
    }

    /// Checks every shared name the package uses against `vocabulary`. The vocabulary is taken as given: add
    /// [`builtin_vocabulary`] to it for the engine's own names.
    ///
    /// Fails with `UNKNOWN_REFERENCE` if any name is not in it. The error's details hold `package_id` and
    /// `unresolved`: a list of `{kind, id, at}` for every use of an unknown name, in the order of
    /// [`WorldPackage::references`].
    pub fn check_vocabulary(&self, vocabulary: &Vocabulary) -> Result<()> {
        let unresolved = vocabulary.check(&self.references());
        let Some(first) = unresolved.first() else { return Ok(()) };
        let more = if unresolved.len() > 1 { format!(", and {} more", unresolved.len() - 1) } else { String::new() };
        Err(NexusError::new(
            ErrorCode::UnknownReference,
            format!("{} uses names the vocabulary does not hold: {} {} at {}{more}", self.package_id, first.kind.as_str(), first.id, first.at),
        )
        .with_details(Value::map([
            ("package_id", self.package_id.as_str().into()),
            ("unresolved", Value::List(unresolved.iter().map(Reference::to_value).collect())),
        ])))
    }

    /// [`WorldPackage::from_value`], then [`WorldPackage::check_vocabulary`]: the package loads only if it is
    /// well formed and every shared name it uses is in `vocabulary`.
    pub fn from_value_with_vocabulary(v: &Value, vocabulary: &Vocabulary) -> Result<WorldPackage> {
        let p = WorldPackage::from_value(v)?;
        p.check_vocabulary(vocabulary)?;
        Ok(p)
    }
}
