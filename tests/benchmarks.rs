//! The budgets of BA-CAR-001 ED-01.T1 (GEN-08), asserted in release on the workloads `edict::benchmark`
//! defines (spec 26: 100, 1000 and 10000 individuals with a configured relationship degree and action frequency).
//! Ignored by default: run with
//! `cargo test --release --test benchmarks -- --ignored --nocapture`.
//! Each workload is measured in a process of its own (the test binary runs itself again for it), so a peak working
//! set is that workload's alone and not a figure left by another test or an earlier workload in the same process;
//! the tests hold one lock while they measure, so no two workloads are timed at once.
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
    const TEST: &str = "the_defined_workloads_meet_the_tick_time_and_memory_budgets";
    if let Some(i) = child_key() {
        let (wl, _, _) = BUDGETS[i.parse::<usize>().unwrap()];
        let r = benchmark::run(wl).unwrap();
        println!("{}", r);
        println!("RESULT {} {}", r.worst_tick_us(), r.peak_working_set_bytes());
        return;
    }
    let _alone = alone();
    let mut judged = Vec::new();
    for (i, (wl, tick_budget_us, memory_budget_bytes)) in BUDGETS.into_iter().enumerate() {
        let (lines, result) = measured_alone(TEST, &i.to_string());
        for l in lines.iter().filter_map(|l| l.find('{').map(|i| &l[i..])) {
            println!("{l}");
        }
        judged.push((wl, result[0], tick_budget_us, result[1], memory_budget_bytes));
    }
    for (wl, worst, tick_budget_us, peak, memory_budget_bytes) in judged {
        assert!(worst as u128 <= tick_budget_us, "{wl:?}: worst tick {worst} us exceeds the budget {tick_budget_us} us");
        assert!(peak <= memory_budget_bytes, "{wl:?}: peak working set {peak} bytes exceeds the budget {memory_budget_bytes} bytes");
    }
}

/// The variable that tells a run of this binary it is measuring one workload for a parent test, and which.
const CHILD: &str = "EDICT_BENCHMARK_WORKLOAD";

fn child_key() -> Option<String> {
    std::env::var(CHILD).ok()
}

/// One lock for every test in this binary while it measures, so no two workloads are timed at once.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `test` again in a new process of this binary for the workload `key`, and returns what it printed and the
/// numbers on its `RESULT` line. Run with one test thread, the harness writes `test <name> ... ` before the test's
/// first line, so a line is found by its marker wherever it starts. The peak working set it reports is that process's, so that workload's alone.
fn measured_alone(test: &str, key: &str) -> (Vec<String>, Vec<u64>) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD, key)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "the measuring run for {key} failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<String> = stdout.lines().map(str::to_owned).collect();
    let result = lines
        .iter()
        .find_map(|l| l.find("RESULT ").map(|i| &l[i + "RESULT ".len()..]))
        .unwrap_or_else(|| panic!("the measuring run for {key} printed no result:\n{stdout}"))
        .split(' ')
        .map(|n| n.parse().unwrap())
        .collect();
    (lines, result)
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
/// sparse and dense workloads"). The peak working set of each run's process must meet the long-run memory budget. The
/// baseline and corrected measurements are in `audit/ba-car-001/BUDGETS.md` under ED-01.T1 (long run).
#[test]
#[ignore = "ED-01.T1 long-run budget test: release only; see audit/ba-car-001/BUDGETS.md"]
fn the_tick_time_budget_holds_late_in_a_long_run_of_sparse_and_dense_workloads() {
    const TEST: &str = "the_tick_time_budget_holds_late_in_a_long_run_of_sparse_and_dense_workloads";
    const TICK_BUDGET_US: u128 = 39_620;
    const LONG_RUN_MEMORY_BUDGET: u64 = LONG_RUN_PEAK_BYTES;
    const WORKLOADS: [(&str, Workload); 2] =
        [("sparse", Workload::new(1_000, 4, 1, 2_000)), ("dense", Workload::new(1_000, 4, 10, 2_000))];
    if let Some(key) = child_key() {
        let (name, wl) = WORKLOADS.into_iter().find(|(n, _)| *n == key).unwrap();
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
        println!("RESULT {worst_late} {}", r.peak);
        return;
    }
    // Each workload in a process of its own, both measured and printed before either is judged.
    let _alone = alone();
    let mut judged = Vec::new();
    for (name, _) in WORKLOADS {
        let (lines, result) = measured_alone(TEST, name);
        for l in lines.iter().filter_map(|l| l.find("ED-01.T1 long run").map(|i| &l[i..])) {
            println!("{l}");
        }
        judged.push((name, result[0] as u128, result[1]));
    }
    for (name, worst_late, peak) in judged {
        assert!(worst_late <= TICK_BUDGET_US, "{name}: the worst of the last 10 ticks took {worst_late} us, over the {TICK_BUDGET_US} us budget");
        assert!(peak <= LONG_RUN_MEMORY_BUDGET, "{name}: peak working set {peak} bytes over the {LONG_RUN_MEMORY_BUDGET} byte budget");
    }
}

/// The long-run memory budget (BUDGETS.md, ED-01.T1 long run): 1.5 times the worst corrected measurement (the dense
/// run's peak working set, 430,366,720 bytes; the baseline's was 590,139,392).
const LONG_RUN_PEAK_BYTES: u64 = 645_550_080;
