//! World package loading, rule traces, and the schema catalog checked against real operations.

use edict::ops::{COMMAND_TYPES, EMIT};
use edict::{schema, DomainProfile, WorldPackage};
use nexus::{json, Intent, Status, Value};
use std::collections::BTreeSet;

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

/// Two stores holding one resource; a rule reorders when a transfer leaves the source below 5.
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
fn package_round_trips_and_loads_to_the_same_world() {
    let p = stock_package();
    let text = json::encode(&p.to_value());
    let q = WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(p.package_hash(), q.package_hash());
    let (a, b) = (p.instantiate(false).unwrap(), q.instantiate(false).unwrap());
    assert_eq!(a.tick(), 1);
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(a.state().balance("account:store:a", "example:widget"), 12);
    a.check_invariants().unwrap();
}

#[test]
fn tampered_package_is_rejected() {
    let mut v = stock_package().to_value();
    if let Value::Map(m) = &mut v {
        m.insert("version".into(), "9.9.9".into());
    }
    let e = WorldPackage::from_value(&v).unwrap_err();
    assert!(e.message.contains("package_hash"), "{}", e.message);
}

#[test]
fn failing_setup_names_the_command() {
    let mut p = stock_package();
    p.setup.push(intent(
        "setup:bad",
        "core:consume",
        Value::map([("account", s("account:store:b")), ("resource", s("example:widget")), ("quantity", 1.into())]),
    ));
    let e = p.instantiate(false).err().expect("setup must fail");
    assert!(e.message.contains("setup:bad"), "{}", e.message);
    assert_eq!(e.code, nexus::ErrorCode::InsufficientResource);
}

#[test]
fn rule_traces_attribute_events_to_rules_without_changing_state() {
    let p = stock_package();
    let run = |diagnostics: bool| {
        let mut w = p.instantiate(diagnostics).unwrap();
        let transfer = |q: i64, id: &str| {
            intent(
                id,
                "core:transfer",
                Value::map([("from", s("account:store:a")), ("to", s("account:store:b")), ("resource", s("example:widget")), ("quantity", q.into())]),
            )
        };
        w.submit_command(&transfer(3, "t1")).unwrap();
        w.step().unwrap();
        w.submit_command(&transfer(6, "t2")).unwrap();
        w.step().unwrap();
        w
    };
    let w = run(true);
    assert_eq!(w.command_status("t2").unwrap().status, Status::Completed);
    let traces = w.rule_traces();
    // The setup `produce` is not a transfer, so only the two transfers are considered.
    assert_eq!(traces.len(), 2);
    assert_eq!((traces[0].outcome.as_str(), traces[0].tick), ("condition_false", 2)); // 12 - 3 = 9
    assert_eq!((traces[1].outcome.as_str(), traces[1].tick), ("fired", 3)); // 9 - 6 = 3 < 5
    assert_eq!(traces[1].rule_id, "example:reorder");
    let produced = w.events().iter().find(|e| e.event_id == traces[1].event_ids[0]).unwrap();
    assert_eq!(produced.event_type, "resource.produced");
    assert_eq!(produced.cause_event_ids, vec![traces[1].trigger_event_id.clone()]);
    assert_eq!(w.state().balance("account:store:a", "example:widget"), 13);
    // Diagnostics never affect authoritative state or the journal.
    let quiet = run(false);
    assert!(quiet.rule_traces().is_empty());
    assert_eq!(quiet.state_hash(), w.state_hash());
    assert_eq!(quiet.journal_hash(), w.journal_hash());
}

#[test]
fn catalog_covers_every_core_command() {
    let listed: BTreeSet<&str> = schema::CORE_COMMANDS.iter().map(|c| c.command).collect();
    let mut expected: BTreeSet<&str> = COMMAND_TYPES.iter().copied().filter(|c| !edict::domain::is_command(c) && !edict::general::is_command(c)).collect();
    expected.insert(EMIT);
    assert_eq!(listed, expected);
    for c in schema::CORE_COMMANDS {
        for e in c.emits {
            assert!(schema::event(e).is_some(), "{} emits undocumented event {e}", c.command);
        }
    }
}

/// Runs every core command once and checks the committed events against the catalog: the event types are
/// the declared ones and each payload has exactly the declared fields.
#[test]
fn catalog_matches_committed_events() {
    let mut p = stock_package();
    p.content.rules.clear();
    let mut w = p.instantiate(false).unwrap();
    let acct = |a: &str, q: i64| Value::map([("account", s(a)), ("resource", s("example:widget")), ("quantity", q.into())]);
    let cases: Vec<(&str, Value)> = vec![
        ("core:create_entity", Value::map([("id", s("store:c")), ("type", s("example:store")), ("attrs", Value::map([("open", true.into())]))])),
        ("core:set_attr", Value::map([("entity", s("store:c")), ("key", s("open")), ("value", false.into())])),
        ("core:create_account", Value::map([("id", s("account:store:c")), ("owner", s("store:c"))])),
        ("core:produce", acct("account:store:c", 4)),
        ("core:consume", acct("account:store:c", 1)),
        (
            "core:transfer",
            Value::map([("from", s("account:store:a")), ("to", s("account:store:b")), ("resource", s("example:widget")), ("quantity", 2.into())]),
        ),
        ("core:reserve", acct("account:store:a", 2)),
        ("core:release", acct("account:store:a", 2)),
        ("core:relate", Value::map([("id", s("rel:1")), ("kind", s("example:supplies")), ("from", s("store:a")), ("to", s("store:c"))])),
        ("core:relate", Value::map([("id", s("rel:2")), ("kind", s("example:supplies")), ("from", s("store:b")), ("to", s("store:c"))])),
        ("core:unrelate", Value::map([("id", s("rel:1"))])),
        ("core:archive_entity", Value::map([("entity", s("store:c")), ("transfer_to", s("account:store:a"))])),
        (EMIT, Value::map([("event_type", s("example:note")), ("payload", Value::map([("n", 1.into())]))])),
    ];
    let mut exercised = BTreeSet::new();
    for (i, (ty, params)) in cases.iter().enumerate() {
        let id = format!("case:{i}");
        let r = w.submit_command(&intent(&id, ty, params.clone())).unwrap();
        assert_eq!(r.status, Status::Queued, "{ty}: {}", r.message);
        w.step().unwrap();
        let r = w.command_status(&id).unwrap();
        assert_eq!(r.status, Status::Completed, "{ty}: {}", r.message);
        exercised.insert(*ty);
        if *ty == EMIT {
            continue;
        }
        let spec = schema::command(ty).unwrap();
        for eid in &r.event_refs {
            let ev = w.events().iter().find(|e| &e.event_id == eid).unwrap();
            assert!(spec.emits.contains(&ev.event_type.as_str()), "{ty} committed undeclared {}", ev.event_type);
            let declared: BTreeSet<&str> = schema::event(&ev.event_type).unwrap().fields.iter().map(|(n, _)| *n).collect();
            let actual: BTreeSet<&str> = ev.payload.as_map().unwrap().keys().map(|k| k.as_str()).collect();
            // `resource.transferred` omits the balances when it reports an archive move.
            let archive_move = ev.payload.get("reason").is_some() && ev.event_type == "resource.transferred";
            // `entity.attribute_set` carries its change list (NEXUS `CHANGES_KEY`) only when the value actually
            // changed (195c1f2): the catalog declares the field, and this comparison lets a declared field the
            // event may leave out be absent. Whatever an event does carry must be declared, and every other
            // declared field must be there.
            let optional = ev.event_type == "entity.attribute_set" && !actual.contains("changes");
            if !archive_move {
                let mut expected = declared.clone();
                if optional {
                    expected.remove("changes");
                }
                assert_eq!(actual, expected, "{} payload differs from the catalog", ev.event_type);
            }
        }
    }
    let all: BTreeSet<&str> = schema::CORE_COMMANDS.iter().map(|c| c.command).collect();
    assert_eq!(exercised, all);
    w.check_invariants().unwrap();
}

#[test]
fn catalog_value_lists_profiles_and_operators() {
    let c = schema::catalog();
    assert_eq!(c.get("profiles").and_then(Value::as_list).unwrap().len(), 5);
    assert!(c.get("operators").and_then(Value::as_list).unwrap().contains(&s("lt")));
    assert!(c.get("society_commands").and_then(Value::as_list).unwrap().contains(&s("core:create_place")));
}
