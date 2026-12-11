//! The budgets of BA-CAR-001 ED-01.T1 (GEN-08), asserted in release on the workloads `edict::benchmark`
//! defines (spec 26: 100, 1000 and 10000 individuals with a configured relationship degree and action frequency).
//! Ignored by default: run with
//! `cargo test --release --test benchmarks -- --ignored --nocapture`.
//! The budgets, the baseline (99c5d5c, the deep-copy tick backup) and the corrected measurement (the copy-on-write
//! backup, 0ce952b) are recorded in `audit/ba-car-001/BUDGETS.md`; each budget is 1.5 times the corrected
//! measurement, as the build lane brief's rule 4 says.

use edict::benchmark::{self, Workload};

/// (workload, worst tick in microseconds, peak working set in bytes). The numbers are BUDGETS.md's ED-01.T1
/// table: 1.5 times the corrected measurement of 2026-12-06 (the copy-on-write tick backup, release).
const BUDGETS: [(Workload, u128, u64); 3] = [
    (Workload::new(100, 4, 10, 10), 2_997, 20_533_248),
    (Workload::new(1_000, 4, 10, 10), 39_620, 83_994_624),
    (Workload::new(10_000, 4, 10, 10), 403_371, 713_023_488),
];

#[test]
#[ignore = "ED-01.T1 budget test: release only; see audit/ba-car-001/BUDGETS.md"]
fn the_defined_workloads_meet_the_tick_time_and_memory_budgets() {
    // Increasing size, so each workload's working set is read after the smaller ones were dropped.
    for (wl, tick_budget_us, memory_budget_bytes) in BUDGETS {
        let r = benchmark::run(wl).unwrap();
        println!("{}", r);
        let worst = r.worst_tick_us();
        assert!(worst <= tick_budget_us, "{wl:?}: worst tick {worst} us exceeds the budget {tick_budget_us} us");
        let peak = r.peak_working_set_bytes();
        assert!(peak <= memory_budget_bytes, "{wl:?}: peak working set {peak} bytes exceeds the budget {memory_budget_bytes} bytes");
    }
}

/// What one long run measured: the ticks after the setup tick, each timed.
struct LongRun {
    ticks: Vec<std::time::Duration>,
    receipts: usize,
    events: usize,
    peak: u64,
    working_set: u64,
}

fn long_run(wl: Workload) -> LongRun {
    use edict::{World, WorldConfig};
    let mut cfg = WorldConfig::new("bench", 1);
    cfg.max_events_per_tick = usize::MAX;
    let mut w = World::create(cfg, benchmark::content(wl.frequency).unwrap()).unwrap();
    benchmark::setup(&mut w, &wl).unwrap();
    w.step().unwrap();
    let mut ticks = Vec::with_capacity(wl.ticks as usize);
    for _ in 0..wl.ticks {
        let t = std::time::Instant::now();
        w.step().unwrap();
        ticks.push(t.elapsed());
    }
    let m = benchmark::memory();
    LongRun {
        ticks,
        receipts: w.state().receipts.len(),
        events: w.events().len(),
        peak: m.map_or(0, |m| m.peak_working_set_bytes),
        working_set: m.map_or(0, |m| m.working_set_bytes),
    }
}

/// The ED-01.T1 tick-time budget for 1,000 individuals (39,620 us, the worst tick; BUDGETS.md), asserted where the
/// rollback cost of a persistent world is highest: late in a long run. Spec 26's population of 1,000 individuals
/// (accounts, goals, four relationships each) runs 2,000 ticks after its setup tick, as a sparse workload (an action
/// due for 1 percent of the individuals each tick: 10 intents a tick) and as a dense one (10 percent: 100 intents a
/// tick); every intent leaves a receipt, so the dense world ends holding over 200,000. The worst of the last 10 ticks
/// of each run must meet the budget the first ticks of a new world meet (ED-01 correction: "Measure representative
/// sparse and dense workloads"). The peak working set of the process must meet the long-run memory budget. The
/// baseline and corrected measurements are in `audit/ba-car-001/BUDGETS.md` under ED-01.T1 (long run).
#[test]
#[ignore = "ED-01.T1 long-run budget test: release only; see audit/ba-car-001/BUDGETS.md"]
fn the_tick_time_budget_holds_late_in_a_long_run_of_sparse_and_dense_workloads() {
    const TICK_BUDGET_US: u128 = 39_620;
    const LONG_RUN_MEMORY_BUDGET: u64 = LONG_RUN_PEAK_BYTES;
    // Sparse first: the peak working set is the process's, so the dense run's is read after the sparse one. Both are
    // measured and printed before either is judged.
    let mut judged = Vec::new();
    for (name, wl) in [("sparse", Workload::new(1_000, 4, 1, 2_000)), ("dense", Workload::new(1_000, 4, 10, 2_000))] {
        let t0 = std::time::Instant::now();
        let r = long_run(wl);
        let run_ms = t0.elapsed().as_millis();
        let us = |d: &std::time::Duration| d.as_micros();
        let n = r.ticks.len();
        let early: Vec<u128> = r.ticks[..10].iter().map(us).collect();
        let late: Vec<u128> = r.ticks[n - 10..].iter().map(us).collect();
        let worst_late = *late.iter().max().unwrap();
        let mean_early = early.iter().sum::<u128>() / 10;
        let mean_late = late.iter().sum::<u128>() / 10;
        let mean_last_100 = r.ticks[n - 100..].iter().map(us).sum::<u128>() / 100;
        let worst_all = r.ticks.iter().map(us).max().unwrap();
        println!(
            "ED-01.T1 long run {name}: individuals={} frequency={} ticks={} run_ms={run_ms} mean_first_10_us={mean_early} mean_last_10_us={mean_late} worst_last_10_us={worst_late} mean_last_100_us={mean_last_100} worst_any_us={worst_all} receipts={} events={} working_set={} peak_working_set={}",
            wl.individuals, wl.frequency, wl.ticks, r.receipts, r.events, r.working_set, r.peak
        );
        judged.push((name, worst_late, r.peak));
    }
    for (name, worst_late, peak) in judged {
        assert!(worst_late <= TICK_BUDGET_US, "{name}: the worst of the last 10 ticks took {worst_late} us, over the {TICK_BUDGET_US} us budget");
        assert!(peak <= LONG_RUN_MEMORY_BUDGET, "{name}: peak working set {peak} bytes over the {LONG_RUN_MEMORY_BUDGET} byte budget");
    }
}

/// The long-run memory budget (BUDGETS.md, ED-01.T1 long run): 1.5 times the worst corrected measurement (the dense
/// run's peak working set, 430,366,720 bytes; the baseline's was 590,139,392).
const LONG_RUN_PEAK_BYTES: u64 = 645_550_080;
