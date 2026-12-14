//! Places that offer work (EDICT places with capacity reserved for an activity; ANIMUS 14.3). A place declares a
//! world action it offers and how many may do it at once. An individual takes a slot before doing the work, and
//! the slot is freed when it finishes, walks away or leaves the world.

use edict::*;
use nexus::{json, Intent, Status, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn run(w: &mut World, id: &str, ty: &str, p: Value) -> nexus::Receipt {
    let r = w.submit_command(&cmd(id, ty, p)).unwrap();
    assert_eq!(r.status, Status::Queued, "{ty}: {}", r.message);
    w.step().unwrap();
    w.command_status(id).unwrap()
}

/// As `run`, but the command is carried out as `actor`.
fn act(w: &mut World, id: &str, actor: &str, ty: &str, p: Value) -> nexus::Receipt {
    let mut c = cmd(id, ty, p);
    c.actor_ref = Some(actor.into());
    w.submit_command(&c).unwrap();
    w.step().unwrap();
    w.command_status(id).unwrap()
}

fn world() -> World {
    let mut c = Content::new();
    c.add_action(&json::parse(r#"{"id":"example:smith","command":"core:emit"}"#).unwrap()).unwrap();
    c.add_action(&json::parse(r#"{"id":"example:beg","command":"core:emit"}"#).unwrap()).unwrap();
    let mut w = World::create(WorldConfig::new("offers", 3), c).unwrap();
    let setup = vec![
        ("core:create_place", Value::map([("id", s("place:forge")), ("name", s("Forge"))])),
        ("core:create_place", Value::map([("id", s("place:yard")), ("name", s("Yard"))])),
        ("core:link_places", Value::map([("from", s("place:forge")), ("to", s("place:yard")), ("bidirectional", true.into())])),
        ("core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A")), ("place", s("place:forge"))])),
        ("core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B")), ("place", s("place:forge"))])),
        ("core:create_individual", Value::map([("id", s("person:c")), ("display_name", s("C")), ("place", s("place:yard"))])),
        ("core:offer_work", Value::map([("id", s("offer:anvil")), ("place", s("place:forge")), ("action", s("example:smith")), ("capacity", 1.into())])),
    ];
    for (i, (ty, p)) in setup.into_iter().enumerate() {
        let r = run(&mut w, &format!("setup:{i}"), ty, p);
        assert_eq!(r.status, Status::Completed, "{ty}: {}", r.message);
    }
    w
}

fn take(who: &str) -> Value {
    Value::map([("offer", s("offer:anvil")), ("individual", s(who))])
}

fn last<'a>(w: &'a World, ty: &str) -> &'a nexus::Event {
    w.events().iter().rev().find(|e| e.event_type == ty).unwrap_or_else(|| panic!("no {ty} event"))
}

#[test]
fn work_a_place_offers_is_taken_before_it_is_done_and_only_by_as_many_as_it_holds() {
    let mut w = world();
    let opened = last(&w, "offer.opened");
    assert_eq!((opened.payload.get("place"), opened.payload.get("available")), (Some(&s("place:forge")), Some(&true.into())));

    // The offered action is refused to someone who has not taken a slot; an action no place offers is free.
    let r = act(&mut w, "smith:a0", "person:a", "example:smith", Value::map([]));
    assert_eq!(r.status, Status::Failed);
    assert!(r.message.contains("has not taken a place that offers example:smith"), "{}", r.message);
    assert_eq!(act(&mut w, "beg:a", "person:a", "example:beg", Value::map([])).status, Status::Completed);

    // One slot: A takes it, B is refused, and C is not even there.
    assert_eq!(run(&mut w, "take:a", "core:take_offer", take("person:a")).status, Status::Completed);
    let taken = last(&w, "offer.taken");
    assert_eq!((taken.payload.get("remaining"), taken.payload.get("available")), (Some(&0.into()), Some(&false.into())));
    let r = run(&mut w, "take:b", "core:take_offer", take("person:b"));
    assert!(r.status == Status::Failed && r.message.contains("at capacity 1"), "{}", r.message);
    let r = run(&mut w, "take:c", "core:take_offer", take("person:c"));
    assert!(r.status == Status::Failed && r.message.contains("is not at place:forge"), "{}", r.message);
    assert_eq!(run(&mut w, "take:a2", "core:take_offer", take("person:a")).status, Status::Failed, "one slot each");

    // With the slot, the work is done.
    assert_eq!(act(&mut w, "smith:a1", "person:a", "example:smith", Value::map([])).status, Status::Completed);
    assert_eq!(act(&mut w, "smith:b1", "person:b", "example:smith", Value::map([])).status, Status::Failed);

    // Walking away frees the slot, and says why.
    assert_eq!(run(&mut w, "move:a", "core:relocate_individual", Value::map([("individual", s("person:a")), ("place", s("place:yard"))])).status, Status::Completed);
    let left = last(&w, "offer.left");
    assert_eq!((left.payload.get("individual"), left.payload.get("reason"), left.payload.get("available")), (Some(&s("person:a")), Some(&s("departed")), Some(&true.into())));
    assert_eq!(run(&mut w, "take:b2", "core:take_offer", take("person:b")).status, Status::Completed);

    // Closing stops new takers but lets the worker finish; finishing frees the slot.
    assert_eq!(run(&mut w, "close", "core:set_offer", Value::map([("offer", s("offer:anvil")), ("open", false.into())])).status, Status::Completed);
    assert_eq!(last(&w, "offer.closed").payload.get("available"), Some(&false.into()));
    assert_eq!(act(&mut w, "smith:b2", "person:b", "example:smith", Value::map([])).status, Status::Completed);
    assert_eq!(run(&mut w, "leave:b", "core:leave_offer", take("person:b")).status, Status::Completed);
    assert_eq!(last(&w, "offer.left").payload.get("reason"), Some(&s("finished")));
    let r = run(&mut w, "take:b3", "core:take_offer", take("person:b"));
    assert!(r.status == Status::Failed && r.message.contains("is closed"), "{}", r.message);

    // Reopened with room for two; leaving the world frees a slot too.
    assert_eq!(run(&mut w, "open", "core:set_offer", Value::map([("offer", s("offer:anvil")), ("open", true.into()), ("capacity", 2.into())])).status, Status::Completed);
    assert_eq!(run(&mut w, "take:b4", "core:take_offer", take("person:b")).status, Status::Completed);
    assert_eq!(last(&w, "offer.taken").payload.get("remaining"), Some(&1.into()));
    assert_eq!(run(&mut w, "gone:b", "core:deactivate_individual", Value::map([("individual", s("person:b"))])).status, Status::Completed);
    assert_eq!(last(&w, "offer.left").payload.get("reason"), Some(&s("deactivation")));
    assert_eq!(w.state().recs("offer_slots").count(), 0);
    w.check_invariants().unwrap();

    // Offers and slots are state: they survive a save.
    let mut w2 = world();
    run(&mut w2, "take:a", "core:take_offer", take("person:a"));
    let restored = World::restore(WorldConfig::new("offers", 3), w2.content().clone(), &w2.export_checkpoint()).unwrap();
    assert_eq!(restored.state_hash(), w2.state_hash());
    assert_eq!(restored.state().recs("offer_slots").count(), 1);
}
