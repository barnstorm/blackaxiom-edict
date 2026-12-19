//! The changed-cell watcher for stabilization (tw 702 followup): a rule whose condition reads only its binding
//! entity's attributes is evaluated for the subjects whose cells changed, not for every subject of its type
//! each round; a rule whose condition reads anything else -- the tick, another entity -- is evaluated for every
//! subject, as stabilization always was. Boundary, group and round semantics are unchanged: what applies
//! returns to the waiting set, the group order holds, and a rule that never settles still aborts its unit at
//! its max_iterations (tests/general.rs). A stabilization condition of a declared type reads the binding
//! entity's columns straight from the population (compiled direct slot reads).

use edict::{Content, World, WorldConfig};
use nexus::{json, Intent, Value};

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
    Value::from(x)
}

fn create(w: &mut World, id: &str, attrs: Value) {
    let i = intent(&format!("c:{id}"), "core:create_entity", Value::map([("id", s(id)), ("type", s("watch:lamp")), ("attrs", attrs)]));
    w.submit_command(&i).unwrap();
}

fn set(w: &mut World, op: &str, id: &str, key: &str, value: Value) {
    let i = intent(&format!("w:{op}"), "core:set_attr", Value::map([("entity", s(id)), ("key", s(key)), ("value", value)]));
    w.submit_command(&i).unwrap();
}

/// A world with one declared type and one stabilization rule. The watched form: `lit == 3` makes it apply, and
/// its effect un-lights the lamp, so it settles. The volatile form reads the tick as well: what the watcher
/// cannot see, so the rule is the safe fallback.
fn content(volatile: bool) -> Content {
    let mut c = Content::new();
    c.add_entity_type(&json::parse(
        r#"{"id":"watch:lamp","attributes":[{"key":"lit","type":"int"},{"key":"note","type":"string"}]}"#,
    ).unwrap())
    .unwrap();
    let condition = if volatile {
        r#"{"op":"eq","args":[{"attr":{"entity":{"event_field":"entity"},"key":"lit"}},{"event_field":"$tick"}]}"#
    } else {
        r#"{"op":"eq","args":[{"attr":{"entity":{"event_field":"entity"},"key":"lit"}},3]}"#
    };
    let effect = if volatile {
        r#"{"type":"core:set_attr","args":{"entity":{"event_field":"entity"},"key":"lit","value":999}}"#
    } else {
        r#"{"type":"core:set_attr","args":{"entity":{"event_field":"entity"},"key":"lit","value":0}}"#
    };
    c.add_stabilization(&json::parse(&format!(
        r#"{{"id":"watch:glow","boundary":"tick","group":0,"entity_type":"watch:lamp","max_iterations":4,"condition":{condition},"effects":[{effect}]}}"#,
    ))
    .unwrap())
    .unwrap();
    c
}

fn applied_to(w: &World, entity: &str) -> usize {
    w.events()
        .iter()
        .filter(|e| e.event_type == "stabilization.applied" && e.subject_ids.first().map(String::as_str) == Some(entity))
        .count()
}

#[test]
fn a_watched_rule_applies_for_the_changed_subject_only() {
    let mut w = World::create(WorldConfig::new("watch", 3), content(false)).unwrap();
    create(&mut w, "lamp:a", Value::map([("lit", 0.into())]));
    create(&mut w, "lamp:b", Value::map([("lit", 0.into())]));
    w.step().unwrap();
    assert_eq!(applied_to(&w, "lamp:a"), 0);
    assert_eq!(applied_to(&w, "lamp:b"), 0);
    set(&mut w, "1", "lamp:b", "lit", 3.into());
    w.step().unwrap();
    // The changed subject alone: the rule applied for it and un-lit it, read back through its column.
    assert_eq!(applied_to(&w, "lamp:b"), 1);
    assert_eq!(w.state().attr("lamp:b", "lit"), Some(0.into()));
    assert_eq!(applied_to(&w, "lamp:a"), 0, "an unchanged subject is not evaluated");
    assert_eq!(w.state().attr("lamp:a", "lit"), Some(0.into()));
    // And the world settles: the next tick with no change evaluates nothing.
    let before = w.stabilization_evaluations();
    w.step().unwrap();
    assert_eq!(w.stabilization_evaluations(), before, "an unchanged world evaluates no stabilization condition");
}

#[test]
fn a_created_entity_that_satisfies_the_rule_applies_without_a_change() {
    let mut w = World::create(WorldConfig::new("watch", 3), content(false)).unwrap();
    create(&mut w, "lamp:a", Value::map([("lit", 3.into())]));
    w.step().unwrap();
    assert_eq!(applied_to(&w, "lamp:a"), 1, "the creation itself routes the rule");
    assert_eq!(w.state().attr("lamp:a", "lit"), Some(0.into()));
}

#[test]
fn a_fallback_rule_is_evaluated_for_every_subject() {
    let mut w = World::create(WorldConfig::new("watch", 3), content(true)).unwrap();
    create(&mut w, "lamp:a", Value::map([("lit", 0.into())]));
    create(&mut w, "lamp:b", Value::map([("lit", 0.into())]));
    w.step().unwrap();
    set(&mut w, "1", "lamp:a", "lit", 2.into());
    let before = w.stabilization_evaluations();
    w.step().unwrap();
    // The volatile condition held for the subject whose lit reached the tick: the rule applied and settled.
    assert_eq!(applied_to(&w, "lamp:a"), 1, "the fallback rule still runs");
    assert_eq!(w.state().attr("lamp:a", "lit"), Some(999.into()));
    assert!(w.stabilization_evaluations() - before >= 2, "the fallback evaluates the whole population");
}

#[test]
fn the_groups_and_rounds_hold_under_the_watcher() {
    let mut c = content(false);
    // A second rule of a higher group, watching the same field: what the first rule writes makes it apply, in
    // the round that follows, in the same unit.
    c.add_stabilization(&json::parse(
        r#"{"id":"watch:seen","boundary":"tick","group":1,"entity_type":"watch:lamp","max_iterations":4,
           "condition":{"op":"and","args":[{"op":"eq","args":[{"attr":{"entity":{"event_field":"entity"},"key":"lit"}},0]},
                                              {"op":"ne","args":[{"attr":{"entity":{"event_field":"entity"},"key":"note"}},"seen"]}]},
           "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"entity"},"key":"note","value":"seen"}},
                      {"type":"core:emit","args":{"event_type":"watch:seen"}}]}"#,
    ).unwrap())
    .unwrap();
    let mut w = World::create(WorldConfig::new("watch", 3), c).unwrap();
    create(&mut w, "lamp:a", Value::map([("lit", 3.into())]));
    w.step().unwrap();
    // Group 0 applied (the lamp un-lit), and the round after it, group 1 saw the un-lit lamp: both events of
    // one unit, the lower group's first.
    let applied: Vec<&str> = w.events().iter().map(|e| e.event_type.as_str()).collect();
    let glow = applied.iter().position(|t| *t == "stabilization.applied").expect("group 0 applied");
    let seen = applied.iter().position(|t| *t == "watch:seen").expect("group 1 applied in the round that follows");
    assert!(glow < seen, "the lower group's effects come first");
    w.check_invariants().unwrap();
}

#[test]
fn the_work_of_a_watched_rule_follows_the_changes_not_the_population() {
    // The measured sparse-work check: with a population of 400 and one changed cell, a watched rule evaluates a
    // handful of conditions while the fallback rule of the same shape evaluates the whole population every
    // round. The measure is the count of evaluated conditions, not a time, so it does not move with the
    // machine's load.
    let n = 400;
    let mut watched_world = World::create(WorldConfig::new("watch", 3), content(false)).unwrap();
    for i in 0..n {
        create(&mut watched_world, &format!("lamp:{i}"), Value::map([("lit", 0.into())]));
    }
    watched_world.step().unwrap();
    let quiesced = watched_world.stabilization_evaluations();
    set(&mut watched_world, "same", "lamp:17", "lit", 0.into()); // a change to a value it already had: no mark
    set(&mut watched_world, "one", "lamp:17", "lit", 1.into()); // a change the condition answers false
    watched_world.step().unwrap();
    let changed = watched_world.stabilization_evaluations() - quiesced;
    assert!(changed <= 2, "{changed} evaluations for one changed cell in a population of {n}");

    let mut fallback_world = World::create(WorldConfig::new("watch", 3), content(true)).unwrap();
    for i in 0..n {
        create(&mut fallback_world, &format!("lamp:{i}"), Value::map([("lit", 0.into())]));
    }
    fallback_world.step().unwrap();
    let quiesced = fallback_world.stabilization_evaluations();
    set(&mut fallback_world, "one", "lamp:17", "lit", 1.into());
    fallback_world.step().unwrap();
    let full = fallback_world.stabilization_evaluations() - quiesced;
    assert!(full >= n as u64, "the fallback rule evaluates the whole population: {full}");
    assert!(changed * 100 < full, "the watcher is sparse by two orders of magnitude: {changed} against {full}");
}
