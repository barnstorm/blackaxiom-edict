//! The shared vocabulary as EDICT sees it (NEXUS specification 15; authoring guidance 6, AA-020 to AA-028).
//!
//! The engine's own names are a vocabulary. A world package lists every shared name it uses, and can be checked
//! against a vocabulary when it is loaded. Without a vocabulary the engine loads a package as it always did.

use edict::ops::{COMMAND_TYPES, EMIT};
use edict::vocabulary::{builtin_vocabulary, OWNER, RECORD_FIELD_SYMBOLS, TOPOLOGY_OWNER};
use edict::{scenario, schema, DomainProfile, ResourceDef, WorldPackage};
use nexus::{json, ErrorCode, Intent, Reference, Symbol, SymbolKind, Value, Vocabulary};
use std::collections::{BTreeMap, BTreeSet};

fn intent(id: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    }
}

fn s(x: &str) -> Value {
    x.into()
}

fn def(pairs: &[(&str, Value)]) -> Value {
    Value::Map(pairs.iter().map(|(k, v)| (k.into(), v.clone())).collect())
}

type Triple = (&'static str, String, String);

fn triples(refs: &[Reference]) -> Vec<Triple> {
    refs.iter().map(|r| (r.kind.as_str(), r.id.clone(), r.at.clone())).collect()
}

fn sorted(mut t: Vec<Triple>) -> Vec<Triple> {
    t.sort();
    t
}

/// The built-ins and `own`, leaving one name out.
fn vocabulary_of(own: &[(SymbolKind, &str, Value)], owner: &str, without: Option<(SymbolKind, &str)>) -> Vocabulary {
    let mut v = Vocabulary::new();
    for sym in nexus::builtin_vocabulary().symbols().chain(builtin_vocabulary().symbols()) {
        if without != Some((sym.kind, sym.id.as_str())) {
            v.define(sym.clone()).unwrap();
        }
    }
    for (kind, id, definition) in own {
        if without != Some((*kind, *id)) {
            v.define(Symbol::new(*kind, id, owner, "0.1.0", definition.clone()).unwrap()).unwrap();
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------------------
// The engine's own names
// ---------------------------------------------------------------------------------------------------------

#[test]
fn the_built_in_names_are_a_vocabulary_that_round_trips() {
    let v = builtin_vocabulary();
    assert_eq!(OWNER, "edict:core");
    assert_eq!(TOPOLOGY_OWNER, "edict:topology");
    assert_eq!(env!("CARGO_PKG_VERSION"), edict::state::ENGINE_VERSION, "one version for the crate and the engine");
    for sym in v.symbols() {
        assert!(
            (sym.owner.as_str() == OWNER || sym.owner.as_str() == TOPOLOGY_OWNER) && sym.version.as_str() == env!("CARGO_PKG_VERSION"),
            "{} is owned by {} at {}",
            sym.id,
            sym.owner.as_str(),
            sym.version.as_str()
        );
    }
    // An action's `authority` names NEXUS's state families: alone, those are the only names the engine's vocabulary
    // leaves to another owner, and with NEXUS's own vocabulary nothing is unresolved.
    let families: BTreeSet<&str> = nexus::ownership::family::ALL.into_iter().collect();
    for r in v.unresolved_in_definitions() {
        assert!(r.kind == SymbolKind::AuthorityScope && families.contains(r.id.as_str()), "{r:?}");
    }
    let mut with_nexus = nexus::builtin_vocabulary();
    for sym in v.symbols() {
        with_nexus.define(sym.clone()).unwrap();
    }
    assert!(with_nexus.unresolved_in_definitions().is_empty(), "{:?}", with_nexus.unresolved_in_definitions());

    let file = v.to_file(OWNER, env!("CARGO_PKG_VERSION"));
    let text = json::encode(&file);
    let mut again = Vocabulary::new();
    again.add_file(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(again.hash(), v.hash());
    assert_eq!(json::encode(&again.to_file(OWNER, env!("CARGO_PKG_VERSION"))), text);
    assert_eq!(
        again.local(OWNER).count() + again.local(TOPOLOGY_OWNER).count(),
        v.len(),
        "every built-in is owned by the engine under one of its two owners"
    );
}

#[test]
fn the_built_in_vocabulary_holds_the_catalog_and_nothing_invented() {
    let v = builtin_vocabulary();

    // Every command is an action, with the parameters the catalog gives it.
    let actions: BTreeSet<&str> = v.of_kind(SymbolKind::Action).map(|x| x.id.as_str()).collect();
    let mut commands: BTreeSet<&str> = COMMAND_TYPES.iter().copied().collect();
    commands.insert(EMIT);
    assert_eq!(actions, commands);
    for name in ["core:create_entity", "core:transfer", "core:emit", "core:create_individual", "core:assert_fact", "core:offer_work"] {
        assert!(v.contains(SymbolKind::Action, name), "{name}");
    }
    let param = |action: &str, name: &str| -> Value {
        let a = v.get(SymbolKind::Action, action).unwrap();
        a.definition.get("parameters").and_then(Value::as_list).unwrap().iter().find(|p| p.get("name").and_then(Value::as_str) == Some(name)).cloned().unwrap_or(Value::Null)
    };
    assert_eq!(param("core:transfer", "resource"), def(&[("name", s("resource")), ("type", s("symbol")), ("required", true.into())]));
    assert_eq!(param("core:create_entity", "attrs"), def(&[("name", s("attrs")), ("type", s("map")), ("required", false.into())]));
    assert_eq!(param("core:assert_fact", "predicate"), def(&[("name", s("predicate")), ("type", s("symbol")), ("required", true.into())]));
    assert_eq!(
        param("core:add_member", "individual"),
        def(&[("name", s("individual")), ("type", s("entity")), ("required", true.into()), ("entity_type", s("individual"))])
    );
    let transfer = v.get(SymbolKind::Action, "core:transfer").unwrap();
    assert_eq!(transfer.definition.get("emits"), Some(&Value::List(vec![s("resource.transferred")])));
    assert_eq!(transfer.label.as_deref(), Some("Move a quantity of a resource between two accounts"));

    // Every event the engine commits by itself is an event, with its fields.
    let events: BTreeSet<&str> = v.of_kind(SymbolKind::Event).map(|x| x.id.as_str()).collect();
    let catalog: BTreeSet<&str> = schema::CORE_EVENTS.iter().chain(schema::SOCIETY_EVENTS.iter()).chain(schema::GENERAL_EVENTS.iter()).map(|e| e.event_type).collect();
    assert_eq!(events, catalog);
    for name in [
        "entity.created",
        "resource.transferred",
        "relationship.removed",
        "rule.failed",
        "fact.asserted",
        "individual.arrived",
        "offer.taken",
        "world.condition_met",
        // Committed by the engine and missing from the catalog until now.
        "commitment.accepted",
        "commitment.breached",
        "diagnostic.reactions_deferred",
        "module.effect_failed",
    ] {
        assert!(v.contains(SymbolKind::Event, name), "{name}");
    }
    let created = v.get(SymbolKind::Event, "entity.created").unwrap();
    assert_eq!(
        created.definition.get("fields"),
        Some(&Value::List(vec![
            def(&[("name", s("id")), ("type", s("entity"))]),
            def(&[("name", s("type")), ("type", s("symbol"))]),
            def(&[("name", s("attrs")), ("type", s("map"))]),
        ]))
    );

    // The one entity type the engine creates by itself and its default unit. No observer policy: `public` and
    // `witnessed` are NEXUS's (the provider contract), and the engine defines neither.
    let of = |k: SymbolKind| -> Vec<&str> { v.of_kind(k).map(|x| x.id.as_str()).collect() };
    assert_eq!(of(SymbolKind::EntityType), ["individual"]);
    assert_eq!(of(SymbolKind::ObserverPolicy), Vec::<&str>::new());
    assert_eq!(of(SymbolKind::Unit), ["unit"]);

    // The one exception to "the engine defines no capability": the six topology names a world can serve
    // (ANIMUS 6.4). The world knows and describes its facts, so the names are the world's, owned
    // edict:topology (D6 follow-up, ruled 2026-12-04). Which kinds this engine serves it advertises through
    // the contract; the contract answers none of them yet.
    assert_eq!(of(SymbolKind::Capability), ["topology.conditions", "topology.connectivity", "topology.locations", "topology.opportunities", "topology.proximity", "topology.route"]);
    assert!(v.of_kind(SymbolKind::Capability).all(|s| s.owner == TOPOLOGY_OWNER), "the topology names are the world's, not edict:core's");
    let kinds: BTreeSet<&str> = v.symbols().map(|x| x.kind.as_str()).collect();
    assert_eq!(kinds, BTreeSet::from(["action", "capability", "entity_type", "event", "unit"]));
}

// ---------------------------------------------------------------------------------------------------------
// The names a package uses
// ---------------------------------------------------------------------------------------------------------

/// The fixture of `tests/package.rs`: two stores, one resource, one rule.
fn stock_package() -> WorldPackage {
    let mut p = WorldPackage::new("example:stock", "0.1.0", "stock", 7, DomainProfile::Minimal).unwrap();
    p.content.add_resource("example:widget").unwrap();
    p.content
        .add_rule(
            &json::parse(
                r#"{
                  "id": "example:reorder",
                  "trigger": "resource.transferred",
                  "condition": {"op": "lt", "args": [{"event_field": "from_balance"}, 5]},
                  "effects": [{"type": "core:produce", "args": {"account": {"event_field": "from"}, "resource": "example:widget", "quantity": 10}}]
                }"#,
            )
            .unwrap(),
        )
        .unwrap();
    let mut n = 0;
    let mut push = |ty: &str, v: Value| {
        n += 1;
        p.setup.push(intent(&format!("setup:{n:03}"), ty, v));
    };
    for id in ["store:a", "store:b"] {
        push("core:create_entity", Value::map([("id", s(id)), ("type", s("example:store"))]));
        push("core:create_account", Value::map([("id", s(&format!("account:{id}"))), ("owner", s(id))]));
    }
    push("core:produce", Value::map([("account", s("account:store:a")), ("resource", s("example:widget")), ("quantity", 12.into())]));
    p
}

#[test]
fn a_small_package_lists_exactly_the_names_it_uses_in_order() {
    let got = triples(&stock_package().references());
    let want: Vec<Triple> = [
        ("resource", "example:widget", "resources/example:widget"),
        ("event", "resource.transferred", "rules/example:reorder"),
        ("action", "core:produce", "rules/example:reorder"),
        ("resource", "example:widget", "rules/example:reorder"),
        ("action", "core:create_entity", "setup/setup:001"),
        ("entity_type", "example:store", "setup/setup:001"),
        ("action", "core:create_account", "setup/setup:002"),
        ("action", "core:create_entity", "setup/setup:003"),
        ("entity_type", "example:store", "setup/setup:003"),
        ("action", "core:create_account", "setup/setup:004"),
        ("action", "core:produce", "setup/setup:005"),
        ("resource", "example:widget", "setup/setup:005"),
    ]
    .into_iter()
    .map(|(k, id, at)| (k, id.to_string(), at.to_string()))
    .collect();
    assert_eq!(got, want);
    // Identifiers of single entities and accounts, and the rule's own id, are not shared names.
    assert!(got.iter().all(|(_, id, _)| !id.starts_with("store:") && !id.starts_with("account:") && id != "example:reorder"));
    // The content alone lists the first four.
    assert_eq!(triples(&stock_package().content.references()), want[..4]);
}

/// A depot: every section of a world package, and every kind of shared name a package can use.
fn depot_package() -> WorldPackage {
    let mut p = WorldPackage::new("example:depot", "0.1.0", "depot", 11, DomainProfile::PersistentSociety).unwrap();
    p.content.add_resource("example:grain").unwrap();
    let mut coin = ResourceDef::new("example:coin").unwrap();
    coin.unit = "example:piece".into();
    p.content.add_resource_def(coin).unwrap();
    let rule = |text: &str| json::parse(text).unwrap();
    p.content
        .add_rule(&rule(
            r#"{
              "id": "example:low_stock",
              "trigger": "resource.consumed",
              "condition": {"op": "and", "args": [
                {"op": "lt", "args": [{"balance": {"account": {"event_field": "account"}, "resource": "example:grain"}}, 5]},
                {"op": "eq", "args": [{"attr": {"entity": "store:a", "key": "example:open"}}, true]}]},
              "effects": [{"type": "core:emit", "args": {"event_type": "example:stock_low", "visibility": "witnessed"}}]
            }"#,
        ))
        .unwrap();
    p.content
        .add_rule(&rule(
            r#"{
              "id": "example:flag",
              "trigger": {"state_transition": "example:stock_low"},
              "condition": {"op": "and", "args": [
                {"op": "gt", "args": [{"dimension": {"from": "person:hand", "to": "person:keeper", "name": "example:trust"}}, 100]},
                {"op": "ge", "args": [{"count": {"collection": "facts", "where": {"predicate": "example:inspected"}, "limit": 100}}, 1]}]},
              "effects": [
                {"type": "core:assert_fact", "args": {"subject": "store:a", "predicate": "example:flagged"}},
                {"type": "core:create_entity", "args": {"type": "example:notice", "attrs": {"map": {"example:urgent": true}}}}]
            }"#,
        ))
        .unwrap();
    p.content
        .add_action(&rule(
            r#"{
              "id": "example:restock",
              "command": "core:produce",
              "required_capabilities": ["example:carry"],
              "precondition": {"op": "lt", "args": [{"balance": {"account": {"event_field": "account"}, "resource": "example:grain"}}, 100]},
              "parameters": {"resource": "example:grain", "quantity": 3},
              "effects": [{"type": "core:emit", "args": {"event_type": "example:restocked"}}]
            }"#,
        ))
        .unwrap();
    // An action that only reports: its event takes the action's name.
    p.content.add_action(&rule(r#"{"id": "example:brawl", "command": "core:emit"}"#)).unwrap();
    p.content.add_projection(&rule(r#"{"id": "example:coin_held", "expr": {"balance": {"account": "account:keeper", "resource": "example:coin"}}}"#)).unwrap();
    p.content
        .add_condition(&rule(r#"{"id": "example:store_empty", "when": {"op": "eq", "args": [{"balance": {"account": "account:store:a", "resource": "example:grain"}}, 0]}}"#))
        .unwrap();
    p.content.witnessed_events.insert("example:brawl".into());
    p.content.add_report(&rule(r#"{"id": "example:low_report", "event_type": "example:stock_low", "title": "Stock is low"}"#)).unwrap();

    let list = |l: &[&str]| Value::List(l.iter().map(|x| s(x)).collect());
    let mut push = |id: &str, ty: &str, v: Value| p.setup.push(intent(&format!("setup:{id}"), ty, v));
    push("yard", "core:create_place", Value::map([("id", s("place:yard")), ("name", s("Yard"))]));
    push("store", "core:create_entity", Value::map([("id", s("store:a")), ("type", s("example:store")), ("attrs", def(&[("example:open", true.into())]))]));
    push("store_account", "core:create_account", Value::map([("id", s("account:store:a")), ("owner", s("store:a"))]));
    push(
        "keeper",
        "core:create_individual",
        Value::map([
            ("id", s("person:keeper")),
            ("display_name", s("Keeper")),
            ("place", s("place:yard")),
            ("capabilities", list(&["example:carry"])),
            ("attributes", def(&[("example:strength", 3.into())])),
        ]),
    );
    push("hand", "core:create_individual", Value::map([("id", s("person:hand")), ("display_name", s("Hand")), ("place", s("place:yard"))]));
    push("keeper_account", "core:create_account", Value::map([("id", s("account:keeper")), ("owner", s("person:keeper"))]));
    push("stock", "core:produce", Value::map([("account", s("account:store:a")), ("resource", s("example:grain")), ("quantity", 12.into())]));
    push("pay", "core:produce", Value::map([("account", s("account:keeper")), ("resource", s("example:coin")), ("quantity", 5.into())]));
    push("trust", "core:define_dimension", Value::map([("name", s("example:trust")), ("min", 0.into()), ("max", 1000.into()), ("initial", 500.into())]));
    push("trusts", "core:set_dimension", Value::map([("from", s("person:hand")), ("to", s("person:keeper")), ("dimension", s("example:trust")), ("value", 700.into())]));
    push("supplies", "core:relate", Value::map([("id", s("rel:1")), ("kind", s("example:supplies")), ("from", s("person:keeper")), ("to", s("store:a"))]));
    push("inspected", "core:define_fact", Value::map([("predicate", s("example:inspected"))]));
    push("inspection", "core:assert_fact", Value::map([("id", s("fact:1")), ("subject", s("store:a")), ("predicate", s("example:inspected")), ("value", true.into())]));
    push(
        "grant",
        "core:grant_authority",
        Value::map([("subject", s("person:keeper")), ("action", s("example:restock")), ("effect", s("allow")), ("scope", s("example:stockroom"))]),
    );
    push("offer", "core:offer_work", Value::map([("id", s("offer:haul")), ("place", s("place:yard")), ("action", s("example:haul"))]));
    push("hold", "core:place_hold", Value::map([("id", s("hold:1")), ("entity", s("store:a")), ("holder", s("host:test")), ("refuses", list(&["core:archive_entity"]))]));
    push(
        "owed",
        "core:create_commitment",
        Value::map([("id", s("commitment:1")), ("debtor", s("person:keeper")), ("creditor", s("person:hand")), ("resource", s("example:grain")), ("quantity", 1.into())]),
    );
    push(
        "goal",
        "core:set_goal",
        Value::map([
            ("individual", s("person:keeper")),
            ("name", s("stocked")),
            ("condition", json::parse(r#"{"op": "ge", "args": [{"balance": {"account": "account:store:a", "resource": "example:grain"}}, 1000]}"#).unwrap()),
        ]),
    );
    push(
        "task",
        "core:create_external_task",
        Value::map([
            ("id", s("job:1")),
            ("kind", s("delivery")),
            ("reservations", Value::List(vec![Value::map([("account", s("account:store:a")), ("resource", s("example:grain")), ("quantity", 2.into())])])),
        ]),
    );
    // A content action as a setup command: the keeper restocks the store.
    let mut restock = intent("setup:restock", "example:restock", Value::map([("account", s("account:store:a"))]));
    restock.actor_ref = Some("person:keeper".into());
    p.setup.push(restock);
    p
}

/// The depot's own names, as its author would write them down.
fn depot_names() -> Vec<(SymbolKind, &'static str, Value)> {
    use SymbolKind::*;
    vec![
        (Unit, "example:piece", def(&[])),
        (EntityType, "example:store", def(&[])),
        (EntityType, "example:notice", def(&[])),
        (Attribute, "example:open", def(&[("of", s("example:store")), ("type", s("bool"))])),
        (Attribute, "example:strength", def(&[("of", s("individual")), ("type", s("int"))])),
        (Attribute, "example:urgent", def(&[("of", s("example:notice")), ("type", s("bool"))])),
        (Resource, "example:grain", def(&[("unit", s("unit"))])),
        (Resource, "example:coin", def(&[("unit", s("example:piece"))])),
        (Relationship, "example:trust", def(&[("from", s("individual")), ("to", s("individual"))])),
        (Relationship, "example:supplies", def(&[("from", s("individual")), ("to", s("example:store"))])),
        (Predicate, "example:inspected", def(&[("subject", s("example:store")), ("type", s("bool"))])),
        (Predicate, "example:flagged", def(&[("subject", s("example:store"))])),
        (Capability, "example:carry", def(&[])),
        (AuthorityScope, "example:stockroom", def(&[])),
        (Action, "example:restock", def(&[("actor", s("individual")), ("capabilities", Value::List(vec![s("example:carry")])), ("authority", s("example:stockroom"))])),
        (Action, "example:haul", def(&[])),
        (Action, "example:brawl", def(&[])),
        (Event, "example:stock_low", def(&[])),
        (Event, "example:restocked", def(&[])),
        (Event, "example:brawl", def(&[])),
    ]
}

fn depot_vocabulary(without: Option<(SymbolKind, &str)>) -> Vocabulary {
    vocabulary_of(&depot_names(), "example:depot", without)
}

#[test]
fn the_built_ins_and_the_packages_own_names_resolve_every_reference() {
    let p = depot_package();
    let v = depot_vocabulary(None);
    assert!(v.unresolved_in_definitions().is_empty(), "{:?}", v.unresolved_in_definitions());
    let refs = p.references();
    assert!(v.check(&refs).is_empty(), "every name the depot uses is declared: {:?}", v.check(&refs));
    // Every kind a world package can name is in use, so none can go uncollected without a test failing below.
    let used: BTreeSet<&str> = refs.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        used,
        BTreeSet::from(["action", "attribute", "authority_scope", "capability", "entity_type", "event", "observer_policy", "predicate", "relationship", "resource", "unit"])
    );
    // Every reference has a place an author can find: a section of the package and a definition in it.
    for r in &refs {
        let (section, id) = r.at.split_once('/').unwrap();
        assert!(["resources", "resource_defs", "rules", "actions", "projections", "conditions", "witnessed_events", "reports", "setup"].contains(&section), "{}", r.at);
        assert!(!id.is_empty());
    }
    p.check_vocabulary(&v).unwrap();
}

#[test]
fn taking_one_declaration_away_reports_exactly_its_uses() {
    use SymbolKind::*;
    let refs = depot_package().references();
    let cases: Vec<(SymbolKind, &str, Vec<&str>)> = vec![
        (EntityType, "example:store", vec!["setup/setup:store"]),
        (EntityType, "example:notice", vec!["rules/example:flag"]),
        (Attribute, "example:open", vec!["rules/example:low_stock", "setup/setup:store"]),
        (Attribute, "example:strength", vec!["setup/setup:keeper"]),
        (Attribute, "example:urgent", vec!["rules/example:flag"]),
        (
            Resource,
            "example:grain",
            vec![
                "resources/example:grain",
                "rules/example:low_stock",
                "actions/example:restock",
                "conditions/example:store_empty",
                "setup/setup:stock",
                "setup/setup:owed",
                "setup/setup:goal",
                "setup/setup:task",
            ],
        ),
        (Resource, "example:coin", vec!["resources/example:coin", "resource_defs/example:coin", "projections/example:coin_held", "setup/setup:pay"]),
        (Unit, "example:piece", vec!["resource_defs/example:coin"]),
        (Relationship, "example:trust", vec!["rules/example:flag", "setup/setup:trust", "setup/setup:trusts"]),
        (Relationship, "example:supplies", vec!["setup/setup:supplies"]),
        (Predicate, "example:inspected", vec!["rules/example:flag", "setup/setup:inspected", "setup/setup:inspection"]),
        (Predicate, "example:flagged", vec!["rules/example:flag"]),
        (Capability, "example:carry", vec!["actions/example:restock", "setup/setup:keeper"]),
        (AuthorityScope, "example:stockroom", vec!["setup/setup:grant"]),
        (Action, "example:restock", vec!["actions/example:restock", "setup/setup:grant", "setup/setup:restock"]),
        (Action, "example:haul", vec!["setup/setup:offer"]),
        (Action, "example:brawl", vec!["actions/example:brawl"]),
        (Event, "example:stock_low", vec!["rules/example:low_stock", "rules/example:flag", "reports/example:low_report"]),
        (Event, "example:restocked", vec!["actions/example:restock"]),
        (Event, "example:brawl", vec!["actions/example:brawl", "witnessed_events/example:brawl"]),
        // The engine's own names are checked the same way.
        (Action, "core:produce", vec!["actions/example:restock", "setup/setup:stock", "setup/setup:pay"]),
        (Action, "core:emit", vec!["rules/example:low_stock", "actions/example:brawl", "actions/example:restock"]),
        (Action, "core:archive_entity", vec!["setup/setup:hold"]),
        (Action, "core:set_goal", vec!["setup/setup:goal"]),
        (Event, "resource.consumed", vec!["rules/example:low_stock"]),
        (ObserverPolicy, "witnessed", vec!["rules/example:low_stock"]),
    ];
    let mut kinds = BTreeSet::new();
    for (kind, name, ats) in cases {
        kinds.insert(kind.as_str());
        let missing = depot_vocabulary(Some((kind, name))).check(&refs);
        let want: Vec<Triple> = ats.iter().map(|at| (kind.as_str(), name.to_string(), at.to_string())).collect();
        assert_eq!(sorted(triples(&missing)), sorted(want), "without {} {name}", kind.as_str());
    }
    let used: BTreeSet<&str> = refs.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, used, "a case for every kind the package uses");
}

#[test]
fn a_resource_with_no_unit_of_its_own_uses_the_engines_default_unit() {
    let mut p = WorldPackage::new("example:plain", "0.1.0", "plain", 1, DomainProfile::Minimal).unwrap();
    p.content.add_resource_def(ResourceDef::new("example:ore").unwrap()).unwrap();
    assert_eq!(
        triples(&p.references()),
        [
            ("resource", "example:ore".to_string(), "resources/example:ore".to_string()),
            ("resource", "example:ore".to_string(), "resource_defs/example:ore".to_string()),
            ("unit", "unit".to_string(), "resource_defs/example:ore".to_string()),
        ]
    );
    let own = [(SymbolKind::Resource, "example:ore", def(&[("unit", s("unit"))]))];
    p.check_vocabulary(&vocabulary_of(&own, "example:plain", None)).unwrap();
}

#[test]
fn names_that_are_not_shared_are_left_out() {
    let refs = depot_package().references();
    let ids: BTreeSet<&str> = refs.iter().map(|r| r.id.as_str()).collect();
    for private in [
        "example:low_stock",      // a rule
        "example:coin_held",      // a projection
        "example:store_empty",    // an end-of-tick condition
        "example:low_report",     // a report template
        "store:a",                // an entity
        "person:keeper",          // an individual
        "account:store:a",        // an account
        "place:yard",             // a place
        "fact:1",                 // a fact
        "stocked",                // a goal
        "facts",                  // a record collection
        "delivery",               // the kind of an external task
        "persistent_society",     // the domain profile
        "*",
    ] {
        assert!(!ids.contains(private), "{private} is not a shared name");
    }
}

// ---------------------------------------------------------------------------------------------------------
// The check at load
// ---------------------------------------------------------------------------------------------------------

#[test]
fn loading_against_a_vocabulary_refuses_unknown_names_and_lists_them() {
    let p = depot_package();
    let document = json::parse(&json::encode(&p.to_value())).unwrap();

    // The whole vocabulary: the package loads, and is the same package.
    let loaded = WorldPackage::from_value_with_vocabulary(&document, &depot_vocabulary(None)).unwrap();
    assert_eq!(loaded.package_hash(), p.package_hash());
    loaded.instantiate(false).unwrap().check_invariants().unwrap();

    // One name missing: refused, with every place it is used.
    let short = depot_vocabulary(Some((SymbolKind::Predicate, "example:inspected")));
    let want = Value::List(
        ["rules/example:flag", "setup/setup:inspected", "setup/setup:inspection"]
            .iter()
            .map(|at| Value::map([("kind", s("predicate")), ("id", s("example:inspected")), ("at", s(at))]))
            .collect(),
    );
    for e in [WorldPackage::from_value_with_vocabulary(&document, &short).unwrap_err(), p.check_vocabulary(&short).unwrap_err()] {
        assert_eq!(e.code, ErrorCode::UnknownReference);
        assert_eq!(e.details.get("unresolved"), Some(&want));
        assert!(e.message.contains("example:inspected") && e.message.contains("rules/example:flag"), "{}", e.message);
    }

    // The details are the unresolved references, in the order the package uses them.
    let only_builtins = builtin_vocabulary();
    let e = p.check_vocabulary(&only_builtins).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownReference);
    let listed = Value::List(only_builtins.check(&p.references()).iter().map(Reference::to_value).collect());
    assert_eq!(e.details.get("unresolved"), Some(&listed));
    assert_eq!(e.details.get("package_id").and_then(Value::as_str), Some("example:depot"));
    // The package's own names, and `witnessed`: the policy is NEXUS's, not the engine's, so the engine alone does not resolve it.
    assert_eq!(listed.as_list().unwrap().len(), 42);
    assert!(listed.as_list().unwrap().iter().any(|r| r.get("kind").and_then(Value::as_str) == Some("observer_policy") && r.get("id").and_then(Value::as_str) == Some(edict::WITNESSED)));

    // A malformed package is still refused for what is wrong with it, before any name is looked up.
    let mut broken = document.clone();
    if let Value::Map(m) = &mut broken {
        m.insert("format".into(), s("something.else"));
    }
    assert_eq!(WorldPackage::from_value_with_vocabulary(&broken, &depot_vocabulary(None)).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn loading_without_a_vocabulary_works_as_before() {
    // The engine runs alone: no vocabulary, no check, the same world.
    let p = depot_package();
    let q = WorldPackage::from_value(&json::parse(&json::encode(&p.to_value())).unwrap()).unwrap();
    assert_eq!(q.package_hash(), p.package_hash());
    let (a, b) = (p.instantiate(false).unwrap(), q.instantiate(false).unwrap());
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(a.state().accounts["account:store:a"].balance("example:grain"), 15, "12 produced and 3 restocked");
    a.check_invariants().unwrap();
    // Names no vocabulary holds do not stop it.
    assert!(!builtin_vocabulary().check(&q.references()).is_empty());
}

#[test]
fn the_reference_scenario_resolves_against_its_own_names() {
    let mut p = WorldPackage::new("example:exchange_network", "1", "exchange_network", 42, DomainProfile::PersistentSociety).unwrap();
    p.content = scenario::content();
    p.setup = scenario::setup_commands();
    use SymbolKind::*;
    let own = [
        (Resource, scenario::FOOD, def(&[("unit", s("unit"))])),
        (Resource, scenario::MATERIALS, def(&[("unit", s("unit"))])),
        (Resource, scenario::CURRENCY, def(&[("unit", s("unit"))])),
        (Capability, "producer", def(&[])),
        (Capability, "carrier", def(&[])),
        (Capability, "coordinator", def(&[])),
        (Relationship, "trust", def(&[("from", s("individual")), ("to", s("individual"))])),
    ];
    let refs = p.references();
    let v = vocabulary_of(&own, "example:exchange_network", None);
    assert!(v.check(&refs).is_empty(), "{:?}", v.check(&refs));
    let loaded = WorldPackage::from_value_with_vocabulary(&p.to_value(), &v).unwrap();
    loaded.instantiate(false).unwrap().check_invariants().unwrap();

    // The two carriers are the fourth and sixth individuals: commands 13 and 17 of the setup.
    let missing = vocabulary_of(&own, "example:exchange_network", Some((Capability, "carrier"))).check(&refs);
    assert_eq!(
        triples(&missing),
        [("capability", "carrier".to_string(), "setup/setup:013".to_string()), ("capability", "carrier".to_string(), "setup/setup:017".to_string())]
    );
    let missing = vocabulary_of(&own, "example:exchange_network", Some((Relationship, "trust"))).check(&refs);
    assert_eq!(missing.len(), 5, "defined once and set four times");
    assert!(missing.iter().all(|r| r.kind == Relationship && r.id == "trust" && r.at.starts_with("setup/setup:0")));
}

#[test]
fn the_record_fields_that_hold_shared_names_are_the_ones_the_engine_writes() {
    // A `where` clause of a record query names a symbol when it matches one of these fields. Each field is
    // checked against the records a real world holds.
    let w = depot_package().instantiate(false).unwrap();
    let v = depot_vocabulary(None);
    for (collection, field, kind) in RECORD_FIELD_SYMBOLS {
        let names: Vec<&str> = w.state().recs(collection).filter_map(|(_, r)| r.get(field).and_then(Value::as_str)).collect();
        assert!(!names.is_empty(), "no {collection} record has a {field}");
        for name in names {
            assert!(v.contains(*kind, name), "{collection}.{field} holds {name}, which is no {}", kind.as_str());
        }
    }
}

#[test]
fn the_observer_policies_are_nexus_names_and_the_readability_rule_is_nexus() {
    // Rule 2, D6: `public` and `witnessed` are the provider contract's (NEXUS 8). EDICT uses both names and
    // defines neither; the one rule that decides who reads an event is NEXUS's event_readable.
    assert_eq!(edict::WITNESSED, nexus::provider::WITNESSED);
    assert_eq!(edict::world::PUBLIC, nexus::provider::PUBLIC_POLICY);
    assert_eq!(builtin_vocabulary().of_kind(SymbolKind::ObserverPolicy).count(), 0, "the engine defines no observer policy");
    assert!(nexus::builtin_vocabulary().contains(SymbolKind::ObserverPolicy, edict::WITNESSED));
    let ev = nexus::Event {
        event_id: "edict:w:event:1".into(),
        source: "edict:w".into(),
        sequence: 1,
        tick: 3,
        event_type: "example:brawl".into(),
        actor_id: None,
        subject_ids: vec![],
        payload: def(&[("witnesses", Value::List(vec![s("individual:1")]))]),
        cause_event_ids: vec![],
        correlation_id: None,
        visibility: edict::WITNESSED.into(),
        schema_version: 1,
    };
    assert!(edict::event_readable(&ev, &nexus::Observer::scoped("individual:1", &[])));
    assert!(!edict::event_readable(&ev, &nexus::Observer::scoped("individual:2", &[])));
}


// ---------------------------------------------------------------------------------------------------------
// What each command writes (NEXUS 7: "Register ownership of each mutable field family and operation type")
// ---------------------------------------------------------------------------------------------------------

fn authority(v: &Vocabulary, action: &str) -> Vec<String> {
    let a = v.get(SymbolKind::Action, action).unwrap_or_else(|| panic!("no action {action}"));
    match a.definition.get("authority") {
        Some(Value::List(l)) => l.iter().map(|x| x.as_str().expect("a family name").to_string()).collect(),
        other => panic!("{action} declares no authority: {other:?}"),
    }
}

/// BA-CAR-001 NX-01.T2 (rule 2: the names are `edict:core`'s, so their declaration is EDICT's): the agency's writes of
/// the beliefs and goals the world keeps for it declare those families as their `authority`, `core:set_belief` and
/// `core:set_beliefs` `agent.beliefs` and `core:set_goal` `agent.goals`, and nothing else; every other command declares
/// the families it writes, each a NEXUS family, and none of them only beliefs or goals. NEXUS takes the declaration as
/// it is (`Composition::declare_operations`), so B3 judges those three as an actor's decision state, which needs
/// decision authority over the actor only, and every other command naming an actor as an action (NEXUS 7: "Persistent
/// beliefs and goals | PWSE, with authorized A-Life updates").
#[test]
fn the_agencys_belief_and_goal_writes_and_every_other_command_declare_the_families_they_write() {
    use nexus::ownership::family;
    let v = builtin_vocabulary();
    assert_eq!(authority(&v, "core:set_belief"), [family::BELIEFS]);
    assert_eq!(authority(&v, "core:set_beliefs"), [family::BELIEFS]);
    assert_eq!(authority(&v, "core:set_goal"), [family::GOALS]);
    let families: BTreeSet<&str> = family::ALL.into_iter().collect();
    let mut decision_state = BTreeSet::new();
    for a in v.of_kind(SymbolKind::Action) {
        let writes = authority(&v, &a.id);
        assert!(!writes.is_empty(), "{} declares what it writes", a.id);
        assert!(writes.iter().all(|f| families.contains(f.as_str())), "{}: {writes:?} are NEXUS families", a.id);
        assert_eq!(writes.iter().collect::<BTreeSet<_>>().len(), writes.len(), "{} names a family once", a.id);
        // The catalog is the one source: the symbol's authority is the command's `writes`.
        let spec = schema::CORE_COMMANDS.iter().chain(schema::SOCIETY_COMMANDS).chain(schema::GENERAL_COMMANDS).find(|c| c.command == a.id).unwrap();
        assert_eq!(writes, spec.writes, "{}", a.id);
        if writes.iter().all(|f| family::AGENCY_UPDATES.contains(&f.as_str())) {
            decision_state.insert(a.id.as_str());
        }
    }
    assert_eq!(decision_state, BTreeSet::from(["core:set_belief", "core:set_beliefs", "core:set_goal"]));
    // NEXUS reads the declaration from the vocabulary as the engine publishes it.
    let world = edict::World::create(edict::WorldConfig::new("authority", 1), edict::Content::new()).unwrap();
    let slots = nexus::ownership::Slots {
        world: Some(nexus::Provider::describe(&world).instance_id),
        agency: None,
        narrative: None,
        host: Some("host:test".into()),
        physical: None,
        clock: "host:test".into(),
        coordinator: None,
    };
    let mut comp = nexus::compose::Composition::new("authority", &slots, &[&world]).unwrap();
    comp.declare_operations(&v).unwrap();
}

/// The duel package of `tests/general.rs`, cut down and in the society profile, so that every command of the
/// catalog runs in one world: a sequence with every mutation, a hand, a discard that renews incarnations, and a
/// procedure whose operations are resolved in selected order.
const SOCIETY: &str = r#"{
  "format": "edict.world_package",
  "format_version": 1,
  "package_id": "writes:pack",
  "version": "1.0.0",
  "world": {"world_id": "writes", "seed": 41, "profile": "persistent_society"},
  "content": {
    "resources": ["duel:spark"],
    "actions": [
      {"id": "duel:strike", "command": "core:set_attr",
       "parameters": {"entity": {"event_field": "target"}, "key": "endurance", "value": {"event_field": "amount"}}}
    ],
    "collections": [
      {"id": "duel:deck", "kind": "sequence", "members": ["duel:card"], "exclusive": true,
       "mutations": ["insert", "remove", "move", "shuffle", "swap", "reorder"], "stream": "duel:shuffle"},
      {"id": "duel:hand", "kind": "sequence", "members": ["duel:card"], "exclusive": true, "capacity": 2, "mutations": ["insert", "remove", "move"]},
      {"id": "duel:discard", "kind": "set", "exclusive": true, "renew_incarnation": true, "mutations": ["insert", "move"]}
    ],
    "procedures": [
      {"id": "duel:chosen", "selection": "sequential", "order": "selected",
       "steps": [{"id": "main", "operations": [{"action": "duel:strike", "cost": [{"resource": "duel:spark", "quantity": 1}], "on_cancel": "refund"}]}]}
    ]
  },
  "setup": [
    {"operation_id": "s:01", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:a", "type": "duel:player"}},
    {"operation_id": "s:02", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:b", "type": "duel:player"}},
    {"operation_id": "s:03", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:1", "type": "duel:card"}},
    {"operation_id": "s:04", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:2", "type": "duel:card"}},
    {"operation_id": "s:05", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:3", "type": "duel:card"}},
    {"operation_id": "s:06", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "creature:x", "type": "duel:creature", "attrs": {"endurance": 3}}},
    {"operation_id": "s:07", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:a", "owner": "player:a"}},
    {"operation_id": "s:08", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:b", "owner": "player:b"}},
    {"operation_id": "s:09", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "duel:spark", "quantity": 9}},
    {"operation_id": "s:10", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:b", "resource": "duel:spark", "quantity": 9}}
  ]
}"#;

/// The engine's own bookkeeping in the state: no family, and no command's write.
const BOOKKEEPING: &[&str] = &["world_id", "tick", "revision", "seed", "next_id", "next_event_seq", "next_sched", "rng", "scheduled", "phase_work", "receipts", "deferred"];

/// The families of what changed from `before` to `after`, through `RECORD_FAMILIES`. A changed part the table does not
/// place is a failure: the table is what a command's `writes` are read against.
fn families_changed(before: &edict::state::State, after: &edict::state::State) -> BTreeSet<String> {
    let table: BTreeMap<&str, &str> = edict::vocabulary::RECORD_FAMILIES.iter().copied().collect();
    let (a, b) = (before.to_value(), after.to_value());
    let (a, b) = (a.as_map().unwrap(), b.as_map().unwrap());
    let mut parts: BTreeMap<String, (Option<Value>, Option<Value>)> = BTreeMap::new();
    for key in a.keys().chain(b.keys()) {
        if key == "records" || BOOKKEEPING.contains(&key.as_str()) {
            continue;
        }
        parts.insert(key.to_string(), (a.get(key).cloned(), b.get(key).cloned()));
    }
    let none = BTreeMap::new();
    let (ra, rb) = (a.get("records").and_then(Value::as_map).unwrap_or(&none), b.get("records").and_then(Value::as_map).unwrap_or(&none));
    for key in ra.keys().chain(rb.keys()) {
        parts.insert(key.to_string(), (ra.get(key).cloned(), rb.get(key).cloned()));
    }
    let mut out = BTreeSet::new();
    for (part, (x, y)) in parts {
        let empty = |v: &Option<Value>| v.as_ref().map_or(true, |v| v.as_map().map_or(false, |m| m.is_empty()));
        if x == y || (empty(&x) && empty(&y)) {
            continue;
        }
        let f = table.get(part.as_str()).unwrap_or_else(|| panic!("{part} changed and belongs to no family in RECORD_FAMILIES"));
        out.insert(f.to_string());
    }
    out
}

enum Via {
    /// `submit_command`, then a tick.
    Tick,
    /// A procedure boundary (`resolve_boundary`).
    Boundary,
}

/// BA-CAR-001 NX-01.T2 and NEXUS 7: every command of the catalog, run once through the world as a host runs it,
/// changes only the state families it declares as its `authority`. What a command changes is what the transaction
/// manager applies for it (`ops::apply_in`, the operation `World::submit_command` queues and a tick or a boundary
/// commits), compared over the whole canonical state and placed in families by `RECORD_FAMILIES`; the world then runs
/// the same command and completes it. A family a command declares and did not write here is one it writes only in the
/// cases listed below, each with why.
#[test]
fn every_command_changes_only_the_families_it_declares() {
    use nexus::ownership::family::*;
    let w0 = WorldPackage::from_value(&json::parse(SOCIETY).unwrap()).unwrap().instantiate(false).unwrap();
    // A running scheduled action for core:cancel_scheduled_action to end (spec 15.4), carried into the world
    // through its own checkpoint so the command is measured against the state as the script finds it.
    let mut cp = w0.export_checkpoint();
    {
        let Value::Map(body) = &mut cp else { unreachable!() };
        let Value::Map(state) = body.get_mut("state").unwrap() else { unreachable!() };
        let Value::Map(records) = state.get_mut("records").unwrap() else { unreachable!() };
        records.insert("scheduled_actions".into(), Value::map([("scheduled:probe", Value::map([
            ("id", s("scheduled:probe")), ("type", s("scheduled_action")), ("action_id", s("duel:strike")), ("participants", Value::List(vec![])),
            ("parameters", Value::map([])), ("intent_id", s("w:probe")), ("start_tick", 1.into()), ("due_tick", 100_000.into()), ("remaining_work", 2.into()),
            ("interruption_policy", s("cancel")), ("reservations", Value::List(vec![])), ("cause_event_ids", Value::List(vec![])), ("status", s("running")), ("outcome", Value::Null),
        ]))]));
        let state_value = body.get("state").unwrap().clone();
        body.insert("state_hash".into(), json::hash(&state_value).into());
        body.remove("checksum");
    }
    let checksum = json::hash(&cp);
    {
        let Value::Map(body) = &mut cp else { unreachable!() };
        body.insert("checksum".into(), checksum.into());
    }
    let mut w = edict::World::restore(w0.config().clone(), w0.content().clone(), &cp).unwrap();
    let v = builtin_vocabulary();
    let m = |pairs: &[(&str, Value)]| def(pairs);
    let l = |xs: &[&str]| Value::List(xs.iter().map(|x| s(x)).collect());
    let spark = |a: &str, q: i64| m(&[("account", s(a)), ("resource", s("duel:spark")), ("quantity", q.into())]);
    let tie_up = |who: &str, office: &str, acct: &str, task: &str, com: &str| -> Vec<(&'static str, Value)> {
        // An individual with a membership, an office, an account, an open commitment, a pending task about them and a
        // relationship: what a deactivation or an archive ends.
        vec![
            ("core:create_individual", m(&[("id", s(who)), ("display_name", s(who)), ("place", s("place:hall"))])),
            ("core:add_member", m(&[("institution", s("inst:g")), ("individual", s(who))])),
            ("core:create_office", m(&[("id", s(office)), ("institution", s("inst:g")), ("title", s(office))])),
            ("core:appoint", m(&[("office", s(office)), ("individual", s(who))])),
            ("core:create_account", m(&[("id", s(acct)), ("owner", s(who))])),
            ("core:produce", spark(acct, 2)),
            ("core:create_commitment", m(&[("id", s(com)), ("debtor", s(who)), ("creditor", s("person:1")), ("resource", s("duel:spark")), ("quantity", 1.into())])),
            ("core:create_external_task", m(&[("id", s(task)), ("kind", s("duel:errand")), ("subject", s(who))])),
            ("core:relate", m(&[("kind", s("duel:knows")), ("from", s(who)), ("to", s("player:a"))])),
        ]
    };
    let mut script: Vec<(&'static str, Value, Via)> = vec![
        ("core:create_entity", m(&[("id", s("thing:1")), ("type", s("duel:thing"))]), Via::Tick),
        ("core:set_attr", m(&[("entity", s("thing:1")), ("key", s("colour")), ("value", s("red"))]), Via::Tick),
        ("core:create_account", m(&[("id", s("acct:t")), ("owner", s("thing:1"))]), Via::Tick),
        ("core:produce", spark("acct:t", 4), Via::Tick),
        ("core:consume", spark("acct:t", 1), Via::Tick),
        ("core:transfer", m(&[("from", s("acct:t")), ("to", s("acct:a")), ("resource", s("duel:spark")), ("quantity", 1.into())]), Via::Tick),
        ("core:reserve", spark("acct:a", 1), Via::Tick),
        ("core:release", spark("acct:a", 1), Via::Tick),
        ("core:relate", m(&[("id", s("rel:1")), ("kind", s("duel:knows")), ("from", s("player:a")), ("to", s("thing:1"))]), Via::Tick),
        ("core:relate", m(&[("id", s("rel:2")), ("kind", s("duel:knows")), ("from", s("player:a")), ("to", s("player:b"))]), Via::Tick),
        ("core:unrelate", m(&[("id", s("rel:2"))]), Via::Tick),
        ("core:archive_entity", m(&[("entity", s("thing:1")), ("transfer_to", s("acct:a"))]), Via::Tick),
        (EMIT, m(&[("event_type", s("duel:note"))]), Via::Tick),
        ("core:create_place", m(&[("id", s("place:hall")), ("name", s("Hall"))]), Via::Tick),
        ("core:create_place", m(&[("id", s("place:yard")), ("name", s("Yard"))]), Via::Tick),
        ("core:link_places", m(&[("from", s("place:hall")), ("to", s("place:yard")), ("cost", 1.into())]), Via::Tick),
        ("core:set_place", m(&[("place", s("place:yard")), ("capacity", 5.into()), ("visibility", s("duel:yard"))]), Via::Tick),
        ("core:set_place_link", m(&[("from", s("place:hall")), ("to", s("place:yard")), ("cost", 2.into()), ("access", m(&[("required_capabilities", l(&["lead"]))]))]), Via::Tick),
        ("core:unlink_places", m(&[("from", s("place:hall")), ("to", s("place:yard"))]), Via::Tick),
        ("core:link_places", m(&[("from", s("place:hall")), ("to", s("place:yard")), ("cost", 1.into())]), Via::Tick),
        ("core:create_individual", m(&[("id", s("person:1")), ("display_name", s("One")), ("place", s("place:hall")), ("capabilities", l(&["lead"]))]), Via::Tick),
        ("core:create_individual", m(&[("id", s("person:2")), ("display_name", s("Two")), ("place", s("place:hall"))]), Via::Tick),
        ("core:set_availability", m(&[("individual", s("person:2")), ("status", s("unavailable"))]), Via::Tick),
        ("core:set_availability", m(&[("individual", s("person:2")), ("status", s("active"))]), Via::Tick),
        ("core:relocate_individual", m(&[("individual", s("person:1")), ("place", s("place:yard"))]), Via::Tick),
        ("core:create_institution", m(&[("id", s("inst:g")), ("name", s("Guild"))]), Via::Tick),
        ("core:add_member", m(&[("institution", s("inst:g")), ("individual", s("person:1"))]), Via::Tick),
        ("core:add_member", m(&[("institution", s("inst:g")), ("individual", s("person:2"))]), Via::Tick),
        ("core:create_office", m(&[("id", s("office:head")), ("institution", s("inst:g")), ("title", s("Head"))]), Via::Tick),
        ("core:appoint", m(&[("office", s("office:head")), ("individual", s("person:1"))]), Via::Tick),
        ("core:vacate_office", m(&[("office", s("office:head"))]), Via::Tick),
        ("core:appoint", m(&[("office", s("office:head")), ("individual", s("person:2"))]), Via::Tick),
        ("core:remove_member", m(&[("institution", s("inst:g")), ("individual", s("person:2"))]), Via::Tick),
        ("core:grant_authority", m(&[("id", s("grant:1")), ("subject", s("person:1")), ("action", s("core:transfer")), ("effect", s("allow"))]), Via::Tick),
        ("core:revoke_authority", m(&[("grant", s("grant:1"))]), Via::Tick),
        ("core:institution_decide", m(&[("institution", s("inst:g")), ("proposal", s("duel:feast")), ("procedure", s("external"))]), Via::Tick),
        ("core:create_account", m(&[("id", s("acct:p1")), ("owner", s("person:1"))]), Via::Tick),
        ("core:create_account", m(&[("id", s("acct:p2")), ("owner", s("person:2"))]), Via::Tick),
        ("core:produce", spark("acct:p2", 5), Via::Tick),
        ("core:create_commitment", m(&[("id", s("com:1")), ("debtor", s("person:2")), ("creditor", s("person:1")), ("resource", s("duel:spark")), ("quantity", 1.into())]), Via::Tick),
        ("core:transition_commitment", m(&[("commitment", s("com:1")), ("to", s("accepted"))]), Via::Tick),
        ("core:settle_commitment", m(&[("commitment", s("com:1")), ("from_account", s("acct:p2")), ("to_account", s("acct:p1"))]), Via::Tick),
        ("core:define_fact", m(&[("predicate", s("duel:likes"))]), Via::Tick),
        ("core:assert_fact", m(&[("id", s("fact:1")), ("subject", s("person:1")), ("predicate", s("duel:likes")), ("value", s("tea"))]), Via::Tick),
        ("core:update_fact", m(&[("fact", s("fact:1")), ("value", s("coffee"))]), Via::Tick),
        ("core:set_belief", m(&[("holder", s("person:2")), ("fact", s("fact:1")), ("confidence", 600.into())]), Via::Tick),
        (
            "core:set_beliefs",
            m(&[("holder", s("person:2")), ("beliefs", Value::List(vec![m(&[("proposition", m(&[("subject", s("player:b")), ("predicate", s("duel:likes")), ("value", s("salt"))])), ("confidence", 500.into())])]))]),
            Via::Tick,
        ),
        ("core:create_channel", m(&[("id", s("chan:1")), ("delay", 2.into())]), Via::Tick),
        ("core:transmit_information", m(&[("channel", s("chan:1")), ("sender", s("person:1")), ("recipient", s("person:2")), ("fact", s("fact:1"))]), Via::Tick),
        ("core:define_dimension", m(&[("name", s("duel:trust"))]), Via::Tick),
        ("core:set_dimension", m(&[("from", s("person:1")), ("to", s("person:2")), ("dimension", s("duel:trust")), ("value", 5.into())]), Via::Tick),
        ("core:set_goal", m(&[("individual", s("person:2")), ("name", s("duel:rest"))]), Via::Tick),
        ("core:register_decision_provider", m(&[("scope", s("person:2")), ("provider", s("host:test"))]), Via::Tick),
        ("core:register_decision_provider", m(&[("scope", s("person:2")), ("provider", s("host:part")), ("operations", l(&["core:produce"]))]), Via::Tick),
        ("core:revoke_decision_provider", m(&[("scope", s("person:2")), ("provider", s("host:part")), ("operations", l(&["core:produce"]))]), Via::Tick),
        ("core:create_external_task", m(&[("id", s("job:1")), ("kind", s("duel:job")), ("reservations", Value::List(vec![spark("acct:p2", 1)]))]), Via::Tick),
        ("core:accept_external_task", m(&[("task", s("job:1"))]), Via::Tick),
        ("core:resolve_external_task", m(&[("task", s("job:1")), ("idempotency_key", s("k:1")), ("result", m(&[]))]), Via::Tick),
        ("core:create_external_task", m(&[("id", s("job:2")), ("kind", s("duel:job")), ("reservations", Value::List(vec![spark("acct:p2", 1)]))]), Via::Tick),
        ("core:cancel_external_task", m(&[("task", s("job:2"))]), Via::Tick),
        ("core:place_hold", m(&[("id", s("hold:1")), ("entity", s("player:b")), ("holder", s("host:test")), ("refuses", l(&["core:transfer"]))]), Via::Tick),
        ("core:release_hold", m(&[("hold", s("hold:1")), ("holder", s("host:test"))]), Via::Tick),
        ("core:offer_work", m(&[("id", s("offer:1")), ("place", s("place:yard")), ("action", s("core:produce")), ("capacity", 2.into())]), Via::Tick),
        ("core:set_offer", m(&[("offer", s("offer:1")), ("capacity", 3.into())]), Via::Tick),
        ("core:take_offer", m(&[("offer", s("offer:1")), ("individual", s("person:1"))]), Via::Tick),
        ("core:leave_offer", m(&[("offer", s("offer:1")), ("individual", s("person:1"))]), Via::Tick),
        ("core:cancel_scheduled_action", m(&[("id", s("scheduled:probe"))]), Via::Tick),
    ];
    for (c, p) in tie_up("person:3", "office:deputy", "acct:p3", "errand:p3", "com:3") {
        script.push((c, p, Via::Tick));
    }
    script.push(("core:deactivate_individual", m(&[("individual", s("person:3"))]), Via::Tick));
    for (c, p) in tie_up("person:4", "office:clerk", "acct:p4", "errand:p4", "com:4") {
        script.push((c, p, Via::Tick));
    }
    script.push(("core:archive_individual", m(&[("individual", s("person:4")), ("deactivate", true.into()), ("transfer_to", s("acct:a"))]), Via::Tick));
    script.extend([
        ("core:create_collection", m(&[("id", s("deck:a")), ("definition", s("duel:deck")), ("owner", s("player:a")), ("items", l(&["card:1", "card:2", "card:3"]))]), Via::Tick),
        ("core:create_collection", m(&[("id", s("hand:a")), ("definition", s("duel:hand")), ("owner", s("player:a"))]), Via::Tick),
        ("core:create_collection", m(&[("id", s("discard:1")), ("definition", s("duel:discard"))]), Via::Tick),
        ("core:collection_move", m(&[("from", s("deck:a")), ("to", s("hand:a")), ("item", s("card:1"))]), Via::Tick),
        ("core:collection_remove", m(&[("collection", s("hand:a")), ("item", s("card:1"))]), Via::Tick),
        ("core:collection_insert", m(&[("collection", s("discard:1")), ("item", s("card:1"))]), Via::Tick),
        ("core:collection_swap", m(&[("collection", s("deck:a")), ("a", s("card:2")), ("b", s("card:3"))]), Via::Tick),
        ("core:collection_reorder", m(&[("collection", s("deck:a")), ("items", l(&["card:2", "card:3"]))]), Via::Tick),
        ("core:collection_shuffle", m(&[("collection", s("deck:a"))]), Via::Tick),
        ("core:activate_rule", m(&[("id", s("rule:ward")), ("kind", s("derived_modifier")), ("target", s("creature:x")), ("field", s("endurance")), ("value", 2.into())]), Via::Tick),
        ("core:deactivate_rule", m(&[("id", s("rule:ward"))]), Via::Tick),
        ("core:open_window", m(&[("id", s("win:1")), ("procedure", s("duel:chosen")), ("actors", l(&["player:a", "player:b"]))]), Via::Boundary),
    ]);
    let strike = |id: &str, window: &str, actor: &str, acct: &str| {
        m(&[
            ("id", s(id)),
            ("window", s(window)),
            ("actor", s(actor)),
            ("operation", s("duel:strike")),
            ("account", s(acct)),
            ("parameters", m(&[("target", s("creature:x")), ("amount", 1.into())])),
            ("targets", Value::List(vec![m(&[("id", s("creature:x"))])])),
        ])
    };
    script.extend([
        ("core:submit_operation", strike("op:1", "win:1", "player:a", "acct:a"), Via::Boundary),
        ("core:pass_window", m(&[("window", s("win:1")), ("actor", s("player:a"))]), Via::Boundary),
        ("core:submit_operation", strike("op:2", "win:1", "player:b", "acct:b"), Via::Boundary),
        ("core:pass_window", m(&[("window", s("win:1")), ("actor", s("player:b"))]), Via::Boundary),
        ("core:pass_window", m(&[("window", s("win:1")), ("actor", s("player:a"))]), Via::Boundary),
        ("core:resolve_operation", m(&[("window", s("win:1")), ("operation", s("op:1"))]), Via::Boundary),
        ("core:cancel_operation", m(&[("operation", s("op:2"))]), Via::Boundary),
        // A window closed with an operation still open cancels it with its cost's disposition (a refund).
        ("core:open_window", m(&[("id", s("win:2")), ("procedure", s("duel:chosen")), ("actors", l(&["player:a", "player:b"]))]), Via::Boundary),
        ("core:submit_operation", strike("op:3", "win:2", "player:a", "acct:a"), Via::Boundary),
        ("core:close_window", m(&[("window", s("win:2"))]), Via::Boundary),
    ]);

    // A family a command declares and does not write in the run above, and why.
    let conditional: BTreeMap<(&str, &str), &str> = BTreeMap::from([
        (("core:emit", HISTORY), "its event is all it writes, and the journal is world.history"),
        (("core:institution_decide", INSTITUTIONS), "a decision by vote is the institution's, committed as its event"),
        (("core:resolve_external_task", OFFICES), "the answer to an appointment question appoints"),
        (("core:appoint", HISTORY), "an open appointment question for the office is closed"),
        (("core:register_decision_provider", DECISIONS), "the lease is the world's decision authority, not a record (checked below)"),
        (("core:revoke_decision_provider", DECISIONS), "the lease is the world's decision authority, not a record (checked below)"),
        (("core:cancel_scheduled_action", RESOURCES), "it releases what the action held; the probe action holds nothing"),
    ]);
    let mut seen: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (n, (command, params, via)) in script.iter().enumerate() {
        let declared: BTreeSet<String> = authority(&v, command).into_iter().collect();
        let written = if matches!(*command, "core:register_decision_provider" | "core:revoke_decision_provider") {
            BTreeSet::new()
        } else {
            let op = edict::ops::Op::parse(command, params).unwrap_or_else(|e| panic!("{command}: {e:?}"));
            let mut after = w.state().clone();
            edict::ops::apply_in(&mut after, w.content(), &op, edict::domain::REASON_COMMAND).unwrap_or_else(|e| panic!("{command} {params:?}: {e:?}"));
            families_changed(w.state(), &after)
        };
        assert!(written.is_subset(&declared), "{command} wrote {written:?} and declares {declared:?}");
        seen.entry(command).or_default().extend(written);
        // The world runs the same command as a host submits it, and completes it.
        let i = intent(&format!("w:{n}"), command, params.clone());
        let receipt = match via {
            Via::Tick => {
                let r = w.submit_command(&i).unwrap();
                if r.status != nexus::Status::Queued {
                    // `core:register_decision_provider` is answered at once (ED-A020).
                    r
                } else {
                    w.step().unwrap();
                    w.command_status(&i.operation_id).unwrap()
                }
            }
            Via::Boundary => w.resolve_boundary(&[i.clone()], None).unwrap().receipts.remove(0),
        };
        assert_eq!(receipt.status, nexus::Status::Completed, "{command}: {:?} {}", receipt.code, receipt.message);
    }
    // Every command of the catalog ran, and wrote each family it declares (save the cases above).
    let catalog: BTreeSet<&str> = COMMAND_TYPES.iter().copied().chain([EMIT]).collect();
    assert_eq!(seen.keys().copied().collect::<BTreeSet<_>>(), catalog);
    for (command, written) in &seen {
        for f in authority(&v, command) {
            assert!(written.contains(&f) || conditional.contains_key(&(*command, f.as_str())), "{command} declares {f} and wrote {written:?}");
        }
    }
    for (command, f) in conditional.keys() {
        assert!(!seen[command].contains(*f), "{command} wrote {f}: it is not a conditional write");
    }
    let checkpoint = w.export_checkpoint();
    let leases = checkpoint.get("decision_leases").and_then(Value::as_list).unwrap();
    assert!(leases.iter().any(|l| l.get("scope").and_then(Value::as_str) == Some("person:2")), "the provider holds person:2's decisions: {leases:?}");
}
