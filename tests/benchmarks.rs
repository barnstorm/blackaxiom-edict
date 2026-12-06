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
