use edict::*;
use nexus::{json, Intent, Observer, Status, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn world() -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    World::create(WorldConfig::new("domain", 11), c).unwrap()
}

/// Submits one command, steps a tick and returns the final receipt status.
fn run(w: &mut World, ty: &str, p: Value) -> Status {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = format!("op{}", N.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    let r = w.submit_command(&cmd(&id, ty, p)).unwrap();
    if r.status == Status::Rejected {
        return Status::Rejected;
    }
    w.step().unwrap();
    w.command_status(&id).unwrap().status
}

fn s(x: &str) -> Value {
    x.into()
}

fn q(w: &World, v: Value) -> Vec<Value> {
    w.query(&v, &Observer::unrestricted("test")).unwrap().items
}

fn individual(w: &mut World, id: &str, place: Option<&str>) {
    let mut p = vec![("id", s(id)), ("display_name", s(id))];
    if let Some(pl) = place {
        p.push(("place", s(pl)));
    }
    assert_eq!(run(w, "core:create_individual", Value::map(p)), Status::Completed);
}

fn places(w: &mut World) {
    for (id, cap) in [("place:a", 2), ("place:b", 5), ("place:c", 5), ("place:d", 5)] {
        assert_eq!(run(w, "core:create_place", Value::map([("id", s(id)), ("name", s(id)), ("capacity", cap.into())])), Status::Completed);
    }
    let link = |w: &mut World, f: &str, t: &str, c: i64| {
        assert_eq!(run(w, "core:link_places", Value::map([("from", s(f)), ("to", s(t)), ("cost", c.into()), ("bidirectional", true.into())])), Status::Completed)
    };
    link(w, "place:a", "place:b", 1);
    link(w, "place:b", "place:d", 5);
    link(w, "place:a", "place:c", 2);
    link(w, "place:c", "place:d", 2);
}

#[test]
fn individuals_places_capacity_and_routing() {
    let mut w = world();
    places(&mut w);
    individual(&mut w, "person:1", Some("place:a"));
    individual(&mut w, "person:2", Some("place:a"));
    // capacity
    assert_eq!(run(&mut w, "core:create_individual", Value::map([("id", s("person:3")), ("display_name", s("x")), ("place", s("place:a"))])), Status::Failed);
    assert!(q(&w, Value::map([("kind", s("records")), ("collection", s("individuals")), ("id", s("person:3"))])).is_empty());
    // least cost a->d is via c (4) not b (6)
    let r = &q(&w, Value::map([("kind", s("route")), ("from", s("place:a")), ("to", s("place:d"))]))[0];
    assert_eq!(r.get("cost"), Some(&Value::Int(4)));
    // only adjacent moves
    assert_eq!(run(&mut w, "core:relocate_individual", Value::map([("individual", s("person:1")), ("place", s("place:d"))])), Status::Failed);
    assert_eq!(run(&mut w, "core:relocate_individual", Value::map([("individual", s("person:1")), ("place", s("place:b"))])), Status::Completed);
    assert_eq!(w.state().rec("individuals", "person:1").unwrap().get("place_id"), Some(&s("place:b")));
    assert_eq!(run(&mut w, "core:set_availability", Value::map([("individual", s("person:1")), ("status", s("unavailable"))])), Status::Completed);
}

#[test]
fn institutions_offices_authority_and_decisions() {
    let mut w = world();
    for i in ["person:1", "person:2", "person:3"] {
        individual(&mut w, i, None);
    }
    let charter = Value::map([("decision_procedure", s("majority")), ("delegate_office", s("office:chair"))]);
    assert_eq!(run(&mut w, "core:create_institution", Value::map([("id", s("inst:council")), ("name", s("c")), ("charter", charter)])), Status::Completed);
    for i in ["person:1", "person:2", "person:3"] {
        assert_eq!(run(&mut w, "core:add_member", Value::map([("institution", s("inst:council")), ("individual", s(i))])), Status::Completed);
    }
    assert_eq!(run(&mut w, "core:create_office", Value::map([("id", s("office:chair")), ("institution", s("inst:council")), ("title", s("chair"))])), Status::Completed);
    assert_eq!(run(&mut w, "core:appoint", Value::map([("office", s("office:chair")), ("individual", s("person:1"))])), Status::Completed);
    assert_eq!(run(&mut w, "core:appoint", Value::map([("office", s("office:chair")), ("individual", s("person:2"))])), Status::Failed);

    let decide = |w: &mut World, proc: &str, votes: Value| {
        run(w, "core:institution_decide", Value::map([("institution", s("inst:council")), ("proposal", s("p")), ("procedure", s(proc)), ("votes", votes)]));
        let ev = w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), &Observer::unrestricted("t"), 100000).unwrap().events;
        ev.iter().rev().find(|e| e.event_type == "institution.decided").unwrap().payload.get("outcome").unwrap().as_str().unwrap().to_string()
    };
    let v = |a: &str, b: &str, c: &str| Value::map([("person:1", s(a)), ("person:2", s(b)), ("person:3", s(c))]);
    assert_eq!(decide(&mut w, "majority", v("yes", "yes", "no")), "accepted");
    assert_eq!(decide(&mut w, "majority", v("yes", "no", "no")), "rejected");
    assert_eq!(decide(&mut w, "consensus", v("yes", "yes", "no")), "rejected");
    assert_eq!(decide(&mut w, "delegated", v("yes", "no", "no")), "accepted");

    // deny overrides allow
    run(&mut w, "core:grant_authority", Value::map([("subject", s("inst:council")), ("action", s("tax")), ("effect", s("allow"))]));
    let auth = |w: &World| q(w, Value::map([("kind", s("authorised")), ("individual", s("person:2")), ("action", s("tax"))]))[0].get("authorised").and_then(Value::as_bool).unwrap();
    assert!(auth(&w));
    run(&mut w, "core:grant_authority", Value::map([("subject", s("person:2")), ("action", s("tax")), ("effect", s("deny"))]));
    assert!(!auth(&w));

    // deactivation vacates the office and ends memberships atomically
    assert_eq!(run(&mut w, "core:deactivate_individual", Value::map([("individual", s("person:1"))])), Status::Completed);
    let office = w.state().rec("offices", "office:chair").unwrap();
    assert_eq!(office.get("holder"), Some(&Value::Null));
    let ev = w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), &Observer::unrestricted("t"), 100000).unwrap().events;
    assert!(ev.iter().any(|e| e.event_type == "office.vacated"));
    assert_eq!(run(&mut w, "core:appoint", Value::map([("office", s("office:chair")), ("individual", s("person:1"))])), Status::Failed);
}

#[test]
fn commitments_settle_and_expire() {
    let mut w = world();
    individual(&mut w, "person:1", None);
    individual(&mut w, "person:2", None);
    run(&mut w, "core:create_account", Value::map([("id", s("account:1")), ("owner", s("person:1"))]));
    run(&mut w, "core:create_account", Value::map([("id", s("account:2")), ("owner", s("person:2"))]));
    run(&mut w, "core:produce", Value::map([("account", s("account:1")), ("resource", s("example:food")), ("quantity", 10.into())]));
    let mk = |w: &mut World, id: &str, due: Option<i64>| {
        let mut p = vec![("id", s(id)), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 4.into())];
        if let Some(d) = due {
            p.push(("due_tick", d.into()));
        }
        assert_eq!(run(w, "core:create_commitment", Value::map(p)), Status::Completed);
    };
    mk(&mut w, "commitment:1", None);
    let settle = Value::map([("commitment", s("commitment:1")), ("from_account", s("account:1")), ("to_account", s("account:2"))]);
    // proposed commitments cannot be settled
    assert_eq!(run(&mut w, "core:settle_commitment", settle.clone()), Status::Failed);
    assert_eq!(run(&mut w, "core:transition_commitment", Value::map([("commitment", s("commitment:1")), ("to", s("accepted"))])), Status::Completed);
    assert_eq!(run(&mut w, "core:settle_commitment", settle.clone()), Status::Completed);
    assert_eq!(run(&mut w, "core:settle_commitment", settle), Status::Failed);
    let b = q(&w, Value::map([("kind", s("balance")), ("account", s("account:2")), ("resource", s("example:food"))]));
    assert_eq!(b[0].get("balance"), Some(&Value::Int(4)));
    // illegal transition
    assert_eq!(run(&mut w, "core:transition_commitment", Value::map([("commitment", s("commitment:1")), ("to", s("cancelled"))])), Status::Failed);
    // overdue commitments expire
    let due = w.state().tick + 2;
    mk(&mut w, "commitment:2", Some(due));
    w.advance_to(due + 2, None).unwrap();
    assert_eq!(w.state().rec("commitments", "commitment:2").unwrap().get("status"), Some(&s("expired")));
}

#[test]
fn beliefs_are_scoped_and_not_corroborated_by_repetition() {
    let mut w = world();
    individual(&mut w, "person:1", None);
    individual(&mut w, "person:2", None);
    run(&mut w, "core:assert_fact", Value::map([("id", s("fact:1")), ("subject", s("place:a")), ("predicate", s("has_food")), ("value", true.into())]));
    let belief = |c: i64, src: &str| Value::map([("holder", s("person:1")), ("fact", s("fact:1")), ("confidence", c.into()), ("source", s(src))]);
    run(&mut w, "core:set_belief", belief(500, "person:2"));
    run(&mut w, "core:set_belief", belief(500, "person:2"));
    let conf = |w: &World| w.state().rec("beliefs", "belief:person:1:fact:1").unwrap().get("confidence").and_then(Value::as_int).unwrap();
    assert_eq!(conf(&w), 500);
    run(&mut w, "core:set_belief", belief(500, "person:3"));
    assert_eq!(conf(&w), 750);
    assert_eq!(run(&mut w, "core:set_belief", Value::map([("holder", s("person:1")), ("fact", s("fact:1")), ("confidence", 2000.into())])), Status::Rejected);

    let ask = |obs: Observer| w.query(&Value::map([("kind", s("records")), ("collection", s("beliefs"))]), &obs).unwrap().items.len();
    assert_eq!(ask(Observer::scoped("person:1", &[])), 1);
    assert_eq!(ask(Observer::scoped("person:2", &[])), 0);
    assert_eq!(ask(Observer::unrestricted("host")), 1);
    let ev = |obs: &Observer| w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), obs, 1000).unwrap().events.iter().filter(|e| e.event_type == "belief.updated").count();
    assert_eq!(ev(&Observer::scoped("person:2", &[])), 0);
    assert_eq!(ev(&Observer::scoped("person:2", &["belief:person:1"])), 3);
}

#[test]
fn external_tasks_are_idempotent_and_expire() {
    let mut w = world();
    assert_eq!(run(&mut w, "core:create_external_task", Value::map([("id", s("task:1")), ("kind", s("narrate"))])), Status::Completed);
    let res = |key: &str, v: i64| Value::map([("task", s("task:1")), ("idempotency_key", s(key)), ("result", v.into())]);
    assert_eq!(run(&mut w, "core:resolve_external_task", res("k1", 1)), Status::Completed);
    let _ = w.revision();
    assert_eq!(run(&mut w, "core:resolve_external_task", res("k1", 1)), Status::Completed);
    assert_eq!(w.state().rec("external_tasks", "task:1").unwrap().get("status"), Some(&s("completed")));
    assert_eq!(run(&mut w, "core:resolve_external_task", res("k2", 2)), Status::Failed);

    let exp = w.state().tick + 2;
    run(&mut w, "core:create_external_task", Value::map([("id", s("task:2")), ("kind", s("x")), ("expires_tick", exp.into())]));
    w.advance_to(exp + 1, None).unwrap();
    assert_eq!(w.state().rec("external_tasks", "task:2").unwrap().get("status"), Some(&s("expired")));
    assert_eq!(run(&mut w, "core:resolve_external_task", Value::map([("task", s("task:2")), ("idempotency_key", s("z"))])), Status::Failed);
}

#[test]
fn failed_domain_commands_leave_no_partial_state() {
    let mut w = world();
    individual(&mut w, "person:1", None);
    let before = w.state().hash();
    assert_eq!(run(&mut w, "core:relocate_individual", Value::map([("individual", s("person:1")), ("place", s("place:none"))])), Status::Failed);
    assert_eq!(run(&mut w, "core:add_member", Value::map([("institution", s("inst:none")), ("individual", s("person:1"))])), Status::Failed);
    // receipts differ; compare the domain portion only
    let strip = |h: &World| json::encode(&Value::Map(h.state().records.iter().map(|(k, m)| (k.clone(), Value::Map(m.iter().map(|(i, r)| (i.clone(), r.as_ref().clone())).collect()))).collect()));
    let mut w2 = world();
    individual(&mut w2, "person:1", None);
    assert_eq!(strip(&w), strip(&w2));
    assert_ne!(before, "");
}

#[test]
fn domain_worlds_replay_and_restore_identically() {
    let build = |w: &mut World| {
        places(w);
        individual(w, "person:1", Some("place:a"));
        individual(w, "person:2", Some("place:b"));
        run(w, "core:relocate_individual", Value::map([("individual", s("person:1")), ("place", s("place:b"))]));
        run(w, "core:create_institution", Value::map([("id", s("inst:x")), ("name", s("x"))]));
        run(w, "core:add_member", Value::map([("institution", s("inst:x")), ("individual", s("person:1"))]));
    };
    let mut a = world();
    build(&mut a);
    let cp = a.export_checkpoint();
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let b = World::restore(WorldConfig::new("domain", 11), c, &cp).unwrap();
    assert_eq!(a.state().hash(), b.state().hash());

    let mut c2 = Content::new();
    c2.add_resource("example:food").unwrap();
    let log = a.command_log().to_vec();
    let r = World::replay(WorldConfig::new("domain", 11), c2, &log, a.state().tick).unwrap();
    assert_eq!(a.state().hash(), r.state().hash());
}

#[test]
fn version_one_checkpoints_migrate() {
    let text = std::fs::read_to_string("tests/fixtures/checkpoint_v1.json").unwrap();
    let cp = json::parse(&text).unwrap();
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut w = World::restore(WorldConfig::new("legacy", 5), c, &cp).unwrap();
    assert_eq!(w.state().accounts["account:a"].balance("example:food"), 7);
    // a migrated world continues to work, and re-exports at the current version
    assert_eq!(run(&mut w, "core:create_place", Value::map([("name", s("p"))])), Status::Completed);
    assert_eq!(w.export_checkpoint().get("format_version"), Some(&Value::Int(4)));
    // tampering is still detected
    let mut bad = cp.clone();
    if let Value::Map(m) = &mut bad {
        m.insert("tick".into(), 99.into());
    }
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    assert!(World::restore(WorldConfig::new("legacy", 5), c, &bad).is_err());
}

#[test]
fn candidate_actions_score_with_stable_ties() {
    let cand = |id: &str, g: i64, cost: i64| Value::map([("id", s(id)), ("goal_contribution", g.into()), ("resource_cost", cost.into())]);
    let list = vec![cand("act:b", 10, 2), cand("act:a", 10, 2), cand("act:c", 3, 0)];
    let (idx, ranked) = domain::choose(&list, 10).unwrap();
    assert_eq!(list[idx].get("id"), Some(&s("act:a")));
    assert_eq!(ranked.iter().map(|r| r.1).collect::<Vec<_>>(), vec![8, 8, 3]);
    // the decision budget bounds how many candidates are examined
    assert_eq!(domain::choose(&list, 1).unwrap().1.len(), 1);
}
