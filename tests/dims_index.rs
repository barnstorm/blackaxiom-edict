//! Acceptance test for work package EDICT-WP1. DO NOT EDIT. The master copy is `verify/edict-wp1/dims_index.rs`.
//!
//! It does not compile on the baseline: it names the three functions the work package adds to `edict::State`.
//!   fn dims_from(&self, from: &str, dimension: &str) -> Vec<(String, i64)>    // (to, value), ordered by `to` as text
//!   fn dims_toward(&self, to: &str, dimension: &str) -> Vec<(String, i64)>    // (from, value), ordered by `from` as text
//!   fn dims_match_records(&self) -> Result<(), String>                        // the table rebuilt from the records equals the table held
//! What they return is compared here with a plain reading of every record, after every tick, through commands,
//! refusals, a rule, decay, a failed tick's undo, and a save and restore.

use edict::*;
use nexus::{Intent, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

const DIMS: [&str; 3] = ["idx:trust", "idx:fear", "idx:debt"];
const PEOPLE: u64 = 23;

fn person(i: u64) -> String {
    format!("p:{i}")
}

/// Every lookup the table answers, checked against reading every record.
fn check(w: &World, when: &str) {
    let st = w.state();
    st.dims_match_records().unwrap_or_else(|e| panic!("{when}: the table and the records differ: {e}"));
    for dim in DIMS.iter().copied().chain(["idx:undefined"]) {
        for i in 0..=PEOPLE {
            let who = person(i);
            let mut from: Vec<(String, i64)> = Vec::new();
            let mut toward: Vec<(String, i64)> = Vec::new();
            for (_, r) in st.recs("relationship_dimensions") {
                if r.get("dimension").and_then(Value::as_str) != Some(dim) {
                    continue;
                }
                let (f, t, v) = (r.get("from").and_then(Value::as_str).unwrap(), r.get("to").and_then(Value::as_str).unwrap(), r.get("value").and_then(Value::as_int).unwrap());
                if f == who {
                    from.push((t.to_string(), v));
                }
                if t == who {
                    toward.push((f.to_string(), v));
                }
            }
            from.sort();
            toward.sort();
            assert_eq!(st.dims_from(&who, dim), from, "{when}: dims_from({who}, {dim})");
            assert_eq!(st.dims_toward(&who, dim), toward, "{when}: dims_toward({who}, {dim})");
        }
    }
}

fn world() -> World {
    let mut c = Content::new();
    c.add_rule(&nexus::json::parse(r#"{"id":"idx:slight","trigger":"idx:slighted","effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"by"},"to":{"event_field":"of"},"dimension":"idx:fear","value":{"op":"add","args":[{"dimension":{"from":{"event_field":"by"},"to":{"event_field":"of"},"name":"idx:fear"}},{"event_field":"amount"}]}}}]}"#).unwrap()).unwrap();
    let mut cfg = WorldConfig::new("idx", 5);
    cfg.max_events_per_tick = 1_000_000;
    World::create(cfg, c).unwrap()
}

fn drive(w: &mut World, rng: &mut Rng, ops: &mut u64, ticks: u64, tag: &str) {
    for t in 0..ticks {
        for _ in 0..6 {
            *ops += 1;
            let (a, b) = (rng.below(PEOPLE + 1), rng.below(PEOPLE + 1));
            let dim = if rng.below(20) == 0 { "idx:undefined" } else { DIMS[rng.below(3) as usize] };
            let _ = w.submit_command(&cmd(&format!("op{ops}"), "core:set_dimension", Value::map([("from", s(&person(a))), ("to", s(&person(b))), ("dimension", s(dim)), ("value", (rng.below(1400) as i64 - 200).into())])));
        }
        if t % 4 == 1 {
            *ops += 1;
            let _ = w.submit_command(&cmd(&format!("op{ops}"), "core:emit", Value::map([("event_type", s("idx:slighted")), ("payload", Value::map([("by", s(&person(rng.below(PEOPLE)))), ("of", s(&person(rng.below(PEOPLE)))), ("amount", 40.into())]))])));
        }
        if t % 29 == 7 {
            *ops += 1;
            let _ = w.submit_command(&cmd(&format!("op{ops}"), "core:deactivate_individual", Value::map([("individual", s(&person(rng.below(PEOPLE))))])));
        }
        w.step().unwrap();
        check(w, &format!("{tag} tick {t}"));
    }
}

#[test]
fn the_table_answers_what_reading_every_record_answers() {
    let mut w = world();
    let (mut rng, mut ops) = (Rng(99), 0u64);
    let defs = [("idx:trust", 0, 1000, 100, 3), ("idx:fear", -500, 500, 0, 7), ("idx:debt", 0, 1000, 0, 0)];
    for (name, min, max, initial, decay) in defs {
        ops += 1;
        w.submit_command(&cmd(&format!("op{ops}"), "core:define_dimension", Value::map([("name", s(name)), ("min", min.into()), ("max", max.into()), ("initial", initial.into()), ("decay", decay.into())]))).unwrap();
    }
    for i in 0..PEOPLE {
        ops += 1;
        w.submit_command(&cmd(&format!("op{ops}"), "core:create_individual", Value::map([("id", s(&person(i))), ("display_name", s(&person(i)))]))).unwrap();
    }
    w.step().unwrap();
    check(&w, "after setup");
    drive(&mut w, &mut rng, &mut ops, 60, "first run");

    // A tick that fails is undone whole (spec 16.3: the event limit), and the table goes back with the records.
    let before = (w.state_hash(), w.state().dims_from(&person(1), "idx:trust"));
    let mut small = WorldConfig::new("idx", 5);
    small.max_events_per_tick = 1;
    let mut tight = World::restore(small, world_content(), &w.export_checkpoint()).unwrap();
    check(&tight, "restored under a tight limit");
    for k in 0..5 {
        ops += 1;
        let _ = tight.submit_command(&cmd(&format!("op{ops}"), "core:set_dimension", Value::map([("from", s(&person(1))), ("to", s(&person(2 + k))), ("dimension", s("idx:trust")), ("value", 777.into())])));
    }
    let _ = tight.step();
    check(&tight, "after a tick over its event limit");
    assert_eq!((w.state_hash(), w.state().dims_from(&person(1), "idx:trust")), before, "the first world is untouched by its copy");

    // Save and restore: the table is rebuilt from the records, and both worlds stay equal.
    let mut cfg = WorldConfig::new("idx", 5);
    cfg.max_events_per_tick = 1_000_000;
    let mut twin = World::restore(cfg, world_content(), &w.export_checkpoint()).unwrap();
    check(&twin, "restored");
    let (mut rng2, mut ops2) = (Rng(rng.0), ops);
    drive(&mut w, &mut rng, &mut ops, 40, "second run");
    drive(&mut twin, &mut rng2, &mut ops2, 40, "twin");
    assert_eq!(w.state_hash(), twin.state_hash());
}

fn world_content() -> Content {
    let mut c = Content::new();
    c.add_rule(&nexus::json::parse(r#"{"id":"idx:slight","trigger":"idx:slighted","effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"by"},"to":{"event_field":"of"},"dimension":"idx:fear","value":{"op":"add","args":[{"dimension":{"from":{"event_field":"by"},"to":{"event_field":"of"},"name":"idx:fear"}},{"event_field":"amount"}]}}}]}"#).unwrap()).unwrap();
    c
}
