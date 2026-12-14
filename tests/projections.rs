//! Phase 9 (spec 9, 25): content projections are derived from committed state at the end of every tick, in order,
//! and end-of-tick conditions read them. A condition emits an event when it starts and stops holding; a terminal
//! one is reported as the world's end while it holds.

use edict::*;
use nexus::{json, Intent, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn level(e: &str) -> String {
    format!(r#"{{"attr":{{"entity":"{e}","key":"level"}}}}"#)
}

fn world() -> World {
    let mut c = Content::new();
    // The highest of three levels, then a band derived from it.
    c.add_projection(&json::parse(&format!(r#"{{"id":"example:peak","expr":{{"op":"max","args":[{},{},{}]}}}}"#, level("zone:a"), level("zone:b"), level("zone:c"))).unwrap()).unwrap();
    c.add_projection(&json::parse(r#"{"id":"example:band","expr":{"op":"if","args":[{"op":"ge","args":[{"projection":"example:peak"},5]},"high","low"]}}"#).unwrap()).unwrap();
    c.add_condition(&json::parse(r#"{"id":"example:warning","when":{"op":"ge","args":[{"projection":"example:peak"},4]}}"#).unwrap()).unwrap();
    c.add_condition(&json::parse(r#"{"id":"example:overrun","terminal":true,"when":{"op":"ge","args":[{"projection":"example:peak"},8]}}"#).unwrap()).unwrap();
    let mut w = World::create(WorldConfig::new("zones", 1), c).unwrap();
    for (i, z) in ["zone:a", "zone:b", "zone:c"].iter().enumerate() {
        w.submit_command(&cmd(&format!("setup:{i}"), "core:create_entity", Value::map([("id", s(z)), ("type", s("zone")), ("attrs", Value::map([("level", 1.into())]))]))).unwrap();
    }
    w.step().unwrap();
    w
}

fn set(w: &mut World, n: &mut u32, zone: &str, v: i64) {
    *n += 1;
    w.submit_command(&cmd(&format!("op:{n}"), "core:set_attr", Value::map([("entity", s(zone)), ("key", s("level")), ("value", v.into())]))).unwrap();
}

fn count(w: &World, ty: &str) -> usize {
    w.events().iter().filter(|e| e.event_type == ty).count()
}

#[test]
fn projections_follow_state_and_conditions_fire_on_change() {
    let mut w = world();
    let mut n = 0;
    assert_eq!(w.projection("example:peak"), Value::Int(1));
    assert_eq!(w.projection("example:band"), s("low"), "a later projection reads an earlier one in the same tick");
    set(&mut w, &mut n, "zone:b", 4);
    w.step().unwrap();
    assert_eq!(w.projection("example:peak"), Value::Int(4));
    assert_eq!(count(&w, "world.condition_met"), 1, "the warning starts holding");
    assert!(w.terminal_conditions().is_empty());
    w.step().unwrap();
    assert_eq!(count(&w, "world.condition_met"), 1, "no repeat while it keeps holding");
    set(&mut w, &mut n, "zone:c", 9);
    w.step().unwrap();
    assert_eq!(w.projection("example:band"), s("high"));
    assert_eq!(w.terminal_conditions(), vec!["example:overrun".to_string()]);
    set(&mut w, &mut n, "zone:b", 1);
    set(&mut w, &mut n, "zone:c", 1);
    w.step().unwrap();
    assert_eq!(count(&w, "world.condition_cleared"), 2);
    assert!(w.terminal_conditions().is_empty());
}

#[test]
fn projections_round_trip_through_the_manifest() {
    let w = world();
    let again = Content::from_manifest(&w.content().manifest()).unwrap();
    assert_eq!(again.projections.len(), 2);
    assert_eq!(again.conditions.iter().filter(|c| c.terminal).count(), 1);
    assert_eq!(again.manifest_hash(), w.content().manifest_hash());
    let mut bad = Content::new();
    assert!(bad.add_condition(&json::parse(r#"{"id":"example:x","when":true,"terminal":"yes"}"#).unwrap()).is_err());
    assert!(bad.add_projection(&json::parse(r#"{"id":"example:y"}"#).unwrap()).is_err());
}
