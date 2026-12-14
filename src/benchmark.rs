//! Benchmark scenarios of spec 26 and addendum E13: a world of N individuals, each with an account, an active
//! goal and `degree` relationships, where a content action fires for `frequency` percent of the individuals each
//! tick (a rotating subset), so every tick enumerates N candidates at the decision phase and resolves the due
//! intents. Records tick latency, memory, event count, candidate count and checkpoint size.
//!
//! One workload definition serves `edict bench` and the budget test (`tests/benchmarks.rs`; the budgets and the
//! measurements are in `audit/ba-car-001/BUDGETS.md`).

use crate::{Content, World, WorldConfig};
use nexus::{json, Intent, Result, Value};
use std::time::{Duration, Instant};

pub const FOOD: &str = "example:food";
/// The action each individual may take: one unit of food consumed.
pub const ACTION: &str = "example:forage";
/// The goal that keeps every individual a decision-maker.
pub const GOAL: &str = "example:forage";
/// The entity attribute that orders the individuals for the rotating subset.
const INDEX: &str = "example:index";

/// A benchmark workload. `frequency` is the percent of individuals whose action is due each tick (it divides 100);
/// `degree` the relationships each individual has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Workload {
    pub individuals: usize,
    pub degree: usize,
    pub frequency: i64,
    pub ticks: i64,
}

impl Workload {
    pub const fn new(individuals: usize, degree: usize, frequency: i64, ticks: i64) -> Self {
        Workload { individuals, degree, frequency, ticks }
    }
}

/// Process memory in bytes: the working set now, and the peak since the process began. Windows reads the process
/// counters; elsewhere none is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
}

#[cfg(windows)]
pub fn memory() -> Option<Memory> {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(process: *mut core::ffi::c_void, counters: *mut Counters, cb: u32) -> i32;
    }
    let mut c = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY: the counter struct is initialized with its size and passed by pointer; the handle is the pseudo-handle of this process.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (ok != 0).then_some(Memory { working_set_bytes: c.working_set_size as u64, peak_working_set_bytes: c.peak_working_set_size as u64 })
}

#[cfg(not(windows))]
pub fn memory() -> Option<Memory> {
    None
}

/// What one run measured.
#[derive(Clone, Debug)]
pub struct Report {
    pub workload: Workload,
    pub setup: Duration,
    /// Per tick over the measured ticks: the mean and the worst.
    pub mean_tick: Duration,
    pub worst_tick: Duration,
    pub total_tick: Duration,
    pub events: usize,
    /// Candidates the decision phase evaluated: the sum over the measured ticks of the individuals with an active
    /// goal times the content's actions (what phase 6 examines for each).
    pub candidates_evaluated: usize,
    /// Intents the resolver gave a receipt to in the measured ticks (the due subset).
    pub intents_resolved: usize,
    pub checkpoint_bytes: usize,
    pub state_bytes: usize,
    pub journal_bytes: usize,
    pub memory_after_setup: Option<Memory>,
    pub memory_end: Option<Memory>,
    pub state_hash: String,
}

impl Report {
    pub fn worst_tick_us(&self) -> u128 {
        self.worst_tick.as_micros()
    }

    pub fn peak_working_set_bytes(&self) -> u64 {
        self.memory_end.map_or(0, |m| m.peak_working_set_bytes)
    }

    pub fn to_value(&self) -> Value {
        let us = |d: Duration| d.as_micros() as i64;
        let mut m: Vec<(&str, Value)> = vec![
            ("individuals", (self.workload.individuals as i64).into()),
            ("degree", (self.workload.degree as i64).into()),
            ("frequency", self.workload.frequency.into()),
            ("ticks", self.workload.ticks.into()),
            ("setup_ms", (self.setup.as_millis() as i64).into()),
            ("mean_tick_us", us(self.mean_tick).into()),
            ("worst_tick_us", us(self.worst_tick).into()),
            ("total_tick_us", us(self.total_tick).into()),
            ("events", (self.events as i64).into()),
            ("candidates_evaluated", (self.candidates_evaluated as i64).into()),
            ("intents_resolved", (self.intents_resolved as i64).into()),
            ("checkpoint_bytes", (self.checkpoint_bytes as i64).into()),
            ("state_bytes", (self.state_bytes as i64).into()),
            ("journal_bytes", (self.journal_bytes as i64).into()),
        ];
        if let Some(a) = self.memory_after_setup {
            m.push(("working_set_after_setup_bytes", (a.working_set_bytes as i64).into()));
        }
        if let Some(e) = self.memory_end {
            m.push(("working_set_end_bytes", (e.working_set_bytes as i64).into()));
            m.push(("peak_working_set_bytes", (e.peak_working_set_bytes as i64).into()));
        }
        m.push(("state_hash", self.state_hash.as_str().into()));
        Value::Map(m.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", json::encode(&self.to_value()))
    }
}

/// The content of a workload: food, a rule that stocks every new account, and the action, whose precondition is
/// due for the rotating subset: individual `index mod period == tick mod period`.
pub fn content(frequency: i64) -> Result<Content> {
    if !(1..=100).contains(&frequency) || 100 % frequency != 0 {
        return Err(nexus::NexusError::new(nexus::ErrorCode::InvalidSchema, "frequency must be a percent that divides 100"));
    }
    let period = 100 / frequency;
    let mut c = Content::new();
    c.add_resource(FOOD)?;
    c.add_rule(&json::parse(
        r#"{"id":"example:bench_starter_food","trigger":"account.created",
            "effects":[{"type":"core:produce","args":{"account":{"event_field":"id"},"resource":"example:food","quantity":1000000}}]}"#,
    )?)?;
    c.add_action(&json::parse(&format!(
        r#"{{"id":"{ACTION}","command":"core:consume",
            "precondition":{{"op":"eq","args":[{{"op":"mod","args":[{{"attr":{{"entity":{{"event_field":"actor_id"}},"key":"{INDEX}"}}}},{period}]}},{{"op":"mod","args":[{{"event_field":"tick"}},{period}]}}]}},
            "parameters":{{"account":{{"op":"concat","args":["account:",{{"event_field":"actor_id"}}]}},"resource":"{FOOD}","quantity":1}}}}"#
    ))?)?;
    Ok(c)
}

fn intent(id: String, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id, issuer_id: "host:bench".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn person(i: usize) -> String {
    format!("person:{i}")
}

/// Submits the setup commands, all due at tick 1: the individuals, their accounts, goals and index attribute, and
/// the relationships.
pub fn setup(w: &mut World, wl: &Workload) -> Result<()> {
    let n = wl.individuals;
    let degree = wl.degree.min(n.saturating_sub(1));
    let s = |x: &str| Value::from(x);
    for i in 0..n {
        let p = person(i);
        let id = p.as_str();
        let acct = format!("account:{p}");
        w.submit_command(&intent(format!("bench:ind:{i}"), "core:create_individual", Value::map([("id", s(id)), ("display_name", s(id))])))?;
        w.submit_command(&intent(format!("bench:acct:{i}"), "core:create_account", Value::map([("id", s(&acct)), ("owner", s(id))])))?;
        w.submit_command(&intent(format!("bench:idx:{i}"), "core:set_attr", Value::map([("entity", s(id)), ("key", s(INDEX)), ("value", (i as i64).into())])))?;
        w.submit_command(&intent(format!("bench:goal:{i}"), "core:set_goal", Value::map([("individual", s(id)), ("name", s(GOAL))])))?;
        for k in 1..=degree {
            let to = person((i + k) % n);
            w.submit_command(&intent(format!("bench:rel:{i}:{k}"), "core:relate", Value::map([("kind", s("knows")), ("from", s(id)), ("to", s(&to))])))?;
        }
    }
    Ok(())
}

/// Creates the world, runs the setup tick and the measured ticks, and reports. The measured ticks are 2 ..= ticks + 1.
pub fn run(wl: Workload) -> Result<Report> {
    let m0 = memory();
    let t0 = Instant::now();
    let mut cfg = WorldConfig::new("bench", 1);
    // The setup tick of the largest workload commits 90,000 events; the default reaction budget (10,000 a tick)
    // would defer the rest into the measured ticks (AT-19), which are to be the steady state.
    cfg.max_events_per_tick = usize::MAX;
    let mut w = World::create(cfg, content(wl.frequency)?)?;
    setup(&mut w, &wl)?;
    w.step()?;
    let setup = t0.elapsed();
    let m1 = memory();
    let mut worst = Duration::ZERO;
    let mut total = Duration::ZERO;
    let mut candidates = 0usize;
    let events_before = w.events().len();
    let actions = w.content().actions.len();
    for _ in 0..wl.ticks.max(1) {
        let t = Instant::now();
        w.step()?;
        let d = t.elapsed();
        worst = worst.max(d);
        total += d;
        let with_goal = w.state().recs("goals").filter(|(_, g)| g.get("status").and_then(Value::as_str) == Some("active")).count();
        candidates += with_goal * actions;
    }
    let m2 = memory();
    let ticks = wl.ticks.max(1) as u32;
    let intents_resolved = w.state().receipts.keys().filter(|k| k.starts_with("auto:")).count();
    let cp = json::encode(&w.export_checkpoint());
    let state_bytes = json::encode(&w.state().to_value()).len();
    let journal_bytes = json::encode(&Value::List(w.events().iter().map(nexus::Event::to_value).collect())).len();
    Ok(Report {
        workload: wl,
        setup,
        mean_tick: total / ticks,
        worst_tick: worst,
        total_tick: total,
        events: w.events().len() - events_before,
        candidates_evaluated: candidates,
        intents_resolved,
        checkpoint_bytes: cp.len(),
        state_bytes,
        journal_bytes,
        memory_after_setup: m1.or(m0),
        memory_end: m2,
        state_hash: w.state_hash(),
    })
}
