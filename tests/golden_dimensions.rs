//! Reference harness for work package EDICT-WP1 (relationship values as typed rows).
//!
//! DO NOT EDIT. The master copy is `verify/edict-wp1/golden_dimensions.rs` in the workspace folder and its SHA-256 is
//! recorded in `WORK-PACKAGE.md`. The verifier overwrites any copy in `tests/` with the master before judging.
//!
//! It drives relationship values through every path the engine has (commands, a rule that reads and writes one, decay,
//! clamping, refusal, deactivation, save and restore, the shared query) with a fixed pseudo-random sequence, and prints
//! one line per case. The lines printed on the baseline commit are the golden results. A change of representation must
//! print the same lines.
//!
//! Run: `cargo test --release --test golden_dimensions -- --nocapture --test-threads=1`
//! Cases come from `EDICT_GOLDEN_CASES` ("n,ticks,seed;n,ticks,seed") or the defaults below.

use edict::*;
use nexus::{Intent, Status, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const RULE: &str = r#"{"id":"golden:slight","trigger":"golden:slighted",
    "effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"by"},"to":{"event_field":"of"},"dimension":"golden:trust",
        "value":{"op":"sub","args":[{"dimension":{"from":{"event_field":"by"},"to":{"event_field":"of"},"name":"golden:trust"}},{"event_field":"amount"}]}}},
      {"type":"core:set_dimension","args":{"from":{"event_field":"of"},"to":{"event_field":"by"},"dimension":"golden:fear",
        "value":{"op":"add","args":[{"dimension":{"from":{"event_field":"of"},"to":{"event_field":"by"},"name":"golden:fear"}},{"event_field":"amount"}]}}}]}"#;

const DIMS: [(&str, i64, i64, i64, i64); 3] = [("golden:trust", 0, 1000, 100, 3), ("golden:fear", -500, 500, 0, 7), ("golden:debt", 0, 1000, 0, 0)];

fn content() -> Content {
    let mut c = Content::new();
    c.add_rule(&nexus::json::parse(RULE).unwrap()).unwrap();
    c
}

fn config() -> WorldConfig {
    let mut cfg = WorldConfig::new("golden", 11);
    cfg.max_events_per_tick = 1_000_000;
    cfg
}

/// The ids are deliberately not zero-padded, so text order and number order differ ("person:10" < "person:2").
fn person(i: u64) -> String {
    format!("person:{i}")
}

struct Run {
    w: World,
    n: u64,
    ops: u64,
    read_sum: i64,
    statuses: [u64; 4],
}

impl Run {
    fn submit(&mut self, ty: &str, p: Value) -> String {
        self.ops += 1;
        let id = format!("op{}", self.ops);
        let _ = self.w.submit_command(&cmd(&id, ty, p));
        id
    }

    fn step(&mut self, ids: &[String]) {
        self.w.step().unwrap();
        for id in ids {
            let k = match self.w.command_status(id).map(|r| r.status) {
                Ok(Status::Completed) => 0,
                Ok(Status::Rejected) => 1,
                Ok(_) => 2,
                Err(_) => 3,
            };
            self.statuses[k] += 1;
        }
    }

    fn read(&mut self, from: &str, to: &str, dim: &str) {
        let q = nexus::SharedQuery::Relationship { from: from.into(), to: to.into(), dimension: dim.into() }.to_value();
        if let Ok(page) = nexus::Provider::query_at(&self.w, None, &q, &nexus::Observer::unrestricted("golden")) {
            for item in &page.items {
                self.read_sum = self.read_sum.wrapping_mul(31).wrapping_add(item.get("value").and_then(Value::as_int).unwrap_or(-7777));
            }
        }
    }

    /// One tick of the fixed sequence.
    fn tick(&mut self, rng: &mut Rng, t: u64) {
        let mut ids = Vec::new();
        for _ in 0..(self.n / 4).max(2) {
            let (a, b) = (rng.below(self.n + 1), rng.below(self.n + 1)); // n itself names nobody: a refusal
            let (dim, lo, hi, _, _) = DIMS[rng.below(4).min(2) as usize];
            let dim = if rng.below(50) == 0 { "golden:undefined" } else { dim };
            let value = lo - 100 + rng.below((hi - lo + 200) as u64) as i64; // outside the bounds now and then: clamped
            ids.push(self.submit("core:set_dimension", Value::map([("from", s(&person(a))), ("to", s(&person(b))), ("dimension", s(dim)), ("value", value.into())])));
        }
        if t % 3 == 0 {
            let (a, b) = (rng.below(self.n), rng.below(self.n));
            ids.push(self.submit("core:emit", Value::map([("event_type", s("golden:slighted")), ("payload", Value::map([("by", s(&person(a))), ("of", s(&person(b))), ("amount", ((rng.below(90) + 1) as i64).into())]))])));
        }
        if t % 41 == 5 {
            ids.push(self.submit("core:deactivate_individual", Value::map([("individual", s(&person(rng.below(self.n))))])));
        }
        self.step(&ids);
        for _ in 0..8 {
            let (a, b) = (rng.below(self.n + 1), rng.below(self.n + 1));
            let dim = ["golden:trust", "golden:fear", "golden:debt", "golden:undefined"][rng.below(4) as usize];
            self.read(&person(a), &person(b), dim);
        }
        self.w.check_invariants().unwrap();
    }
}

fn events_hash(w: &World) -> String {
    let all: Vec<Value> = w
        .events()
        .iter()
        .map(|e| Value::List(vec![e.event_type.as_str().into(), Value::List(e.subject_ids.iter().map(|x| x.as_str().into()).collect()), e.payload.clone(), Value::List(e.cause_event_ids.iter().map(|x| x.as_str().into()).collect())]))
        .collect();
    nexus::json::hash(&Value::List(all))
}

fn case(n: u64, ticks: u64, seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut r = Run { w: World::create(config(), content()).unwrap(), n, ops: 0, read_sum: 0, statuses: [0; 4] };
    let mut ids = Vec::new();
    for (name, min, max, initial, decay) in DIMS {
        ids.push(r.submit("core:define_dimension", Value::map([("name", s(name)), ("min", min.into()), ("max", max.into()), ("initial", initial.into()), ("decay", decay.into())])));
    }
    for i in 0..n {
        ids.push(r.submit("core:create_individual", Value::map([("id", s(&person(i))), ("display_name", s(&person(i)))])));
    }
    r.step(&ids);
    for t in 0..ticks / 2 {
        r.tick(&mut rng, t);
    }
    // Save, restore, and run both on: the restored world must stay equal to the one that never stopped.
    let checkpoint = r.w.export_checkpoint();
    let mut twin = Run { w: World::restore(config(), content(), &checkpoint).unwrap(), n, ops: r.ops, read_sum: r.read_sum, statuses: r.statuses };
    let mut twin_rng = Rng(rng.0);
    assert_eq!(twin.w.state_hash(), r.w.state_hash(), "a restored world has the hash of the one saved");
    for t in ticks / 2..ticks {
        r.tick(&mut rng, t);
        twin.tick(&mut twin_rng, t);
    }
    assert_eq!(twin.w.state_hash(), r.w.state_hash(), "a restored world stays equal to the one that never stopped");
    assert_eq!(twin.read_sum, r.read_sum);
    let dims = r.w.state().recs("relationship_dimensions").count();
    let changed = r.w.events().iter().filter(|e| e.event_type == "relationship.dimension_changed").count();
    format!("GOLDEN n={n} ticks={ticks} seed={seed} state={} events={} event_hash={} dims={dims} changed={changed} reads={} statuses={:?}", r.w.state_hash(), r.w.events().len(), events_hash(&r.w), r.read_sum, r.statuses)
}

fn cases() -> Vec<(u64, u64, u64)> {
    let text = std::env::var("EDICT_GOLDEN_CASES").unwrap_or_else(|_| "6,40,1;40,60,2;150,45,3;12,400,4".to_string());
    text.split(';').filter(|c| !c.trim().is_empty()).map(|c| { let p: Vec<u64> = c.split(',').map(|x| x.trim().parse().unwrap()).collect(); (p[0], p[1], p[2]) }).collect()
}

#[test]
fn golden_dimension_results() {
    let lines: Vec<String> = cases().into_iter().map(|(n, t, seed)| case(n, t, seed)).collect();
    for l in &lines {
        println!("{l}");
    }
    if let Ok(path) = std::env::var("EDICT_GOLDEN_EXPECT") {
        let want = std::fs::read_to_string(&path).unwrap();
        let want: Vec<&str> = want.lines().filter(|l| l.starts_with("GOLDEN ")).collect();
        assert_eq!(lines.iter().map(String::as_str).collect::<Vec<_>>(), want, "the results differ from the golden file {path}");
    }
}

/// Timing. `edges` relationship values exist; only `moving` of them are away from their initial value and decaying.
/// Prints the mean time of a tick in which nothing is submitted. A tick should cost what moves, not what exists.
fn decay_tick_micros(edges: u64, moving: u64) -> u128 {
    let people = 2_000u64;
    let mut r = Run { w: World::create(config(), Content::new()).unwrap(), n: people, ops: 0, read_sum: 0, statuses: [0; 4] };
    let mut ids = vec![r.submit("core:define_dimension", Value::map([("name", s("golden:trust")), ("min", 0.into()), ("max", 1_000_000.into()), ("initial", 100.into()), ("decay", 1.into())]))];
    for i in 0..people {
        ids.push(r.submit("core:create_individual", Value::map([("id", s(&person(i))), ("display_name", s(&person(i)))])));
    }
    r.step(&ids);
    let mut made = 0u64;
    'outer: for a in 0..people {
        let mut ids = Vec::new();
        for b in 0..people {
            if a == b { continue; }
            if made == edges { r.step(&ids); break 'outer; }
            // The first `moving` edges start far from the initial value and decay for the whole measurement.
            let value: i64 = if made < moving { 900_000 } else { 100 };
            ids.push(r.submit("core:set_dimension", Value::map([("from", s(&person(a))), ("to", s(&person(b))), ("dimension", s("golden:trust")), ("value", value.into())])));
            made += 1;
        }
        r.step(&ids);
    }
    assert_eq!(r.w.state().recs("relationship_dimensions").count() as u64, edges);
    for _ in 0..3 { r.w.step().unwrap(); }
    let rounds = 20u32;
    let before = r.w.events().len();
    let start = std::time::Instant::now();
    for _ in 0..rounds { r.w.step().unwrap(); }
    let per = start.elapsed().as_micros() / rounds as u128;
    assert_eq!((r.w.events().len() - before) as u64, moving * rounds as u64, "each moving value changes once a tick, and nothing else happens");
    per
}

#[test]
#[ignore = "timing: run in release with --ignored"]
fn a_decay_tick_costs_what_moves_not_what_exists() {
    let small = decay_tick_micros(20_000, 1_000);
    let large = decay_tick_micros(200_000, 1_000);
    let ratio_x100 = large * 100 / small.max(1);
    println!("TIMING edges=20000 moving=1000 tick_us={small}");
    println!("TIMING edges=200000 moving=1000 tick_us={large}");
    println!("TIMING ratio_x100={ratio_x100}");
    if std::env::var("EDICT_GOLDEN_ENFORCE_RATIO").is_ok() {
        assert!(ratio_x100 <= 200, "ten times the values at rest made a tick {ratio_x100}/100 times slower; the limit is 2.00");
    }
}
