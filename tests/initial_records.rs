//! The initial state of a world as data, beside the setup command list (spec 21: `create_world` takes
//! "configuration, seed, initial records"; spec 7: the record collections), and the two brought to one world.
//!
//! `initial_records` says what exists and what is true; the engine brings that about as the commands a setup
//! list would hold, so a project gets the same world either way.

use edict::{scenario, InitialRecords, INITIAL_COLLECTIONS, INITIAL_ISSUER, DomainProfile, WorldPackage};
use nexus::json;
use nexus::{ErrorCode, Event, Intent, Reference, Status, Symbol, SymbolKind, Value, Vocabulary};

fn s(x: &str) -> Value {
    x.into()
}

fn intent(id: &str, issuer: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: issuer.into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    }
}

fn def(pairs: &[(&str, Value)]) -> Value {
    Value::Map(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
}

/// Two stores holding one resource, set up by commands only: the shape every package had before initial records.
fn stock_package() -> WorldPackage {
    let mut p = WorldPackage::new("example:stock", "0.1.0", "stock", 7, DomainProfile::Minimal).unwrap();
    p.content.add_resource("example:widget").unwrap();
    for id in ["store:a", "store:b"] {
        p.setup.push(intent(&format!("setup:entity:{id}"), "host:test", "core:create_entity", Value::map([("id", s(id)), ("type", s("example:store"))])));
        p.setup.push(intent(
            &format!("setup:account:{id}"),
            "host:test",
            "core:create_account",
            Value::map([("id", s(&format!("account:{id}"))), ("owner", s(id))]),
        ));
    }
    p.setup.push(intent(
        "setup:stock",
        "host:test",
        "core:produce",
        Value::map([("account", s("account:store:a")), ("resource", s("example:widget")), ("quantity", 12.into())]),
    ));
    p
}

/// A package written before initial records existed keeps its package hash: an old document stores its hash and
/// the loader checks it, so the hashed body of a setup-only package must not change (an empty `initial_records`
/// section is left out of the body).
#[test]
fn a_setup_only_package_keeps_its_package_hash() {
    let stock = stock_package().package_hash();
    let mut reference_pkg = WorldPackage::new("example:exchange_network", "1", "exchange_network", 42, DomainProfile::PersistentSociety).unwrap();
    reference_pkg.content = scenario::content();
    reference_pkg.setup = scenario::setup_commands();
    let reference = reference_pkg.package_hash();
    assert_eq!(stock, "9f1136480a2e18a69d87731e51303fa0656929c5d5973135842416e6422201c3");
    assert_eq!(reference, "bfef73534a95831e23064b49a285edcd93ac494bd9b7d9afcf88dfef586cf28c");
    // And such a package writes no `initial_records` key at all.
    assert!(stock_package().to_value().get("initial_records").is_none());
}

// ---------------------------------------------------------------------------------------------------------
// The yard: one small world, declared as data
// ---------------------------------------------------------------------------------------------------------

const CONTENT: &str = r#"{
  "resources": ["example:grain", "example:coin"],
  "rules": [{
    "id": "example:well_stocked",
    "trigger": "resource.produced",
    "condition": {"op": "ge", "args": [{"balance": {"account": {"event_field": "account"}, "resource": "example:grain"}}, 10]},
    "effects": [{"type": "core:emit", "args": {"event_type": "example:well_stocked"}}]
  }]
}"#;

/// What exists and is true at the start: the stores, the places, the people, the guild and its office, what is
/// held, owed, believed, wanted, allowed, offered, held back and asked of the host.
const YARD: &str = r#"{
  "entities": [
    {"id": "store:a", "type": "example:store", "attrs": {"example:open": true}}
  ],
  "places": [
    {"id": "place:region", "name": "Region", "capacity": 100},
    {"id": "place:yard", "name": "Yard", "parent": "place:region", "capacity": 10}
  ],
  "place_links": [
    {"from": "place:region", "to": "place:yard", "cost": 2, "bidirectional": true}
  ],
  "individuals": [
    {"id": "person:keeper", "display_name": "Keeper", "place": "place:yard", "capabilities": ["example:carry"], "attributes": {"example:strength": 3}},
    {"id": "person:hand", "display_name": "Hand", "place": "place:yard"}
  ],
  "institutions": [
    {"id": "guild:1", "name": "Guild", "charter": {"appointment_procedure": "automatic"}}
  ],
  "memberships": [
    {"institution": "guild:1", "individual": "person:keeper", "weight": 2}
  ],
  "offices": [
    {"id": "office:1", "institution": "guild:1", "title": "Master", "required_capabilities": ["example:carry"]}
  ],
  "appointments": [
    {"office": "office:1", "individual": "person:keeper"}
  ],
  "accounts": [
    {"id": "account:store:a", "owner": "store:a", "balances": {"example:grain": 12}},
    {"id": "account:keeper", "owner": "person:keeper", "balances": {"example:coin": 5}}
  ],
  "relationships": [
    {"id": "rel:1", "kind": "example:supplies", "from": "person:keeper", "to": "store:a"}
  ],
  "dimensions": [
    {"name": "example:trust", "min": 0, "max": 1000, "initial": 500}
  ],
  "relationship_dimensions": [
    {"from": "person:hand", "to": "person:keeper", "dimension": "example:trust", "value": 700}
  ],
  "fact_definitions": [
    {"predicate": "example:inspected", "cardinality": "one", "kind": "current"}
  ],
  "facts": [
    {"id": "fact:1", "subject": "store:a", "predicate": "example:inspected", "value": true}
  ],
  "beliefs": [
    {"holder": "person:keeper", "fact": "fact:1", "confidence": 800, "source": "self"}
  ],
  "goals": [
    {"individual": "person:keeper", "name": "stocked", "condition": {"op": "ge", "args": [{"balance": {"account": "account:store:a", "resource": "example:grain"}}, 10]}}
  ],
  "commitments": [
    {"id": "commitment:1", "debtor": "person:keeper", "creditor": "person:hand", "resource": "example:grain", "quantity": 1, "status": "accepted"}
  ],
  "authority_grants": [
    {"id": "grant:1", "subject": "person:keeper", "action": "example:restock", "effect": "allow", "scope": "example:stockroom"}
  ],
  "channels": [
    {"id": "channel:1", "delay": 1, "reliability": 900}
  ],
  "offers": [
    {"id": "offer:haul", "place": "place:yard", "action": "example:haul"}
  ],
  "holds": [
    {"id": "hold:1", "entity": "store:a", "holder": "host:test", "refuses": ["core:archive_entity"]}
  ],
  "external_tasks": [
    {"id": "task:1", "kind": "delivery", "reservations": [{"account": "account:store:a", "resource": "example:grain", "quantity": 2}]}
  ]
}"#;

fn document(initial: &str, setup: Option<&str>) -> Value {
    json::parse(&format!(
        r#"{{
          "format": "edict.world_package", "format_version": 1, "engine_version": "0.1.0",
          "package_id": "example:yard", "version": "0.1.0",
          "world": {{"world_id": "yard", "seed": 7, "profile": "persistent_society"}},
          "content": {CONTENT},
          "initial_records": {initial}{}
        }}"#,
        setup.map_or(String::new(), |s| format!(r#", "setup": {s}"#))
    ))
    .unwrap()
}

fn yard_as_data() -> WorldPackage {
    WorldPackage::from_value(&document(YARD, None)).unwrap()
}

/// The yard as an author would have written it before: the same records as commands, in order, with the ids the
/// engine gives the records it lowers (`initial:<collection>:<key>`), the issuer it submits them under, and
/// nothing else. Written out by hand, not through the engine, so the comparison is with a real setup list.
fn yard_commands(issuer: &str, prefix: &str) -> Vec<Intent> {
    let mut v = Vec::new();
    let mut push = |key: &str, ty: &str, p: Value| v.push(intent(&format!("{prefix}{key}"), issuer, ty, p));
    push("entities:store:a", "core:create_entity", def(&[("id", s("store:a")), ("type", s("example:store")), ("attrs", def(&[("example:open", true.into())]))]));
    push("places:place:region", "core:create_place", def(&[("id", s("place:region")), ("name", s("Region")), ("capacity", 100.into())]));
    push("places:place:yard", "core:create_place", def(&[("id", s("place:yard")), ("name", s("Yard")), ("parent", s("place:region")), ("capacity", 10.into())]));
    push("place_links:place:region:place:yard", "core:link_places", def(&[("from", s("place:region")), ("to", s("place:yard")), ("cost", 2.into()), ("bidirectional", true.into())]));
    push(
        "individuals:person:keeper",
        "core:create_individual",
        def(&[
            ("id", s("person:keeper")),
            ("display_name", s("Keeper")),
            ("place", s("place:yard")),
            ("capabilities", Value::List(vec![s("example:carry")])),
            ("attributes", def(&[("example:strength", 3.into())])),
        ]),
    );
    push("individuals:person:hand", "core:create_individual", def(&[("id", s("person:hand")), ("display_name", s("Hand")), ("place", s("place:yard"))]));
    push("institutions:guild:1", "core:create_institution", def(&[("id", s("guild:1")), ("name", s("Guild")), ("charter", def(&[("appointment_procedure", s("automatic"))]))]));
    push("memberships:guild:1:person:keeper", "core:add_member", def(&[("institution", s("guild:1")), ("individual", s("person:keeper")), ("weight", 2.into())]));
    push(
        "offices:office:1",
        "core:create_office",
        def(&[("id", s("office:1")), ("institution", s("guild:1")), ("title", s("Master")), ("required_capabilities", Value::List(vec![s("example:carry")]))]),
    );
    push("appointments:office:1:person:keeper", "core:appoint", def(&[("office", s("office:1")), ("individual", s("person:keeper"))]));
    push("accounts:account:store:a", "core:create_account", def(&[("id", s("account:store:a")), ("owner", s("store:a"))]));
    push(
        "accounts:account:store:a:example:grain",
        "core:produce",
        def(&[("account", s("account:store:a")), ("resource", s("example:grain")), ("quantity", 12.into())]),
    );
    push("accounts:account:keeper", "core:create_account", def(&[("id", s("account:keeper")), ("owner", s("person:keeper"))]));
    push(
        "accounts:account:keeper:example:coin",
        "core:produce",
        def(&[("account", s("account:keeper")), ("resource", s("example:coin")), ("quantity", 5.into())]),
    );
    push("relationships:rel:1", "core:relate", def(&[("id", s("rel:1")), ("kind", s("example:supplies")), ("from", s("person:keeper")), ("to", s("store:a"))]));
    push("dimensions:example:trust", "core:define_dimension", def(&[("name", s("example:trust")), ("min", 0.into()), ("max", 1000.into()), ("initial", 500.into())]));
    push(
        "relationship_dimensions:person:hand:person:keeper:example:trust",
        "core:set_dimension",
        def(&[("from", s("person:hand")), ("to", s("person:keeper")), ("dimension", s("example:trust")), ("value", 700.into())]),
    );
    push(
        "fact_definitions:example:inspected",
        "core:define_fact",
        def(&[("predicate", s("example:inspected")), ("cardinality", s("one")), ("kind", s("current"))]),
    );
    push("facts:fact:1", "core:assert_fact", def(&[("id", s("fact:1")), ("subject", s("store:a")), ("predicate", s("example:inspected")), ("value", true.into())]));
    push("beliefs:person:keeper:fact:1", "core:set_belief", def(&[("holder", s("person:keeper")), ("fact", s("fact:1")), ("confidence", 800.into()), ("source", s("self"))]));
    push(
        "goals:person:keeper:stocked",
        "core:set_goal",
        def(&[
            ("individual", s("person:keeper")),
            ("name", s("stocked")),
            ("condition", json::parse(r#"{"op": "ge", "args": [{"balance": {"account": "account:store:a", "resource": "example:grain"}}, 10]}"#).unwrap()),
        ]),
    );
    push(
        "commitments:commitment:1",
        "core:create_commitment",
        def(&[("id", s("commitment:1")), ("debtor", s("person:keeper")), ("creditor", s("person:hand")), ("resource", s("example:grain")), ("quantity", 1.into())]),
    );
    push("commitments:commitment:1:accepted", "core:transition_commitment", def(&[("commitment", s("commitment:1")), ("to", s("accepted"))]));
    push(
        "authority_grants:grant:1",
        "core:grant_authority",
        def(&[("id", s("grant:1")), ("subject", s("person:keeper")), ("action", s("example:restock")), ("effect", s("allow")), ("scope", s("example:stockroom"))]),
    );
    push("channels:channel:1", "core:create_channel", def(&[("id", s("channel:1")), ("delay", 1.into()), ("reliability", 900.into())]));
    push("offers:offer:haul", "core:offer_work", def(&[("id", s("offer:haul")), ("place", s("place:yard")), ("action", s("example:haul"))]));
    push(
        "holds:hold:1",
        "core:place_hold",
        def(&[("id", s("hold:1")), ("entity", s("store:a")), ("holder", s("host:test")), ("refuses", Value::List(vec![s("core:archive_entity")]))]),
    );
    push(
        "external_tasks:task:1",
        "core:create_external_task",
        def(&[
            ("id", s("task:1")),
            ("kind", s("delivery")),
            ("reservations", Value::List(vec![def(&[("account", s("account:store:a")), ("resource", s("example:grain")), ("quantity", 2.into())])])),
        ]),
    );
    v
}

fn yard_as_commands(issuer: &str, prefix: &str) -> WorldPackage {
    let mut p = WorldPackage::new("example:yard", "0.1.0", "yard", 7, DomainProfile::PersistentSociety).unwrap();
    p.content = edict::Content::from_manifest(&json::parse(CONTENT).unwrap()).unwrap();
    p.setup = yard_commands(issuer, prefix);
    p
}

fn types(events: &[Event]) -> Vec<&str> {
    events.iter().map(|e| e.event_type.as_str()).collect()
}

/// Rule (1): the same state results whichever way a project declares it. With the records' own ids and issuer
/// the setup list is exactly what the engine lowers the data to, so the state hash and the journal (every
/// event, its id, its causes and the command it came from) are the same.
#[test]
fn the_same_world_declared_as_data_and_as_commands_has_the_same_hash_and_events() {
    let data = yard_as_data();
    assert_eq!(data.commands(), yard_commands(INITIAL_ISSUER, "initial:"), "the data lowers to the setup list an author would write");
    let (a, b) = (data.instantiate(false).unwrap(), yard_as_commands(INITIAL_ISSUER, "initial:").instantiate(false).unwrap());
    assert_eq!(a.tick(), 1);
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(a.journal_hash(), b.journal_hash());
    assert_eq!(types(a.events()), types(b.events()));
    assert_eq!(a.events().iter().map(Event::to_value).collect::<Vec<_>>(), b.events().iter().map(Event::to_value).collect::<Vec<_>>());
    // The records exist, with what they hold, owe, believe and allow; the rule reacted; the goal was met.
    assert_eq!(a.state().accounts["account:store:a"].balance("example:grain"), 12);
    assert_eq!(a.state().accounts["account:store:a"].available("example:grain"), 10, "the task holds 2 of the 12");
    assert_eq!(a.state().rec("commitments", "commitment:1").unwrap().get("status"), Some(&s("accepted")));
    assert_eq!(a.state().rec("beliefs", "belief:person:keeper:fact:1").unwrap().get("confidence"), Some(&800.into()));
    assert_eq!(a.state().rec("offices", "office:1").unwrap().get("holder"), Some(&s("person:keeper")));
    assert_eq!(a.state().rec("relationship_dimensions", "dim:example:trust:person:hand>person:keeper").unwrap().get("value"), Some(&700.into()));
    assert!(types(a.events()).contains(&"example:well_stocked"), "the rule reacted to the opening stock");
    assert!(types(a.events()).contains(&"goal.completed"), "the goal was met at the decision phase");
    a.check_invariants().unwrap();
    b.check_invariants().unwrap();

    // A setup list with ids and an issuer of its own makes the same world: the same records, the same history
    // but for the command ids the receipts and the correlations name.
    let c = yard_as_commands("host:test", "setup:").instantiate(false).unwrap();
    assert_ne!(c.state_hash(), a.state_hash(), "the receipts hold the command ids");
    assert_eq!(c.state().entities, a.state().entities);
    assert_eq!(c.state().accounts, a.state().accounts);
    assert_eq!(c.state().relationships, a.state().relationships);
    // The records are the same but for one field: a grant identifies its grantor (spec 10.4), which is the
    // issuer of the grant command when none is named, so the two hosts' grants name each of them. Before
    // BA-CAR-002 ED-R02.T1 the issuer left no trace in the state; the meaning after is that a grant says who
    // gave it.
    let without_grantor = |records: &std::collections::BTreeMap<String, std::sync::Arc<std::collections::BTreeMap<String, std::sync::Arc<Value>>>>| {
        records.iter().filter(|(k, _)| k.as_str() != "authority_grants").map(|(k, v)| (k.clone(), (**v).clone())).collect::<Vec<_>>()
    };
    assert_eq!(without_grantor(&c.state().records), without_grantor(&a.state().records));
    let grantors = |w: &edict::World| w.state().recs("authority_grants").map(|(_, g)| g.get("grantor").cloned()).collect::<Vec<_>>();
    assert_eq!(grantors(&a), vec![Some(s(INITIAL_ISSUER))]);
    assert_eq!(grantors(&c), vec![Some(s("host:test"))]);
    // The history too, but for the grant event's `grantor`, which names the host that gave the grant.
    let history = |w: &edict::World| {
        w.events()
            .iter()
            .map(|e| {
                let mut payload = e.payload.clone();
                if e.event_type == "authority.granted" {
                    if let Value::Map(m) = &mut payload {
                        m.remove("grantor");
                    }
                }
                (e.event_type.clone(), e.tick, e.subject_ids.clone(), payload)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(history(&c), history(&a));
}

/// The records lower to one command list in a fixed order (what depends on what comes first), and `commands()`
/// of the package is that list followed by `setup`. This is the contract an authoring tool can rely on.
#[test]
fn the_records_lower_to_a_fixed_command_list_that_setup_follows() {
    let p = yard_as_data();
    assert_eq!(INITIAL_ISSUER, "host:initial_records");
    let commands = p.commands();
    let ids: Vec<&str> = commands.iter().map(|c| c.operation_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "initial:entities:store:a",
            "initial:places:place:region",
            "initial:places:place:yard",
            "initial:place_links:place:region:place:yard",
            "initial:individuals:person:keeper",
            "initial:individuals:person:hand",
            "initial:institutions:guild:1",
            "initial:memberships:guild:1:person:keeper",
            "initial:offices:office:1",
            "initial:appointments:office:1:person:keeper",
            "initial:accounts:account:store:a",
            "initial:accounts:account:store:a:example:grain",
            "initial:accounts:account:keeper",
            "initial:accounts:account:keeper:example:coin",
            "initial:relationships:rel:1",
            "initial:dimensions:example:trust",
            "initial:relationship_dimensions:person:hand:person:keeper:example:trust",
            "initial:fact_definitions:example:inspected",
            "initial:facts:fact:1",
            "initial:beliefs:person:keeper:fact:1",
            "initial:goals:person:keeper:stocked",
            "initial:commitments:commitment:1",
            "initial:commitments:commitment:1:accepted",
            "initial:authority_grants:grant:1",
            "initial:channels:channel:1",
            "initial:offers:offer:haul",
            "initial:holds:hold:1",
            "initial:external_tasks:task:1",
        ]
    );
    // Every collection is listed once, in the order the commands run, with the command it lowers to.
    let listed: Vec<(&str, &str)> = INITIAL_COLLECTIONS.iter().map(|c| (c.collection, c.command)).collect();
    let used: Vec<&str> = p.initial.collections().collect();
    // Addendum 01's collections, rule instances and windows need content definitions the yard does not have: the
    // duel of tests/general.rs uses them.
    let base: Vec<&str> = listed.iter().filter(|(_, cmd)| !edict::general::is_command(cmd)).map(|(c, _)| *c).collect();
    assert_eq!(used, base, "the yard uses every base collection");
    for (collection, command) in listed {
        assert!(edict::schema::command(command).is_some(), "{collection} lowers to the known command {command}");
    }
}

/// The document round-trips; the section is written only when it says something.
#[test]
fn initial_records_round_trip() {
    let p = yard_as_data();
    let text = json::encode(&p.to_value());
    let q = WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(p.package_hash(), q.package_hash());
    assert_eq!(p.initial, q.initial);
    let (a, b) = (p.instantiate(false).unwrap(), q.instantiate(false).unwrap());
    assert_eq!(a.state_hash(), b.state_hash());
    let doc = p.to_value();
    assert_eq!(doc.get("initial_records").and_then(|v| v.get("entities")).unwrap().as_list().unwrap().len(), 1);
    assert_eq!(InitialRecords::from_value(&Value::Map(Default::default())).unwrap(), InitialRecords::new());
}

/// Both forms can be in one package: the records first, then the commands that do more than state something
/// (here a content action, which the data form does not have).
#[test]
fn records_and_setup_commands_can_be_mixed() {
    let mut p = yard_as_data();
    p.content
        .add_action(&json::parse(
            r#"{"id": "example:restock", "command": "core:produce", "parameters": {"account": "account:store:a", "resource": "example:grain", "quantity": 3}}"#,
        )
        .unwrap())
        .unwrap();
    let mut restock = intent("setup:restock", "host:test", "example:restock", Value::Map(Default::default()));
    restock.actor_ref = Some("person:keeper".into());
    p.setup.push(restock);
    let w = p.instantiate(false).unwrap();
    assert_eq!(w.state().accounts["account:store:a"].balance("example:grain"), 15);
    assert_eq!(w.command_status("setup:restock").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("initial:entities:store:a").unwrap().status, Status::Completed);
    let ats: Vec<String> = p.references().into_iter().map(|r| r.at).collect();
    assert!(ats.iter().any(|a| a == "initial_records/entities/store:a") && ats.iter().any(|a| a == "setup/setup:restock"));
    assert!(ats.iter().filter(|a| a.starts_with("setup/")).all(|a| a == "setup/setup:restock"), "the records are not setup entries");
}

// ---------------------------------------------------------------------------------------------------------
// The shared names the records use
// ---------------------------------------------------------------------------------------------------------

fn triples(refs: &[Reference]) -> Vec<(&str, String, String)> {
    refs.iter().map(|r| (r.kind.as_str(), r.id.clone(), r.at.clone())).collect()
}

fn yard_vocabulary(without: Option<(SymbolKind, &str)>) -> Vocabulary {
    let mut v = Vocabulary::new();
    for sym in nexus::builtin_vocabulary().symbols().chain(edict::builtin_vocabulary().symbols()) {
        if without != Some((sym.kind, sym.id.as_str())) {
            v.define(sym.clone()).unwrap();
        }
    }
    use SymbolKind::*;
    for (kind, id, definition) in [
        (EntityType, "example:store", def(&[])),
        (Attribute, "example:open", def(&[("of", s("example:store"))])),
        (Attribute, "example:strength", def(&[("of", s("individual"))])),
        (Resource, "example:grain", def(&[("unit", s("unit"))])),
        (Resource, "example:coin", def(&[("unit", s("unit"))])),
        (Capability, "example:carry", def(&[])),
        (Relationship, "example:supplies", def(&[])),
        (Relationship, "example:trust", def(&[])),
        (Predicate, "example:inspected", def(&[])),
        (Action, "example:restock", def(&[])),
        (Action, "example:haul", def(&[])),
        (AuthorityScope, "example:stockroom", def(&[])),
        (Event, "example:well_stocked", def(&[])),
    ] {
        if without != Some((kind, id)) {
            v.define(Symbol::new(kind, id, "example:yard", "0.1.0", definition).unwrap()).unwrap();
        }
    }
    v
}

/// Rule (2): the records name shared symbols (entity types, attributes, resources, predicates, relationship
/// kinds, capabilities, actions, authority scopes) where each is written, and the vocabulary check covers them.
#[test]
fn the_records_name_their_symbols_through_references() {
    use SymbolKind::*;
    let p = yard_as_data();
    let refs = p.references();
    #[allow(clippy::type_complexity)]
    let at = |kind: SymbolKind, name: &str| -> Vec<String> {
        refs.iter().filter(|r| r.kind == kind && r.id == name).map(|r| r.at.clone()).collect()
    };
    assert_eq!(at(EntityType, "example:store"), ["initial_records/entities/store:a".to_string()]);
    assert_eq!(at(Attribute, "example:open"), ["initial_records/entities/store:a".to_string()]);
    assert_eq!(at(Attribute, "example:strength"), ["initial_records/individuals/person:keeper".to_string()]);
    // In the order of the package: its content, then its records in the order they lower.
    assert_eq!(
        at(Resource, "example:grain"),
        [
            "resources/example:grain".to_string(),
            "rules/example:well_stocked".to_string(),
            "initial_records/accounts/account:store:a".to_string(),
            "initial_records/goals/person:keeper:stocked".to_string(),
            "initial_records/commitments/commitment:1".to_string(),
            "initial_records/external_tasks/task:1".to_string(),
        ]
    );
    assert_eq!(at(Capability, "example:carry"), ["initial_records/individuals/person:keeper".to_string(), "initial_records/offices/office:1".to_string()]);
    assert_eq!(at(Relationship, "example:supplies"), ["initial_records/relationships/rel:1".to_string()]);
    // The dimension's definition names the kind too, as `core:define_dimension` does.
    assert_eq!(
        at(Relationship, "example:trust"),
        [
            "initial_records/dimensions/example:trust".to_string(),
            "initial_records/relationship_dimensions/person:hand:person:keeper:example:trust".to_string()
        ]
    );
    assert_eq!(
        at(Predicate, "example:inspected"),
        ["initial_records/fact_definitions/example:inspected".to_string(), "initial_records/facts/fact:1".to_string()]
    );
    assert_eq!(at(Action, "example:restock"), ["initial_records/authority_grants/grant:1".to_string()]);
    assert_eq!(at(AuthorityScope, "example:stockroom"), ["initial_records/authority_grants/grant:1".to_string()]);
    assert_eq!(at(Action, "example:haul"), ["initial_records/offers/offer:haul".to_string()]);
    assert_eq!(at(Action, "core:archive_entity"), ["initial_records/holds/hold:1".to_string()]);
    // Every place a record names something is `<section>/<collection>/<key>`.
    for r in refs.iter().filter(|r| r.at.starts_with("initial_records/")) {
        let mut parts = r.at.splitn(3, '/');
        assert_eq!(parts.next(), Some("initial_records"));
        let collection = parts.next().unwrap();
        assert!(INITIAL_COLLECTIONS.iter().any(|c| c.collection == collection), "{}", r.at);
        assert!(!parts.next().unwrap().is_empty());
    }
    // The whole vocabulary: the package loads and is the same package.
    let v = yard_vocabulary(None);
    assert!(v.check(&refs).is_empty(), "{:?}", v.check(&refs));
    let loaded = WorldPackage::from_value_with_vocabulary(&p.to_value(), &v).unwrap();
    assert_eq!(loaded.package_hash(), p.package_hash());
    // One name missing: refused, naming every record that uses it.
    let short = yard_vocabulary(Some((Relationship, "example:trust")));
    let e = WorldPackage::from_value_with_vocabulary(&p.to_value(), &short).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownReference);
    let trust = |at: &str| def(&[("kind", s("relationship")), ("id", s("example:trust")), ("at", s(at))]);
    let unresolved = Value::List(vec![
        trust("initial_records/dimensions/example:trust"),
        trust("initial_records/relationship_dimensions/person:hand:person:keeper:example:trust"),
    ]);
    assert_eq!(e.details.get("unresolved"), Some(&unresolved));
    assert_eq!(
        triples(&short.check(&refs)),
        [
            ("relationship", "example:trust".to_string(), "initial_records/dimensions/example:trust".to_string()),
            ("relationship", "example:trust".to_string(), "initial_records/relationship_dimensions/person:hand:person:keeper:example:trust".to_string())
        ]
    );
}

// ---------------------------------------------------------------------------------------------------------
// Refused at load, naming the entry
// ---------------------------------------------------------------------------------------------------------

fn with_entry(collection: &str, entry: &str) -> Result<WorldPackage, nexus::NexusError> {
    let doc = json::parse(&format!(r#"{{"{collection}": [{entry}]}}"#)).unwrap();
    let mut d = document("{}", None);
    if let Value::Map(m) = &mut d {
        m.insert("initial_records".into(), doc);
    }
    WorldPackage::from_value(&d)
}

#[test]
fn a_malformed_entry_is_refused_at_load_and_named() {
    let cases = [
        ("entities", r#"{"id": "store:a", "type": "example:store", "attributes": {}}"#, "unknown field \"attributes\""),
        ("entities", r#"{"id": "store:a"}"#, "\"type\""),
        ("accounts", r#"{"id": "account:x", "owner": "store:a", "balances": {"example:grain": -1}}"#, "opening balance"),
        ("commitments", r#"{"id": "commitment:1", "debtor": "person:keeper", "creditor": "person:hand", "resource": "example:grain", "quantity": 1, "status": "fulfilled"}"#, "status"),
    ];
    for (collection, entry, expect) in cases {
        let e = with_entry(collection, entry).unwrap_err();
        let where_ = format!("initial_records/{collection}/");
        assert!(e.message.contains(&where_), "{collection}: {}", e.message);
        assert!(e.message.contains(expect), "{collection}: {}", e.message);
    }
    // A record that names something that does not exist is well shaped, so it loads; the world refuses it when
    // it is brought about, naming the command (references are checked as the records are created, as for setup).
    for (collection, entry, command) in [
        ("individuals", r#"{"id": "person:x", "display_name": "X", "place": "place:nowhere"}"#, "initial:individuals:person:x"),
        ("accounts", r#"{"id": "account:x", "owner": "nobody"}"#, "initial:accounts:account:x"),
    ] {
        let e = with_entry(collection, entry).unwrap().instantiate(false).err().expect("must fail");
        assert!(e.message.contains(command), "{collection}: {}", e.message);
    }
    // Unknown collections, non-objects, duplicate ids and colliding command ids.
    let e = with_entry("widgets", r#"{"id": "w"}"#).err().unwrap();
    assert!(e.message.contains("widgets"), "{}", e.message);
    let e = with_entry("entities", r#""store:a""#).err().unwrap();
    assert!(e.message.contains("initial_records/entities"), "{}", e.message);
    let doc = json::parse(r#"{"entities": [{"id": "store:a", "type": "example:store"}, {"id": "store:a", "type": "example:store"}]}"#).unwrap();
    let mut d = document("{}", None);
    if let Value::Map(m) = &mut d {
        m.insert("initial_records".into(), doc);
    }
    let e = WorldPackage::from_value(&d).err().unwrap();
    assert!(e.message.contains("initial_records/entities/store:a") && e.message.contains("store:a already exists"), "{}", e.message);
    let d = document(r#"{"entities": [{"id": "store:a", "type": "example:store"}]}"#, Some(r#"[{"operation_id": "initial:entities:store:a", "issuer_id": "host:test", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "other", "type": "example:store"}}]"#));
    let e = WorldPackage::from_value(&d).err().unwrap();
    assert!(e.message.contains("initial:entities:store:a"), "{}", e.message);
}

#[test]
fn a_society_record_in_a_world_without_the_society_is_refused_at_load() {
    let mut d = document(r#"{"individuals": [{"id": "person:x", "display_name": "X"}]}"#, None);
    if let Value::Map(m) = &mut d {
        m.insert("world".into(), def(&[("world_id", s("yard")), ("seed", 7.into()), ("profile", s("minimal"))]));
    }
    let e = WorldPackage::from_value(&d).err().unwrap();
    assert_eq!(e.code, ErrorCode::MissingCapability);
    assert!(e.message.contains("minimal") && e.message.contains("initial_records/individuals"), "{}", e.message);
    // The same records in a society profile load.
    yard_as_data();
}
