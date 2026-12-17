//! The schema catalog beyond the core commands: signatures of the society commands, the events the engine
//! commits by itself, and which parameters hold shared names. Each is checked against the engine's behaviour.

use edict::domain;
use edict::ops::{COMMAND_TYPES, EMIT};
use edict::schema::{self, NameShape};
use edict::{DomainProfile, World, WorldConfig};
use nexus::{ErrorCode, Intent, Status, SymbolKind, Value};
use std::collections::{BTreeMap, BTreeSet};

fn s(x: &str) -> Value {
    x.into()
}

#[test]
fn society_command_signatures_match_the_engine() {
    let listed: BTreeSet<&str> = schema::SOCIETY_COMMANDS.iter().map(|c| c.command).collect();
    assert_eq!(listed.len(), schema::SOCIETY_COMMANDS.len(), "one signature for each command");
    assert!(listed.iter().all(|c| domain::is_command(c)));
    for c in schema::SOCIETY_COMMANDS {
        assert_eq!(schema::command(c.command), Some(c));
        for e in c.emits {
            assert!(schema::event(e).is_some(), "{} emits undocumented event {e}", c.command);
        }
        let sample = |kind: &str| -> Value {
            match kind {
                "quantity" | "integer" => 1.into(),
                "bool" => true.into(),
                "string_list" | "capability_list" | "action_list" | "reservation_list" => Value::List(vec![s("x")]),
                "map" | "attribute_map" => Value::Map(BTreeMap::new().into()),
                "belief_list" => Value::List(vec![Value::map([("proposition", Value::map([("subject", s("x")), ("predicate", s("x")), ("value", s("x"))])), ("confidence", 1.into())])]),
                _ => s("x"),
            }
        };
        let mut full: BTreeMap<nexus::Text, Value> = c.params.iter().filter(|p| p.required).map(|p| (p.name.into(), sample(p.kind))).collect();
        // A belief names a fact or a proposition: one of two optional parameters, and the shape check asks for one.
        if c.command == "core:set_belief" {
            full.insert("proposition".into(), Value::map([("subject", s("x")), ("predicate", s("x")), ("value", s("x"))]));
        }
        // Nothing the engine requires is marked optional.
        domain::check(c.command, &Value::Map(full.clone().into())).unwrap_or_else(|e| panic!("{} with its required parameters: {}", c.command, e.message));
        // Nothing marked required is optional to the engine.
        for p in c.params.iter().filter(|p| p.required) {
            if (c.command, p.name) == ("core:place_hold", "refuses") {
                continue; // refused when the command is applied, not by the shape check
            }
            let mut less = full.clone();
            less.remove(p.name);
            let e = domain::check(c.command, &Value::Map(less.into())).expect_err(&format!("{} without {}", c.command, p.name));
            assert_eq!(e.code, ErrorCode::InvalidSchema);
        }
    }
    // Every command has a signature, and the lookup finds the core ones as before.
    for c in COMMAND_TYPES.iter().chain([EMIT].iter()) {
        assert!(schema::command(c).is_some(), "{c}");
    }
    assert_eq!(schema::command("core:transfer").unwrap().emits, ["resource.transferred"]);
    assert!(schema::command("core:nothing").is_none());
}

#[test]
fn the_parameters_that_hold_shared_names_are_known() {
    use NameShape::*;
    use SymbolKind::*;
    let cases = [
        ("core:create_entity", "type", Some((EntityType, One))),
        ("core:create_entity", "attrs", Some((Attribute, Keys))),
        ("core:set_attr", "key", Some((Attribute, One))),
        ("core:transfer", "resource", Some((Resource, One))),
        ("core:relate", "kind", Some((Relationship, One))),
        ("core:emit", "event_type", Some((Event, One))),
        ("core:emit", "visibility", Some((ObserverPolicy, One))),
        ("core:create_individual", "capabilities", Some((Capability, List))),
        ("core:create_individual", "attributes", Some((Attribute, Keys))),
        ("core:create_office", "required_capabilities", Some((Capability, List))),
        ("core:grant_authority", "action", Some((Action, One))),
        ("core:grant_authority", "scope", Some((AuthorityScope, One))),
        ("core:create_commitment", "resource", Some((Resource, One))),
        ("core:define_fact", "predicate", Some((Predicate, One))),
        ("core:assert_fact", "predicate", Some((Predicate, One))),
        ("core:define_dimension", "name", Some((Relationship, One))),
        ("core:set_dimension", "dimension", Some((Relationship, One))),
        ("core:create_external_task", "reservations", Some((Resource, ListField("resource")))),
        ("core:place_hold", "refuses", Some((Action, List))),
        ("core:offer_work", "action", Some((Action, One))),
        ("core:register_decision_provider", "operations", Some((Action, List))),
        ("core:revoke_decision_provider", "operations", Some((Action, List))),
        // Identifiers of single records, numbers and free text name no shared symbol.
        ("core:create_entity", "id", None),
        ("core:transfer", "from", None),
        ("core:transfer", "quantity", None),
        ("core:assert_fact", "subject", None),
        ("core:create_external_task", "kind", None),
        ("core:set_goal", "name", None),
        ("core:create_place", "name", None),
        // Not a parameter, not a command.
        ("core:transfer", "nothing", None),
        ("core:nothing", "resource", None),
    ];
    for (command, param, want) in cases {
        assert_eq!(schema::param_symbol(command, param), want, "{command} {param}");
    }
    // The catalog a tool reads keeps the general kinds of the three core parameters that hold names.
    let kind = |command: &str, param: &str| schema::command(command).unwrap().params.iter().find(|p| p.name == param).unwrap().kind;
    assert_eq!((kind("core:set_attr", "key"), kind("core:create_entity", "attrs"), kind("core:emit", "visibility")), ("string", "map", "string"));
}

#[test]
fn the_engine_commits_the_events_the_catalog_gained() {
    // `commitment.accepted` and `commitment.breached` are committed by `core:transition_commitment`.
    let mut cfg = WorldConfig::new("catalog", 3);
    cfg.profile = DomainProfile::PersistentSociety;
    let mut content = edict::Content::new();
    content.add_resource("example:grain").unwrap();
    let mut w = World::create(cfg, content).unwrap();
    let mut n = 0;
    let mut run = |w: &mut World, ty: &str, p: Value| -> Vec<String> {
        n += 1;
        let id = format!("c:{n}");
        let i = Intent { operation_id: id.clone(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p };
        w.submit_command(&i).unwrap();
        w.step().unwrap();
        let r = w.command_status(&id).unwrap();
        assert_eq!(r.status, Status::Completed, "{ty}: {}", r.message);
        r.event_refs.iter().map(|e| w.events().iter().find(|x| &x.event_id == e).unwrap().event_type.clone()).collect()
    };
    for who in ["person:a", "person:b"] {
        run(&mut w, "core:create_individual", Value::map([("id", s(who)), ("display_name", s(who))]));
    }
    let commitment = |id: &str| Value::map([("id", s(id)), ("debtor", s("person:a")), ("creditor", s("person:b")), ("resource", s("example:grain")), ("quantity", 1.into())]);
    assert_eq!(run(&mut w, "core:create_commitment", commitment("commitment:1")), ["commitment.proposed"]);
    assert_eq!(run(&mut w, "core:transition_commitment", Value::map([("commitment", s("commitment:1")), ("to", s("accepted"))])), ["commitment.accepted"]);
    assert_eq!(run(&mut w, "core:transition_commitment", Value::map([("commitment", s("commitment:1")), ("to", s("breached"))])), ["commitment.breached"]);
    for t in ["commitment.accepted", "commitment.breached", "module.effect_failed", "diagnostic.reactions_deferred"] {
        let spec = schema::event(t).unwrap_or_else(|| panic!("{t} is not in the catalog"));
        assert!(!spec.fields.is_empty());
    }
    let declared: BTreeSet<&str> = schema::event("commitment.accepted").unwrap().fields.iter().map(|(n, _)| *n).collect();
    let accepted = w.events().iter().find(|e| e.event_type == "commitment.accepted").unwrap();
    assert_eq!(accepted.payload.as_map().unwrap().keys().map(|k| k.as_str()).collect::<BTreeSet<&str>>(), declared);
}

/// The commands of Addendum 01's general-purpose state have one signature each, which the engine's shape check
/// holds to: what is required is required, and the events they commit are in the catalog.
#[test]
fn general_command_signatures_match_the_engine() {
    let listed: BTreeSet<&str> = schema::GENERAL_COMMANDS.iter().map(|c| c.command).collect();
    assert_eq!(listed.len(), schema::GENERAL_COMMANDS.len(), "one signature for each command");
    let engine: BTreeSet<&str> = COMMAND_TYPES.iter().copied().filter(|c| edict::general::is_command(c)).collect();
    assert_eq!(listed, engine);
    for c in schema::GENERAL_COMMANDS {
        assert!(!domain::is_command(c.command), "{} is no society command: it is active in every profile", c.command);
        assert_eq!(schema::command(c.command), Some(c));
        for e in c.emits {
            assert!(schema::event(e).is_some(), "{} emits undocumented event {e}", c.command);
        }
        let sample = |kind: &str| -> Value {
            match kind {
                "integer" => 1.into(),
                "bool" => true.into(),
                "string_list" => Value::List(vec![s("x")]),
                "value" => Value::Map(BTreeMap::new().into()),
                _ => s("x"),
            }
        };
        let mut full: BTreeMap<nexus::Text, Value> = c.params.iter().filter(|p| p.required).map(|p| (p.name.into(), sample(p.kind))).collect();
        if c.command == "core:activate_rule" {
            full.insert("kind".into(), s("derived_modifier"));
        }
        edict::general::check(c.command, &Value::Map(full.clone().into())).unwrap_or_else(|e| panic!("{} with its required parameters: {}", c.command, e.message));
        for p in c.params.iter().filter(|p| p.required) {
            let mut less = full.clone();
            less.remove(p.name);
            let e = edict::general::check(c.command, &Value::Map(less.into())).expect_err(&format!("{} without {}", c.command, p.name));
            assert_eq!(e.code, ErrorCode::InvalidSchema);
        }
    }
}
