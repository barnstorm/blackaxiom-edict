//! Historical state reconstruction, replay from checkpoint, and lineage (BA-CAR-001 ED-04; EDICT 18, 20, 23;
//! addendum E12.3).

use edict::{Content, World, WorldConfig};
use nexus::{json, Intent, Observer, Provider, Status, Value};
use std::time::Instant;

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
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

fn at(mut i: Intent, tick: i64) -> Intent {
    i.effective_tick = Some(tick);
    i
}

fn food_content() -> Content {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_rule(
        &json::parse(
            r#"{"id":"example:stock_notice","trigger":"resource.produced",
                "condition":{"op":"ge","args":[{"event_field":"balance"},10]},
                "effects":[{"type":"core:emit","args":{"event_type":"example:stock_high","payload":{"map":{"account":{"event_field":"account"},"balance":{"event_field":"balance"}}}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c
}

fn setup_world(cfg: WorldConfig, content: Content) -> World {
    let mut w = World::create(cfg, content).unwrap();
    assert_eq!(w.submit_command(&cmd("c:e", "core:create_entity", Value::map([("id", "store:a".into()), ("type", "store".into())]))).unwrap().status, Status::Queued);
    assert_eq!(w.submit_command(&cmd("c:a", "core:create_account", Value::map([("id", "account:a".into()), ("owner", "store:a".into())]))).unwrap().status, Status::Queued);
    assert_eq!(w.submit_command(&cmd("c:p0", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 4.into())]))).unwrap().status, Status::Queued);
    w
}

/// ED-04.T1: checkpointing at tick 15 and replaying from that checkpoint with the accepted command log suffix
/// reaches the exact state hash and journal hash of the uninterrupted run at tick 30.
#[test]
fn replay_from_a_checkpoint_and_the_log_after_it_reaches_the_uninterrupted_state() {
    let c = food_content();
    let cfg = WorldConfig::new("hist", 7);
    let mut w = setup_world(cfg.clone(), c.clone());
    // Schedule commands before and after tick 15.
    w.submit_command(&at(cmd("p:5", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 5)).unwrap();
    w.submit_command(&at(cmd("p:12", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 12)).unwrap();
    w.advance_to(15, None).unwrap();
    let cp15 = w.export_checkpoint();

    w.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 5.into())])), 20)).unwrap();
    w.submit_command(&at(cmd("p:28", "core:consume", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 28)).unwrap();
    w.advance_to(30, None).unwrap();

    let suffix = w.command_log_after(15);
    assert_eq!(suffix.len(), 2, "only commands after tick 15 are in the suffix");

    let replayed = World::replay_from(cfg, c, &cp15, &suffix, 30).unwrap();
    assert_eq!(replayed.state_hash(), w.state_hash());
    assert_eq!(replayed.journal_hash(), w.journal_hash());
    assert_eq!(replayed.state().balance("account:a", "example:food"), 13);
    replayed.check_invariants().unwrap();
}

/// A rejected log entry during `World::replay_from` aborts the replay and names the offending command.
#[test]
fn a_rejected_log_entry_aborts_the_replay_and_names_the_command() {
    let c = food_content();
    let cfg = WorldConfig::new("hist-bad", 7);
    let mut w = setup_world(cfg.clone(), c.clone());
    w.advance_to(10, None).unwrap();
    let cp10 = w.export_checkpoint();

    let bad_cmd = at(cmd("cmd:bad_op_42", "core:unknown_action_xyz", Value::map([])), 12);
    let err = World::replay_from(cfg.clone(), c.clone(), &cp10, &[bad_cmd], 15).err().expect("expected replay error");
    assert!(
        err.message.contains("cmd:bad_op_42"),
        "expected error to name the rejected command, got: {}",
        err.message
    );

    // A command whose effective tick is already in the past relative to the checkpoint is also rejected and named.
    let past_cmd = at(cmd("cmd:too_late_99", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 1.into())])), 5);
    let err2 = World::replay_from(cfg, c, &cp10, &[past_cmd], 15).err().expect("expected replay error");
    assert!(
        err2.message.contains("cmd:too_late_99"),
        "expected error to name the past command, got: {}",
        err2.message
    );
}

/// ED-04.T1: `query_at` at a recorded past frontier reconstructs that frontier's state from the nearest checkpoint
/// (caching one reconstruction) and returns lineage references (cause_event_ids, correlation_id).
#[test]
fn query_at_a_recorded_frontier_returns_that_state_with_lineage() {
    let c = food_content();
    let cfg = WorldConfig::new("hist-q", 7);
    let mut w = setup_world(cfg, c);
    w.advance_to(5, None).unwrap();
    w.record_checkpoint();

    w.submit_command(&at(cmd("p:10", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 6.into())])), 10)).unwrap();
    w.advance_to(10, None).unwrap();
    let hash_at_10 = w.state_hash();
    let rev_at_10 = w.state().revision;
    let frontier_at_10 = w.frontier();

    w.submit_command(&at(cmd("p:20", "core:consume", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 20)).unwrap();
    w.advance_to(25, None).unwrap();
    assert_eq!(w.state().balance("account:a", "example:food"), 7);

    let obs = Observer::unrestricted("test:observer");
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);

    // Query at past frontier tick 10 (reconstructs from checkpoint at tick 5 + log up to tick 10).
    let res = w.query_at_frontier(10, &q, &obs).unwrap();
    assert_eq!(res.tick, 10);
    assert_eq!(res.revision, rev_at_10);
    assert_eq!(res.state_hash, hash_at_10);
    assert_eq!(res.page.items.len(), 1);
    assert_eq!(res.page.items[0].get("balance"), Some(&Value::Int(10)));

    // Lineage contains the resource.produced event at tick 10 with correlation_id "p:10" and the rule's
    // example:stock_high event caused by it.
    let produced = res.lineage.iter().find(|l| l.tick == 10 && l.event_type == "resource.produced").expect("produced lineage at tick 10");
    assert_eq!(produced.correlation_id.as_deref(), Some("p:10"));
    let high = res.lineage.iter().find(|l| l.tick == 10 && l.event_type == "example:stock_high").expect("stock_high lineage at tick 10");
    assert!(high.cause_event_ids.contains(&produced.event_id), "stock_high must reference produced event as cause");
    assert_eq!(high.correlation_id.as_deref(), Some("p:10"));

    // A second query at the same frontier hits the single-entry cache and returns identical results without changing world state.
    let res2 = w.query_at_frontier(10, &q, &obs).unwrap();
    assert_eq!(res, res2);
    // And through nexus::Provider::query_at with the recorded Frontier:
    let via_provider = w.query_at(Some(&frontier_at_10), &q, &obs).unwrap();
    assert_eq!(via_provider, res.page);
    assert_eq!(w.state().tick, 25);
    assert_eq!(w.state().balance("account:a", "example:food"), 7);
}

/// A version-1 checkpoint has no `command_log` field; migration supplies an empty command log and the restored
/// world can continue and replay.
#[test]
fn version_one_checkpoint_without_log_migrates_cleanly() {
    let text = std::fs::read_to_string("tests/fixtures/checkpoint_v1.json").unwrap();
    let cp = json::parse(&text).unwrap();
    assert!(cp.get("command_log").is_none(), "v1 fixture has no command_log");

    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let w = World::restore(WorldConfig::new("legacy", 5), c.clone(), &cp).unwrap();
    assert!(w.command_log().is_empty(), "migrated v1 checkpoint has an empty command log");
    assert_eq!(w.state().balance("account:a", "example:food"), 7);

    // Replay from the v1 checkpoint with a new command after its tick (tick 2).
    let extra = at(cmd("c4", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 4);
    let replayed = World::replay_from(WorldConfig::new("legacy", 5), c, &cp, &[extra], 5).unwrap();
    assert_eq!(replayed.state().balance("account:a", "example:food"), 10);
}

/// By default, a checkpoint carries only the accepted command log suffix after the checkpoint's cursor; when
/// `WorldConfig::checkpoint_full_log` is enabled, it carries the full accepted log.
#[test]
fn checkpoint_carries_suffix_by_default_and_full_log_when_configured() {
    let c = food_content();
    let mut cfg_suffix = WorldConfig::new("cp-suffix", 7);
    assert!(!cfg_suffix.checkpoint_full_log, "suffix is the default");
    let mut w1 = setup_world(cfg_suffix.clone(), c.clone());
    w1.submit_command(&at(cmd("p:5", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 5)).unwrap();
    w1.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 20)).unwrap();
    w1.advance_to(10, None).unwrap();
    let cp_suffix = w1.export_checkpoint();
    let suffix_log = cp_suffix.get("command_log").and_then(Value::as_list).expect("command_log present");
    assert_eq!(suffix_log.len(), 1, "only the pending command at tick 20 is in the suffix log at tick 10");

    cfg_suffix.checkpoint_full_log = true;
    let mut w2 = setup_world(cfg_suffix, c);
    w2.submit_command(&at(cmd("p:5", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 5)).unwrap();
    w2.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 20)).unwrap();
    w2.advance_to(10, None).unwrap();
    let cp_full = w2.export_checkpoint();
    let full_log = cp_full.get("command_log").and_then(Value::as_list).expect("command_log present");
    assert_eq!(full_log.len(), 5, "all 5 accepted commands are in the full log");
}

/// ED-04.T3: historical query latency and checkpoint storage growth meet the approved budgets (BUDGETS.md).
#[test]
#[ignore]
fn a_history_query_meets_its_budget() {
    let c = food_content();
    let cfg = WorldConfig::new("hist-bench", 7);
    let mut w = setup_world(cfg, c);
    // 200 ticks, 1 command every 2 ticks (100 commands), checkpoint every 50 ticks.
    for t in (2..=200).step_by(2) {
        w.submit_command(&at(
            cmd(&format!("p:{t}"), "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 1.into())])),
            t,
        ))
        .unwrap();
    }
    let mut cp_sizes = Vec::new();
    for cp_tick in [50, 100, 150, 200] {
        w.advance_to(cp_tick, None).unwrap();
        let cp = w.record_checkpoint();
        cp_sizes.push((cp_tick, json::encode(&cp).len()));
    }

    let obs = Observer::unrestricted("bench");
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);

    // Cold query at tick 175 (replays 25 ticks from tick 150 checkpoint).
    let t0 = Instant::now();
    let res = w.query_at_frontier(175, &q, &obs).unwrap();
    let cold_us = t0.elapsed().as_micros();
    assert_eq!(res.tick, 175);

    // Warm query at the same frontier (cache hit).
    let t1 = Instant::now();
    let res2 = w.query_at_frontier(175, &q, &obs).unwrap();
    let warm_us = t1.elapsed().as_micros();
    assert_eq!(res, res2);

    // Measure full-log vs suffix-log checkpoint size at tick 200.
    let suffix_bytes = json::encode(&w.export_checkpoint()).len();
    let mut cfg_full = WorldConfig::new("hist-bench", 7);
    cfg_full.checkpoint_full_log = true;
    let mut w_full = setup_world(cfg_full, food_content());
    for t in (2..=200).step_by(2) {
        w_full.submit_command(&at(
            cmd(&format!("p:{t}"), "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 1.into())])),
            t,
        ))
        .unwrap();
    }
    w_full.advance_to(200, None).unwrap();
    let full_bytes = json::encode(&w_full.export_checkpoint()).len();

    eprintln!(
        "ED-04.T3: cold_query_us={cold_us}, warm_query_us={warm_us}, cp_sizes={cp_sizes:?}, suffix_bytes={suffix_bytes}, full_bytes={full_bytes}"
    );
    // Approved budgets (BUDGETS.md, ED-04.T3; 1.5x worst measured release run):
    assert!(cold_us <= 6_864, "cold history query {cold_us} us exceeds 6864 us budget");
    assert!(warm_us <= 767, "warm history query {warm_us} us exceeds 767 us budget");
    assert!(suffix_bytes <= 120_386, "suffix checkpoint {suffix_bytes} bytes exceeds 120386 byte budget");
    let growth_per_50 = (cp_sizes.last().unwrap().1 - cp_sizes.first().unwrap().1) / 3;
    assert!(growth_per_50 <= 7_500, "storage growth {growth_per_50} B/50 ticks exceeds 7500 B budget");
    assert!(suffix_bytes < full_bytes, "suffix checkpoint must be smaller than full-log checkpoint");
}

/// What one long history run measured (ED-04.T3).
#[derive(Debug)]
struct HistoryRun {
    ticks: i64,
    run_ms: u128,
    early_cold: u128,
    early_warm: u128,
    late_cold: u128,
    late_warm: u128,
    checkpoints: usize,
    retained: usize,
    journal_events: usize,
    journal_bytes: usize,
    peak: u64,
}

/// The spec 26 benchmark population (1,000 individuals with accounts, goals and four relationships each; a content
/// action due for a rotating tenth of them each tick, so 100 intents and 100 receipts a tick) over `ticks` ticks, a
/// checkpoint recorded every 100 ticks. A historical query at an early frontier (tick 125) and a late one (75 ticks
/// before the end) is a 25-tick reconstruction from the checkpoint before it when cold, and the cached reconstruction
/// when warm; each gives the state the world had at that tick.
fn history_run(ticks: i64) -> HistoryRun {
    use edict::benchmark::{self, Workload};
    const INTERVAL: i64 = 100;
    let (early, late) = (125, ticks - 75);
    let wl = Workload::new(1_000, 4, 10, ticks);
    let mut cfg = WorldConfig::new("bench", 1);
    cfg.max_events_per_tick = usize::MAX;
    let mut w = World::create(cfg, benchmark::content(wl.frequency).unwrap()).unwrap();
    benchmark::setup(&mut w, &wl).unwrap();
    let mut live = std::collections::BTreeMap::new();
    let run = Instant::now();
    while w.state().tick < ticks {
        w.step().unwrap();
        let t = w.state().tick;
        if t == early || t == late {
            live.insert(t, w.state_hash());
        }
        if t % INTERVAL == 0 {
            w.record_checkpoint();
        }
    }
    let run_ms = run.elapsed().as_millis();
    let obs = Observer::unrestricted("bench");
    let q = Value::map([("kind", "balance".into()), ("account", "account:person:0".into()), ("resource", benchmark::FOOD.into())]);
    let timed = |tick: i64| {
        let t0 = Instant::now();
        let res = w.query_at_frontier(tick, &q, &obs).unwrap();
        let us = t0.elapsed().as_micros();
        assert_eq!(res.tick, tick);
        assert_eq!(res.state_hash, live[&tick], "the frontier of tick {tick} is the state the world had at that tick");
        assert!(res.lineage.iter().any(|l| l.correlation_id.as_deref() == Some("bench:acct:0")), "the lineage reaches the account's creation");
        assert!(res.lineage.iter().all(|l| l.tick <= tick), "the lineage of a frontier holds nothing after it");
        us
    };
    let (early_cold, early_warm) = (timed(early), timed(early));
    let (late_cold, late_warm) = (timed(late), timed(late));
    let fp = w.history_footprint();
    HistoryRun {
        ticks,
        run_ms,
        early_cold,
        early_warm,
        late_cold,
        late_warm,
        checkpoints: fp.checkpoints,
        retained: retained_bytes(&fp),
        journal_events: fp.journal_events,
        journal_bytes: fp.journal_bytes,
        peak: edict::benchmark::memory().map_or(0, |m| m.peak_working_set_bytes),
    }
}

/// What the recorded checkpoints retain, each byte once however many checkpoints share it.
fn retained_bytes(fp: &edict::HistoryFootprint) -> usize {
    fp.retained_bytes
}

/// ED-04.T3 ("Historical query latency and storage growth meet approved budgets for the reference workload") with the
/// retention requirement of the ED-04 correction ("Define retention and query requirements") defined: what history
/// retains grows at most linearly with the world's age, and a historical query's latency does not grow with it. The
/// long-duration workload runs at two lengths, 1,000 and 2,000 ticks, and both runs meet the same budgets: the bytes the
/// recorded checkpoints retain per checkpoint (each byte counted once however many checkpoints share it), the journal's
/// bytes per tick, and the cold and warm latency of a query at the early and at the late frontier. The budgets, the
/// baseline and the corrected measurements are in `audit/ba-car-001/BUDGETS.md` under ED-04.T3.
#[test]
#[ignore]
fn history_queries_and_retained_storage_meet_their_budgets_at_two_run_lengths() {
    let runs: Vec<HistoryRun> = [1_000, 2_000].into_iter().map(history_run).collect();
    for r in &runs {
        eprintln!(
            "ED-04.T3 long run: ticks={} run_ms={} early_cold_us={} early_warm_us={} late_cold_us={} late_warm_us={} checkpoints={} retained_bytes={} retained_per_checkpoint={} journal_events={} journal_bytes={} journal_bytes_per_tick={} peak_working_set={}",
            r.ticks, r.run_ms, r.early_cold, r.early_warm, r.late_cold, r.late_warm, r.checkpoints, r.retained, r.retained / r.checkpoints, r.journal_events, r.journal_bytes, r.journal_bytes as i64 / r.ticks, r.peak
        );
    }
    for r in &runs {
        assert_eq!(r.checkpoints as i64, r.ticks / 100);
        let per_checkpoint = r.retained / r.checkpoints;
        assert!(per_checkpoint <= RETAINED_PER_CHECKPOINT, "{} ticks: {per_checkpoint} bytes retained per checkpoint, over {RETAINED_PER_CHECKPOINT}", r.ticks);
        let per_tick = r.journal_bytes / r.ticks as usize;
        assert!(per_tick <= JOURNAL_PER_TICK, "{} ticks: {per_tick} journal bytes a tick, over {JOURNAL_PER_TICK}", r.ticks);
        for (what, us, budget) in [("early cold", r.early_cold, EARLY_COLD_US), ("early warm", r.early_warm, EARLY_WARM_US), ("late cold", r.late_cold, LATE_COLD_US), ("late warm", r.late_warm, LATE_WARM_US)] {
            assert!(us <= budget, "{} ticks: the {what} query took {us} us, over {budget} us", r.ticks);
        }
    }
}

// The approved budgets (BUDGETS.md, ED-04.T3, two run lengths): 1.5 times the worst corrected release measurement of
// either length; a warm query (measured under 0.2 ms, where scheduler jitter is of the same order) has a floor of 1 ms.
const RETAINED_PER_CHECKPOINT: usize = 13_256_757;
const JOURNAL_PER_TICK: usize = 59_595;
const EARLY_COLD_US: u128 = 697_792;
const EARLY_WARM_US: u128 = 1_000;
const LATE_COLD_US: u128 = 852_291;
const LATE_WARM_US: u128 = 1_000;

/// ED-04.T1 after a restore: the checkpoint a world was restored from is a recorded frontier. A query at a frontier
/// after it is reconstructed from that checkpoint and the log after it, with its lineage; a frontier before it is no
/// longer available and is refused as stale, never answered from a world rebuilt without its history.
#[test]
fn a_restored_world_answers_a_frontier_after_its_checkpoint_and_refuses_one_before_it() {
    let c = food_content();
    let cfg = WorldConfig::new("hist-r", 7);
    let mut w = setup_world(cfg.clone(), c.clone());
    w.submit_command(&at(cmd("p:8", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 2.into())])), 8)).unwrap();
    w.advance_to(15, None).unwrap();
    let cp15 = w.export_checkpoint();

    let mut r = World::restore(cfg, c, &cp15).unwrap();
    r.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 5.into())])), 20)).unwrap();
    r.submit_command(&at(cmd("p:28", "core:consume", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 28)).unwrap();
    r.advance_to(22, None).unwrap();
    let (hash_22, frontier_22) = (r.state_hash(), r.frontier());
    r.advance_to(30, None).unwrap();
    assert_eq!(r.state().balance("account:a", "example:food"), 8, "4 + 2 + 5 - 3");

    let obs = Observer::unrestricted("test:observer");
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);
    // Tick 22 lies after the checkpoint: its state is the checkpoint's with the log after it.
    let at_22 = r.query_at_frontier(22, &q, &obs).unwrap();
    assert_eq!((at_22.tick, at_22.state_hash.as_str()), (22, hash_22.as_str()));
    assert_eq!(at_22.page.items[0].get("balance"), Some(&Value::Int(11)), "4 + 2 + 5, before the consume at 28");
    let produced = at_22.lineage.iter().find(|l| l.tick == 20 && l.event_type == "resource.produced").expect("the produce at 20 in the lineage");
    assert_eq!(produced.correlation_id.as_deref(), Some("p:20"));
    let high = at_22.lineage.iter().find(|l| l.tick == 20 && l.event_type == "example:stock_high").expect("the rule's event at 20");
    assert_eq!(high.cause_event_ids, vec![produced.event_id.clone()]);
    // The history before the checkpoint came with it: the produce at 8 is in the lineage too.
    assert!(at_22.lineage.iter().any(|l| l.tick == 8 && l.correlation_id.as_deref() == Some("p:8")));
    assert_eq!(r.query_at(Some(&frontier_22), &q, &obs).unwrap(), at_22.page);
    // The checkpoint's own tick is answered from it.
    let at_15 = r.query_at_frontier(15, &q, &obs).unwrap();
    assert_eq!(at_15.page.items[0].get("balance"), Some(&Value::Int(6)));
    // A frontier before the checkpoint is not retained by this world: stale, not a wrong answer.
    let err = r.query_at_frontier(10, &q, &obs).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::StaleCursor);
    // The live world did not move.
    assert_eq!((r.tick(), r.state().balance("account:a", "example:food")), (30, 8));
}

/// ED-04.T2: the only retention EDICT applies is the checkpoint's command log, which keeps the suffix after the
/// checkpoint's tick and drops the commands that already ran. It keeps the whole journal, so every causal reference
/// still resolves; an open commitment and its queued settlement survive; and replay from the checkpoint with the
/// log after it reaches the uninterrupted run. A checkpoint whose journal has lost an event is refused: nothing is
/// restored on top of a broken reference.
#[test]
fn the_suffix_log_checkpoint_keeps_causal_references_open_commitments_and_replay() {
    let c = food_content();
    let cfg = WorldConfig::new("hist-keep", 7);
    let mut w = setup_world(cfg.clone(), c.clone());
    for (id, ty, p) in [
        ("i:a", "core:create_individual", Value::map([("id", "person:a".into()), ("display_name", "A".into())])),
        ("i:b", "core:create_individual", Value::map([("id", "person:b".into()), ("display_name", "B".into())])),
        ("a:a", "core:create_account", Value::map([("id", "account:pa".into()), ("owner", "person:a".into())])),
        ("a:b", "core:create_account", Value::map([("id", "account:pb".into()), ("owner", "person:b".into())])),
        ("p:a", "core:produce", Value::map([("account", "account:pa".into()), ("resource", "example:food".into()), ("quantity", 12.into())])),
        ("owe", "core:create_commitment", Value::map([("id", "commitment:1".into()), ("debtor", "person:a".into()), ("creditor", "person:b".into()), ("resource", "example:food".into()), ("quantity", 3.into()), ("due_tick", 40.into())])),
    ] {
        assert_eq!(w.submit_command(&cmd(id, ty, p)).unwrap().status, Status::Queued, "{id}");
    }
    w.submit_command(&at(cmd("accept", "core:transition_commitment", Value::map([("commitment", "commitment:1".into()), ("to", "accepted".into())])), 6)).unwrap();
    // Queued before the checkpoint, due after it: the settlement of the open commitment.
    w.submit_command(&at(cmd("settle", "core:settle_commitment", Value::map([("commitment", "commitment:1".into()), ("from_account", "account:pa".into()), ("to_account", "account:pb".into())])), 25)).unwrap();
    w.advance_to(15, None).unwrap();
    assert_eq!(w.command_status("accept").unwrap().status, Status::Completed, "{}", w.command_status("accept").unwrap().message);
    let cp = w.export_checkpoint();
    assert_eq!(cp.get("command_log").and_then(Value::as_list).map(|l| l.len()), Some(1), "the nine commands that ran are dropped; the settlement due at 25 is kept");
    assert!(w.command_log().len() > 1);

    // The uninterrupted run.
    w.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 7.into())])), 20)).unwrap();
    w.advance_to(30, None).unwrap();
    assert_eq!(w.command_status("settle").unwrap().status, Status::Completed, "{}", w.command_status("settle").unwrap().message);
    assert_eq!(w.state().rec("commitments", "commitment:1").and_then(|c| c.get("status")), Some(&Value::from("fulfilled")));

    // Restored from the suffix-log checkpoint: every cause names an earlier event that is still there.
    let mut r = World::restore(cfg.clone(), c.clone(), &cp).unwrap();
    let ids: std::collections::BTreeSet<&str> = r.events().iter().map(|e| e.event_id.as_str()).collect();
    let mut caused = 0;
    for e in r.events() {
        for cause in &e.cause_event_ids {
            assert!(ids.contains(cause.as_str()), "{} names {cause}, which the checkpoint dropped", e.event_id);
            caused += 1;
        }
    }
    assert!(caused >= 1, "the fixture has caused events (the stock rule's)");
    r.check_invariants().unwrap();
    // The commitment is still open with its terms, and its queued settlement runs after the restore.
    assert_eq!(r.state().rec("commitments", "commitment:1").and_then(|c| c.get("status")), Some(&Value::from("accepted")));
    r.submit_command(&at(cmd("p:20", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 7.into())])), 20)).unwrap();
    r.advance_to(30, None).unwrap();
    assert_eq!(r.state().rec("commitments", "commitment:1").and_then(|c| c.get("status")), Some(&Value::from("fulfilled")));
    assert_eq!((r.state().balance("account:pa", "example:food"), r.state().balance("account:pb", "example:food")), (9, 3));
    assert_eq!((r.state_hash(), r.journal_hash()), (w.state_hash(), w.journal_hash()), "the restored world goes on as the uninterrupted one");
    // Replay from the checkpoint with the log after it: the same again.
    let replayed = World::replay_from(cfg.clone(), c.clone(), &cp, &w.command_log_after(15), 30).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()));

    // A checkpoint that lost a journal event (a compaction that broke a reference) is refused.
    let mut body = cp.as_map().unwrap().clone();
    body.remove("checksum");
    let mut journal = body["journal"].as_list().unwrap().to_vec();
    let caused_at = journal.iter().position(|e| e.get("cause_event_ids").and_then(Value::as_list).is_some_and(|l| !l.is_empty())).unwrap();
    let cause = journal[caused_at].get("cause_event_ids").and_then(Value::as_list).unwrap()[0].as_str().unwrap().to_string();
    journal.retain(|e| e.get("event_id").and_then(Value::as_str) != Some(cause.as_str()));
    body.insert("journal".into(), Value::List(journal));
    let checksum = json::hash(&Value::Map(body.clone().into()));
    body.insert("checksum".into(), checksum.into());
    let err = World::restore(cfg, c, &Value::Map(body.into())).err().expect("a journal with a missing cause is refused");
    assert!(err.message.contains("journal"), "{}", err.message);
}

// ---------------------------------------------------------------- every accepted input reaches a reconstruction
//
// A reconstruction of a past frontier, and a replay from a checkpoint, re-execute the accepted inputs (spec 20: "Re-
// execute accepted input commands from a known checkpoint to reproduce state"; Addendum 01 E12.3: "Record ordered
// accepted inputs, selected provider outputs, external results, and any nondeterministic input to the resolver.").
// Each test below changes the world through one input other than a plain command, and asserts that the frontier of
// each tick, reconstructed, is the state the live world had at that tick (BA-CAR-001 ED-04.T1).

fn produce(id: &str, q: i64) -> Intent {
    cmd(id, "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", q.into())]))
}

fn balance_query() -> Value {
    Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())])
}

/// Advances the live world to `t` and returns the frontier it had there: (state hash, revision, balance).
fn live_at(w: &mut World, t: i64) -> (String, u64, i64) {
    w.advance_to(t, None).unwrap();
    (w.state_hash(), w.state().revision, w.state().balance("account:a", "example:food"))
}

fn reconstructed_at(w: &World, t: i64) -> (String, u64, i64) {
    let r = w.query_at_frontier(t, &balance_query(), &Observer::unrestricted("t")).unwrap();
    assert_eq!(r.tick, t);
    let balance = r.page.items.first().and_then(|v| v.get("balance").or_else(|| v.get("quantity"))).and_then(Value::as_int).unwrap_or_else(|| panic!("no balance in {:?}", r.page.items));
    (r.state_hash, r.revision, balance)
}

/// ED-04.T1 (a): a command accepted at tick 1 for tick 20 and cancelled at tick 12 was queued at the frontiers of
/// ticks 1 to 11 and not at those after; the reconstruction of each is the live state, and a replay from a
/// checkpoint taken while it was queued reaches the live end.
#[test]
fn a_command_cancelled_after_a_frontier_is_still_queued_in_that_frontier_and_gone_after_it() {
    let (c, cfg) = (food_content(), WorldConfig::new("hist-cancel", 3));
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    assert_eq!(w.submit_command(&at(produce("p:20", 5), 20)).unwrap().status, Status::Queued);
    let live5 = live_at(&mut w, 5);
    let cp5 = w.export_checkpoint();
    let live10 = live_at(&mut w, 10);
    let live12 = live_at(&mut w, 12);
    assert_eq!(w.cancel_command("p:20", "changed mind").unwrap().status, Status::Cancelled);
    let live13 = live_at(&mut w, 13);
    let live21 = live_at(&mut w, 21);
    assert_eq!(live21.2, 4, "the cancelled command never ran");
    assert_ne!(live10.0, live13.0, "the queued command is part of the state: the cancellation changed the hash");

    assert_eq!(reconstructed_at(&w, 10), live10, "the frontier of tick 10 still holds the queued command");
    assert_eq!(reconstructed_at(&w, 12), live12, "the cancellation came after the frontier of tick 12");
    assert_eq!(reconstructed_at(&w, 13), live13, "the frontier of tick 13 holds the cancellation");
    assert_eq!(reconstructed_at(&w, 5), live5);
    assert_eq!(w.command_status("p:20").unwrap().status, Status::Cancelled);

    let replayed = World::replay_from(cfg.clone(), c.clone(), &cp5, &w.command_log_after(5), 21).unwrap();
    assert_eq!((replayed.state_hash(), replayed.state().revision), (live21.0.clone(), live21.1));
    assert_eq!(replayed.command_status("p:20").unwrap().status, Status::Cancelled);
    assert_eq!(replayed.command_status("p:20").unwrap().message, "changed mind");
    // A checkpoint taken after the cancellation carries it, and replays from there to the same end.
    let restored = World::restore(cfg.clone(), c.clone(), &{
        let mut x = setup_world(cfg.clone(), c.clone());
        x.step().unwrap();
        x.submit_command(&at(produce("p:20", 5), 20)).unwrap();
        x.advance_to(12, None).unwrap();
        x.cancel_command("p:20", "changed mind").unwrap();
        x.export_checkpoint()
    })
    .unwrap();
    let mut restored = restored;
    restored.advance_to(21, None).unwrap();
    assert_eq!(restored.state_hash(), live21.0);
}

#[derive(Clone)]
struct GivesAtFive;

impl edict::DecisionHook for GivesAtFive {
    fn collect(&mut self, _view: &dyn Provider, _o: &Observer, tick: i64, _budget: usize) -> nexus::Result<Vec<edict::AutonomousIntent>> {
        Ok(match tick {
            5 => vec![edict::AutonomousIntent { intent_id: "hook:5".into(), actor_id: "person:a".into(), action_id: "example:make".into(), parameters: Value::map([]), priority: 0, due_tick: 5 }],
            // Refused at resolution: its receipt is part of the frontier too.
            7 => vec![edict::AutonomousIntent { intent_id: "hook:7".into(), actor_id: "person:a".into(), action_id: "example:eat".into(), parameters: Value::map([]), priority: 0, due_tick: 7 }],
            _ => vec![],
        })
    }
    fn boxed_clone(&self) -> Box<dyn edict::DecisionHook> {
        Box::new(self.clone())
    }
}

/// ED-04.T1 (b): a decision hook's intents at phase 6 are selected provider outputs. A reconstruction and a replay
/// install no hook and contact no decider: they apply the recorded outputs at the tick they were collected.
#[test]
fn a_decision_hooks_intents_are_recorded_and_reach_the_reconstruction_and_the_replay() {
    let mut c = food_content();
    c.add_action(&json::parse(r#"{"id":"example:make","command":"core:produce","parameters":{"account":"account:a","resource":"example:food","quantity":7}}"#).unwrap()).unwrap();
    c.add_action(&json::parse(r#"{"id":"example:eat","command":"core:consume","parameters":{"account":"account:a","resource":"example:food","quantity":100}}"#).unwrap()).unwrap();
    let cfg = WorldConfig::new("hist-hook", 3);
    let mut w = setup_world(cfg.clone(), c.clone());
    w.submit_command(&cmd("c:i", "core:create_individual", Value::map([("id", "person:a".into()), ("display_name", "A".into())]))).unwrap();
    w.step().unwrap();
    let cp1 = w.record_checkpoint();
    w.set_decision_hook(Box::new(GivesAtFive));
    let live4 = live_at(&mut w, 4);
    let live5 = live_at(&mut w, 5);
    let live6 = live_at(&mut w, 6);
    let live9 = live_at(&mut w, 9);
    assert_eq!((live4.2, live6.2, live9.2), (4, 11, 11), "the hook's intent applied live at tick 5 and the one at 7 was refused");
    assert_eq!(w.command_status("hook:7").unwrap().status, Status::Failed);

    assert_eq!(reconstructed_at(&w, 4), live4, "nothing of tick 5's decisions reaches the frontier of tick 4");
    assert_eq!(reconstructed_at(&w, 5), live5);
    assert_eq!(reconstructed_at(&w, 6), live6, "the frontier of tick 6 holds the hook's intent of tick 5");
    assert_eq!(reconstructed_at(&w, 9), live9);

    let replayed = World::replay_from(cfg.clone(), c.clone(), &cp1, &w.command_log_after(1), 6).unwrap();
    assert!(!replayed.has_decision_hook(), "a replay contacts no decider");
    assert_eq!((replayed.state_hash(), replayed.state().revision, replayed.state().balance("account:a", "example:food")), live6);
    let replayed = World::replay_from(cfg, c, &cp1, &w.command_log_after(1), 9).unwrap();
    assert_eq!(replayed.state_hash(), live9.0);
    assert_eq!(replayed.command_status("hook:7").unwrap().status, Status::Failed);
}

/// ED-04.T1: an explicit host trigger (spec 16.1) fires its rules between two ticks. The frontier of the tick
/// before it is the state that tick left; the frontier after the next tick holds what the rules did.
#[test]
fn an_explicit_host_trigger_reaches_the_frontiers_after_it() {
    let mut c = food_content();
    c.add_rule(&json::parse(r#"{"id":"example:on_bell","trigger":{"host":"bell"},"effects":[{"type":"core:produce","args":{"account":"account:a","resource":"example:food","quantity":2}}]}"#).unwrap()).unwrap();
    let cfg = WorldConfig::new("hist-trigger", 3);
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    let cp1 = w.record_checkpoint();
    let live3 = live_at(&mut w, 3);
    assert!(!w.trigger_host_rules("bell", Value::map([])).unwrap().is_empty());
    let live4 = live_at(&mut w, 4);
    let live8 = live_at(&mut w, 8);
    assert_eq!((live3.2, live4.2), (4, 6));

    assert_eq!(reconstructed_at(&w, 3), live3);
    assert_eq!(reconstructed_at(&w, 4), live4);
    assert_eq!(reconstructed_at(&w, 8), live8);
    let replayed = World::replay_from(cfg, c, &cp1, &w.command_log_after(1), 8).unwrap();
    assert_eq!(replayed.state_hash(), live8.0);
    assert_eq!(replayed.journal_hash(), w.journal_hash());
}

/// ED-04.T1: work a host schedules between ticks for a later tick and phase (spec 17) is held at the frontiers
/// before it runs, and its effect at those after.
#[test]
fn work_a_host_schedules_reaches_the_frontiers_after_it() {
    let (c, cfg) = (food_content(), WorldConfig::new("hist-work", 3));
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    let cp1 = w.record_checkpoint();
    w.advance_to(2, None).unwrap();
    w.schedule_work(6, edict::Phase::Periodic, 0, produce("w:6", 3)).unwrap();
    let live3 = live_at(&mut w, 3);
    let live6 = live_at(&mut w, 6);
    let live9 = live_at(&mut w, 9);
    assert_eq!((live3.2, live6.2), (4, 7));

    assert_eq!(reconstructed_at(&w, 3), live3, "the frontier of tick 3 holds the scheduled work");
    assert_eq!(reconstructed_at(&w, 6), live6);
    assert_eq!(reconstructed_at(&w, 9), live9);
    let replayed = World::replay_from(cfg, c, &cp1, &w.command_log_after(1), 9).unwrap();
    assert_eq!(replayed.state_hash(), live9.0);
}

/// ED-04.T1: a reservation acquired and released through the contract (NEXUS 13) records the hold beside its
/// ledger command; the frontiers in between hold it and those after do not.
#[test]
fn a_reservation_held_through_the_contract_reaches_the_frontiers_it_spans() {
    use nexus::ReservationProvider;
    let (c, cfg) = (food_content(), WorldConfig::new("hist-hold", 3));
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    let cp1 = w.record_checkpoint();
    w.advance_to(2, None).unwrap();
    let req = nexus::Reservation { reservation_id: "hold:1".into(), intent_id: "intent:1".into(), owner: "account:a".into(), resource: "example:food".into(), quantity: 3, expiry_tick: None, lease_epoch: 1 };
    assert_eq!(w.acquire_reservation(req).unwrap().status, Status::Queued);
    let live5 = live_at(&mut w, 5);
    w.release_reservation("hold:1", 1).unwrap();
    let live9 = live_at(&mut w, 9);
    assert_ne!(live5.0, live9.0);

    assert_eq!(reconstructed_at(&w, 5), live5, "the frontier of tick 5 holds the reservation record");
    assert_eq!(reconstructed_at(&w, 9), live9);
    let replayed = World::replay_from(cfg, c, &cp1, &w.command_log_after(1), 9).unwrap();
    assert_eq!(replayed.state_hash(), live9.0);
}

/// ED-04.T1: a command refused at admission leaves its rejection receipt in the state (spec 21.1: the receipt of a
/// command id is stored). The frontiers after the refusal hold it, and a replay refuses it again.
#[test]
fn a_command_refused_at_admission_reaches_the_frontiers_after_it() {
    let (c, cfg) = (food_content(), WorldConfig::new("hist-refused", 3));
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    let cp1 = w.record_checkpoint();
    let live2 = live_at(&mut w, 2);
    let r = w.submit_command(&cmd("bad:1", "example:not_a_command", Value::map([]))).unwrap();
    assert_eq!(r.status, Status::Rejected);
    assert_ne!(w.state_hash(), live2.0, "the rejection receipt is state");
    let live3 = live_at(&mut w, 3);
    let live6 = live_at(&mut w, 6);
    assert_eq!(reconstructed_at(&w, 2), live2);
    assert_eq!(reconstructed_at(&w, 3), live3);
    let replayed = World::replay_from(cfg, c, &cp1, &w.command_log_after(1), 6).unwrap();
    assert_eq!(replayed.state_hash(), live6.0);
    assert_eq!(replayed.command_status("bad:1").unwrap().status, Status::Rejected);
}

/// ED-04.T1: a checkpoint recorded at a tick after inputs were accepted at that tick holds more than that tick's
/// frontier. The frontier of the tick is still the state the tick left, and a world restored from such a checkpoint
/// answers its own tick STALE_CURSOR rather than with the later state (spec 21.3).
#[test]
fn a_checkpoint_taken_after_inputs_at_its_tick_is_not_that_ticks_frontier() {
    let (c, cfg) = (food_content(), WorldConfig::new("hist-late-cp", 3));
    let mut w = setup_world(cfg.clone(), c.clone());
    let live3 = live_at(&mut w, 3);
    w.submit_command(&produce("p:4", 2)).unwrap();
    let cp = w.record_checkpoint();
    let live5 = live_at(&mut w, 5);
    assert_eq!(reconstructed_at(&w, 3), live3, "the frontier of tick 3 is before the command accepted at tick 3");
    assert_eq!(reconstructed_at(&w, 5), live5);
    let restored = World::restore(cfg, c, &cp).unwrap();
    let e = restored.query_at_frontier(3, &balance_query(), &Observer::unrestricted("t")).unwrap_err();
    assert_eq!(e.code, nexus::ErrorCode::StaleCursor);
}

/// The leased forager of `tests/addendum_01.rs`: a pantry of 100 food, `person:a` with a goal and an account, and the
/// world action the reference module chooses for it every tick it is not leased. Tick 1 has run.
fn forager_world(id: &str) -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_action(
        &json::parse(
            r#"{"id": "example:forage", "command": "core:emit",
                "precondition": {"op": "ge", "args": [{"balance": {"account": "account:pantry", "resource": "example:food"}}, 1]},
                "goal_contribution": 10,
                "effects": [{"type": "core:consume", "args": {"account": "account:pantry", "resource": "example:food", "quantity": 1}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut w = World::create(WorldConfig::new(id, 5), c).unwrap();
    for (cid, ty, p) in [
        ("s:e", "core:create_entity", Value::map([("id", "store:pantry".into()), ("type", "example:store".into())])),
        ("s:a", "core:create_account", Value::map([("id", "account:pantry".into()), ("owner", "store:pantry".into())])),
        ("s:p", "core:produce", Value::map([("account", "account:pantry".into()), ("resource", "example:food".into()), ("quantity", 100.into())])),
        ("s:i", "core:create_individual", Value::map([("id", "person:a".into()), ("display_name", "A".into())])),
        ("s:g", "core:set_goal", Value::map([("individual", "person:a".into()), ("name", "example:eat".into())])),
        ("s:ga", "core:create_account", Value::map([("id", "acct:g".into()), ("owner", "person:a".into())])),
    ] {
        assert_eq!(w.submit_command(&cmd(cid, ty, p)).unwrap().status, Status::Queued, "{cid}");
    }
    w.step().unwrap();
    assert_eq!(pantry(&w), 99);
    w
}

fn pantry(w: &World) -> i64 {
    w.state().balance("account:pantry", "example:food")
}

fn for_forager(id: &str, issuer: &str, epoch: Option<u64>, q: i64) -> Intent {
    let mut i = cmd(id, "core:produce", Value::map([("account", "acct:g".into()), ("resource", "example:food".into()), ("quantity", q.into())]));
    i.issuer_id = issuer.into();
    i.actor_ref = Some("person:a".into());
    i.execution_epoch = epoch;
    i
}

fn pantry_query() -> Value {
    Value::map([("kind", "balance".into()), ("account", "account:pantry".into()), ("resource", "example:food".into())])
}

/// ED-04.T1 ("A historical query reconstructs the required state at a specified recorded frontier") with a decision
/// lease granted before a recorded checkpoint (E12.3: the checkpoint holds the decision authority epochs). The
/// reconstruction from the checkpoint keeps the lease: the refusal it caused after the checkpoint is a refusal again,
/// the reference module stands down for the leased forager in the reconstruction as it did live, and each later
/// frontier is the state the world had then.
#[test]
fn a_lease_granted_before_a_recorded_checkpoint_reaches_the_reconstruction_of_later_frontiers() {
    let mut w = forager_world("hist-lease");
    let lease = w.register_decision_provider("person:a", "host:view").unwrap();
    w.advance_to(2, None).unwrap();
    w.record_checkpoint();
    w.advance_to(3, None).unwrap();
    let refused = w.submit_command(&for_forager("op:host", "host", None, 5)).unwrap();
    assert_eq!((refused.status, refused.code), (Status::Rejected, Some(nexus::ErrorCode::NotAuthorised)));
    assert_eq!(w.submit_command(&for_forager("op:holder", "host:view", Some(lease.epoch), 2)).unwrap().status, Status::Queued);
    w.advance_to(4, None).unwrap();
    let live4 = w.state_hash();
    w.advance_to(6, None).unwrap();
    assert_eq!(pantry(&w), 99, "the reference module stood down live");
    assert_eq!(w.state().balance("acct:g", "example:food"), 2, "only the holder's command committed");

    let obs = Observer::unrestricted("t");
    let at4 = w.query_at_frontier(4, &pantry_query(), &obs).unwrap();
    assert_eq!(at4.state_hash, live4, "the frontier of tick 4 is the state the world had then");
    assert_eq!(at4.page.items[0].get("balance").and_then(Value::as_int), Some(99), "the module stood down in the reconstruction");
    assert_eq!(w.query_at_frontier(5, &pantry_query(), &obs).unwrap().state_hash.len(), 64);
    // The frontier of tick 6 after an input accepted at 6 is reconstructed too, and equals the live state then.
    let live6 = w.state_hash();
    w.submit_command(&at(for_forager("op:holder2", "host:view", Some(lease.epoch), 1), 8)).unwrap();
    assert_eq!(w.query_at_frontier(6, &pantry_query(), &obs).unwrap().state_hash, live6);
    w.advance_to(8, None).unwrap();
    let at7 = w.query_at_frontier(7, &pantry_query(), &obs).unwrap();
    assert_eq!(at7.page.items[0].get("balance").and_then(Value::as_int), Some(99));
    assert_eq!(w.query_at_frontier(8, &pantry_query(), &obs).unwrap().state_hash, w.state_hash());
}

/// ED-04.T2 ("Retention or compaction does not invalidate ... supported replay operations"): the default suffix
/// log of a checkpoint drops the lease entry granted before its tick, and the checkpoint carries the lease itself.
/// Replay from the checkpoint with the log after it, and a restore followed by the same inputs, both reach the live
/// state and journal hashes; the command the live world refuses is refused in both.
#[test]
fn the_suffix_log_checkpoint_keeps_a_lease_granted_before_it_for_replay_and_restore() {
    let mut w = forager_world("hist-lease-2");
    let lease = w.register_decision_provider("person:a", "host:view").unwrap();
    w.advance_to(2, None).unwrap();
    let cp = w.export_checkpoint();
    assert!(
        !w.command_log_after(2).iter().any(|i| i.action_type == "core:decision_lease"),
        "the suffix drops the lease entry of tick 1: only the checkpoint holds the lease"
    );
    let inputs = |world: &mut World| {
        world.advance_to(3, None).unwrap();
        let refused = world.submit_command(&for_forager("op:host", "host", None, 5)).unwrap();
        assert_eq!((refused.status, refused.code), (Status::Rejected, Some(nexus::ErrorCode::NotAuthorised)), "{}", refused.message);
        assert_eq!(world.submit_command(&for_forager("op:holder", "host:view", Some(lease.epoch), 2)).unwrap().status, Status::Queued);
        world.advance_to(6, None).unwrap();
        assert_eq!((pantry(world), world.state().balance("acct:g", "example:food")), (99, 2));
    };
    let mut restored = World::restore(w.config().clone(), w.content().clone(), &cp).unwrap();
    inputs(&mut w);
    inputs(&mut restored);
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()));
    let replayed = World::replay_from(w.config().clone(), w.content().clone(), &cp, &w.command_log_after(2), 6).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()));
    assert_eq!(replayed.command_status("op:host").unwrap().code, Some(nexus::ErrorCode::NotAuthorised));
}

/// ED-04.T1 and ED-04.T3: a historical query reconstructs from the recorded checkpoint before its frontier with the
/// journal after that checkpoint, and the earlier events a tick may read again. Here an office created vacant (no
/// eligible candidate) before the checkpoint is filled after it: the appointment names as its authority the
/// `office.created` event from before the checkpoint, and the reconstruction of each later frontier is the live state,
/// that authority included.
#[test]
fn an_office_vacant_before_a_recorded_checkpoint_is_filled_after_it_in_the_reconstruction_too() {
    let mut w = World::create(WorldConfig::new("hist-office", 3), Content::new()).unwrap();
    let s = |x: &str| -> Value { x.into() };
    w.submit_command(&cmd("i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("One"))]))).unwrap();
    w.submit_command(&cmd("inst", "core:create_institution", Value::map([("id", s("inst:guild")), ("name", s("Guild"))]))).unwrap();
    w.submit_command(&cmd("m1", "core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s("person:1"))]))).unwrap();
    w.submit_command(&cmd(
        "off",
        "core:create_office",
        Value::map([("id", s("office:master")), ("institution", s("inst:guild")), ("title", s("Master")), ("required_capabilities", Value::List(vec![s("lead")])), ("appointment_procedure", s("automatic"))]),
    ))
    .unwrap();
    w.advance_to(3, None).unwrap();
    assert_eq!(w.state().rec("offices", "office:master").and_then(|o| o.get("holder")).cloned(), Some(Value::Null), "no eligible member yet");
    let created = w.events().iter().find(|e| e.event_type == "office.created").unwrap().event_id.clone();
    w.record_checkpoint();
    w.advance_to(5, None).unwrap();
    w.submit_command(&cmd("i2", "core:create_individual", Value::map([("id", s("person:2")), ("display_name", s("Two")), ("capabilities", Value::List(vec![s("lead")]))]))).unwrap();
    w.submit_command(&cmd("m2", "core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s("person:2"))]))).unwrap();
    w.advance_to(6, None).unwrap();
    let live6 = w.state_hash();
    let filled = w.events().iter().find(|e| e.event_type == "office.filled").expect("filled after the checkpoint").clone();
    assert_eq!((filled.tick, filled.cause_event_ids.clone()), (6, vec![created.clone()]), "authorised by the creation from before the checkpoint");
    w.advance_to(8, None).unwrap();
    let q = Value::map([("kind", s("records")), ("collection", s("appointments"))]);
    let at6 = w.query_at_frontier(6, &q, &Observer::unrestricted("t")).unwrap();
    assert_eq!(at6.state_hash, live6);
    assert_eq!(at6.page.items.iter().filter_map(|a| a.get("authorised_by")).cloned().collect::<Vec<_>>(), vec![s(&created)]);
    assert_eq!(w.query_at_frontier(7, &q, &Observer::unrestricted("t")).unwrap().cursor, w.events().iter().filter(|e| e.tick <= 7).count() as u64);
}

/// The same with reactions deferred across a recorded checkpoint (spec 16.3, AT-19: a reaction limit defers the rest
/// to the next tick): the checkpoint's state holds the deferred event ids, and the reconstruction of the next frontier
/// reacts to those events, from before its checkpoint, as the live world did.
#[test]
fn reactions_deferred_across_a_recorded_checkpoint_are_processed_in_the_reconstruction_too() {
    let mut cfg = WorldConfig::new("hist-deferred", 7);
    cfg.max_events_per_tick = 3;
    let mut w = setup_world(cfg.clone(), food_content());
    for (i, t) in [(1, 2), (2, 2)] {
        w.submit_command(&at(cmd(&format!("big:{i}"), "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 20.into())])), t)).unwrap();
    }
    w.advance_to(2, None).unwrap();
    assert!(!w.state().deferred.is_empty(), "the reaction limit deferred a reaction past tick 2");
    let deferred = w.state().deferred.clone();
    let mut compact = w.clone();
    compact.set_history_retention(Some(0)).unwrap();
    let mut compact = World::restore(cfg, food_content(), &compact.export_checkpoint()).unwrap();
    assert!(compact.events().is_empty());
    compact.step().unwrap();
    w.record_checkpoint();
    w.advance_to(3, None).unwrap();
    let live3 = w.state_hash();
    assert_eq!(compact.state_hash(), live3);
    assert_eq!(compact.events(), w.events().iter().filter(|e| e.tick == 3).cloned().collect::<Vec<_>>().as_slice());
    let reacted: Vec<&nexus::Event> = w.events().iter().map(|e| &**e).filter(|e| e.tick == 3 && e.event_type == "example:stock_high").collect();
    assert!(!reacted.is_empty() && reacted.iter().all(|e| deferred.contains(&e.cause_event_ids[0])), "tick 3 reacted to the deferred events");
    w.advance_to(5, None).unwrap();
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);
    assert_eq!(w.query_at_frontier(3, &q, &Observer::unrestricted("t")).unwrap().state_hash, live3);
    assert_eq!(w.query_at_frontier(4, &q, &Observer::unrestricted("t")).unwrap().cursor, w.events().iter().filter(|e| e.tick <= 4).count() as u64);
}

fn event_ids(items: &[Value]) -> Vec<String> {
    items.iter().map(|v| v.get("event_id").and_then(Value::as_str).expect("an event carries its id").to_string()).collect()
}

fn changes_since(cursor: i64, limit: i64) -> Value {
    Value::map([("kind", "changes_since".into()), ("cursor", cursor.into()), ("limit", limit.into())])
}

/// ED-04.T1, a journal read at a recorded frontier: `changes_since` at the frontier of every tick, before and after a
/// recorded checkpoint, from cursor 0, from a cursor before the checkpoint's, at it, after it and at the frontier's
/// head, through `query_at_frontier` and `nexus::Provider::query_at` with that tick's frontier, returns exactly the
/// events the live world's journal held after that cursor at that tick (EDICT 20: "Support journal queries by
/// sequence range"; 21.3). A reconstruction from a recorded checkpoint holds only the events after it, and the read
/// is answered from the world's own journal up to the frontier's cursor, never by a panic: a cursor beyond the
/// frontier's head is STALE_CURSOR.
#[test]
fn changes_since_at_every_frontier_around_a_recorded_checkpoint_returns_the_events_the_world_held_then() {
    let mut w = setup_world(WorldConfig::new("hist-changes", 7), food_content());
    for t in [5, 12, 18] {
        w.submit_command(&at(produce(&format!("p:{t}"), 3), t)).unwrap();
    }
    let obs = Observer::unrestricted("test:observer");
    // The journal and frontier the live world had at each tick.
    let mut live: Vec<(Vec<String>, nexus::Frontier)> = Vec::new();
    let mut checkpoint_cursor = 0;
    for t in 1..=20 {
        w.advance_to(t, None).unwrap();
        live.push((w.events().iter().map(|e| e.event_id.clone()).collect(), w.frontier()));
        if t == 10 {
            w.record_checkpoint();
            checkpoint_cursor = w.events().len();
        }
    }
    assert!(checkpoint_cursor >= 3, "the checkpoint has events before it: {checkpoint_cursor}");
    assert!(live[19].0.len() > checkpoint_cursor + 2, "and the world committed more after it");
    for t in 1..=19i64 {
        let (held, frontier) = &live[t as usize - 1];
        let head = held.len();
        let mut cursors = vec![0, 1, checkpoint_cursor.saturating_sub(1), checkpoint_cursor, checkpoint_cursor + 1, head];
        cursors.retain(|&c| c <= head);
        for c in cursors {
            let want = held[c..].to_vec();
            let r = w.query_at_frontier(t, &changes_since(c as i64, 1000), &obs).unwrap_or_else(|e| panic!("changes_since {c} at {t}: {e:?}"));
            assert_eq!((r.tick, r.cursor), (t, head as u64), "the frontier of tick {t}");
            assert_eq!(event_ids(&r.page.items), want, "changes_since {c} at the frontier of tick {t}");
            assert_eq!(r.page.frontier, *frontier, "the page is that frontier's");
            let via = w.query_at(Some(frontier), &changes_since(c as i64, 1000), &obs).unwrap();
            assert_eq!(event_ids(&via.items), want, "Provider::query_at, changes_since {c} at tick {t}");
            // A limit bounds the range read, from the cursor.
            let two = w.query_at_frontier(t, &changes_since(c as i64, 2), &obs).unwrap();
            assert_eq!(event_ids(&two.page.items), held[c..head.min(c + 2)].to_vec(), "changes_since {c} limit 2 at tick {t}");
        }
        let beyond = w.query_at_frontier(t, &changes_since(head as i64 + 1, 1000), &obs).unwrap_err();
        assert_eq!(beyond.code, nexus::ErrorCode::StaleCursor, "a cursor beyond the frontier's head at tick {t}");
    }
    // Nothing the queries did changed the live world.
    assert_eq!((w.tick(), w.frontier()), (20, live[19].1.clone()));
    assert_eq!(w.events().iter().map(|e| e.event_id.clone()).collect::<Vec<_>>(), live[19].0);
}

fn conserved_content() -> Content {
    let mut c = Content::new();
    let mut food = edict::ResourceDef::new("example:food").unwrap();
    food.conserved = true;
    food.expiry_ticks = Some(6);
    c.add_resource_def(food).unwrap();
    let mut token = edict::ResourceDef::new("example:token").unwrap();
    token.conserved_total = Some(10);
    c.add_resource_def(token).unwrap();
    c.add_rule(
        &json::parse(
            r#"{"id":"example:stock_notice","trigger":"resource.produced",
                "condition":{"op":"ge","args":[{"event_field":"balance"},6]},
                "effects":[{"type":"core:emit","args":{"event_type":"example:stock_high","payload":{"map":{"account":{"event_field":"account"},"balance":{"event_field":"balance"}}}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c
}

fn conserved_world(cfg: WorldConfig) -> World {
    let mut w = World::create(cfg, conserved_content()).unwrap();
    for (id, ty, p) in [
        ("c:e", "core:create_entity", Value::map([("id", "store:a".into()), ("type", "store".into())])),
        ("c:a", "core:create_account", Value::map([("id", "account:a".into()), ("owner", "store:a".into())])),
        ("c:e2", "core:create_entity", Value::map([("id", "store:b".into()), ("type", "store".into())])),
        ("c:b", "core:create_account", Value::map([("id", "account:b".into()), ("owner", "store:b".into())])),
    ] {
        assert_eq!(w.submit_command(&cmd(id, ty, p)).unwrap().status, Status::Queued);
    }
    fn food(id: &str, ty: &str, extra: Vec<(&'static str, Value)>, t: i64) -> Intent {
        let mut p = vec![("resource", Value::from("example:food"))];
        p.extend(extra);
        at(cmd(id, ty, Value::map(p)), t)
    }
    for i in [
        food("f:1", "core:produce", vec![("account", "account:a".into()), ("quantity", 4.into())], 1),
        food("f:3", "core:transfer", vec![("from", "account:a".into()), ("to", "account:b".into()), ("quantity", 2.into())], 3),
        food("f:4", "core:consume", vec![("account", "account:b".into()), ("quantity", 1.into())], 4),
        food("f:9", "core:produce", vec![("account", "account:a".into()), ("quantity", 5.into())], 9),
        food("f:12", "core:produce", vec![("account", "account:b".into()), ("quantity", 3.into())], 12),
        food("f:13", "core:consume", vec![("account", "account:a".into()), ("quantity", 2.into())], 13),
        at(cmd("t:2", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:token".into()), ("quantity", 4.into())])), 2),
        at(cmd("t:14", "core:produce", Value::map([("account", "account:b".into()), ("resource", "example:token".into()), ("quantity", 3.into())])), 14),
        at(cmd("t:15", "core:transfer", Value::map([("from", "account:b".into()), ("to", "account:a".into()), ("resource", "example:token".into()), ("quantity", 1.into())])), 15),
    ] {
        w.submit_command(&i).unwrap();
    }
    w
}

/// Takes the checkpoint's balance of `resource` in `account` to `balance`, with its hashes made good again: a state
/// the world's own operations could never reach.
fn tamper_balance(cp: &Value, account: &str, resource: &str, balance: i64) -> Value {
    let mut root = cp.as_map().unwrap().clone();
    root.remove("checksum");
    let mut st = root["state"].as_map().unwrap().clone();
    let mut accounts = st["accounts"].as_map().unwrap().clone();
    let mut acct = accounts[account].as_map().unwrap().clone();
    let mut balances = acct["balances"].as_map().unwrap().clone();
    balances.insert(resource.into(), Value::Int(balance));
    acct.insert("balances".into(), Value::Map(balances.into()));
    accounts.insert(account.into(), Value::Map(acct.into()));
    st.insert("accounts".into(), Value::Map(accounts.into()));
    let st = Value::Map(st.into());
    root.insert("state_hash".into(), json::hash(&st).into());
    root.insert("state".into(), st);
    let checksum = json::hash(&Value::Map(root.clone().into()));
    root.insert("checksum".into(), Value::Str(checksum.into()));
    Value::Map(root.into())
}

/// ED-04.T1 with spec 29.1's production interval (`invariant_check_interval`): a world that checks its invariants
/// every tick, with a conserved resource that is produced, transferred, consumed and expires, and one with a declared
/// conserved total, answers a historical query at the frontier of every tick, before and after a recorded checkpoint,
/// with the state the live world had there. The reconstruction from the checkpoint runs the same checks on the ticks
/// it replays, over the whole ledger (the events before the checkpoint as the world recorded them, and those after
/// it), and a tampered state is still refused live (29.1: "Run them at configurable intervals in production").
#[test]
fn with_the_invariant_interval_every_frontier_around_a_recorded_checkpoint_is_the_live_state() {
    for interval in [1, 3] {
        let mut cfg = WorldConfig::new("hist-interval", 7);
        cfg.invariant_check_interval = Some(interval);
        let mut w = conserved_world(cfg.clone());
        let mut live: Vec<(String, u64)> = Vec::new();
        let mut cp10 = Value::Null;
        for t in 1..=20 {
            w.advance_to(t, None).unwrap();
            live.push((w.state_hash(), w.state().revision));
            if t == 10 {
                cp10 = w.record_checkpoint();
            }
        }
        let expired_before = w.events().iter().filter(|e| e.tick <= 10 && e.event_type == "resource.expired").count();
        let expired_after = w.events().iter().filter(|e| e.tick > 10 && e.event_type == "resource.expired").count();
        assert!(expired_before > 0 && expired_after > 0, "food expired on both sides of the checkpoint");
        w.check_invariants().unwrap();
        let obs = Observer::unrestricted("test:observer");
        let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);
        for t in 1..=19i64 {
            let r = w.query_at_frontier(t, &q, &obs).unwrap_or_else(|e| panic!("interval {interval}, frontier {t}: {e:?}"));
            assert_eq!((r.state_hash, r.revision), live[t as usize - 1], "interval {interval}, frontier {t}");
        }
        // Spec 23.2 step 4 and 29.1: a checkpoint whose ledger does not add up is refused at restore.
        let bad = tamper_balance(&cp10, "account:a", "example:token", 5);
        let e = World::restore(cfg, conserved_content(), &bad).err().expect("the corrupt checkpoint is refused");
        assert!(e.message.contains("conservation") && e.message.contains("example:token"), "{}", e.message);
    }
}

#[test]
fn compact_saves_keep_exact_retries_conflicts_and_pending_work() {
    let cfg = WorldConfig::new("receipts", 7);
    let content = food_content();
    let mut w = setup_world(cfg.clone(), content.clone());
    w.step().unwrap();
    let produce = |id, n: i64| cmd(id, "core:produce", Value::map([
        ("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", n.into()),
    ]));
    let queued = w.submit_command(&produce("later", 3)).unwrap();
    let done = w.command_status("c:p0").unwrap();
    let full = w.export_checkpoint();
    w.set_history_retention(Some(0)).unwrap();
    let compact = w.export_checkpoint();
    let receipts = |v: &Value| v.get("state").unwrap().get("receipts").unwrap().clone();
    assert_eq!(compact.get("format_version"), Some(&Value::Int(5)));
    assert_eq!(full.get("state_hash"), compact.get("state_hash"));
    assert!(json::encode(&receipts(&compact)).len() < json::encode(&receipts(&full)).len());
    assert_eq!(receipts(&compact).get("later"), receipts(&full).get("later"));
    let mut restored = World::restore(cfg.clone(), content.clone(), &compact).unwrap();
    assert_eq!(restored.submit_command(&produce("c:p0", 4)).unwrap(), done);
    assert_eq!(restored.submit_command(&produce("later", 3)).unwrap(), queued);
    assert_eq!(restored.submit_command(&produce("c:p0", 8)).unwrap_err().code, nexus::ErrorCode::DuplicateConflict);
    w.step().unwrap();
    restored.step().unwrap();
    assert_eq!(w.state_hash(), restored.state_hash());
    let mut corrupt = compact;
    // A valid envelope checksum cannot substitute for the logical state hash.
    let Value::Map(root) = &mut corrupt else { unreachable!() };
    let Some(Value::Map(state)) = root.get_mut("state") else { unreachable!() };
    let Some(Value::Map(index)) = state.get_mut("receipts") else { unreachable!() };
    let Some(Value::List(row)) = index.get_mut("c:p0") else { unreachable!() };
    row[0] = "wrong".into();
    root.remove("checksum");
    let checksum = json::hash(&Value::Map(root.clone()));
    root.insert("checksum".into(), checksum.into());
    assert!(World::restore(cfg, content, &corrupt).err().unwrap().message.contains("state hash"));
}

#[test]
fn held_frontier_survives_compaction_without_replaying_unavailable_history() {
    let cfg = WorldConfig::new("pin", 7);
    let c = food_content();
    let mut w = setup_world(cfg.clone(), c.clone());
    w.step().unwrap();
    let f = w.frontier();
    let obs = Observer::unrestricted("test:pin");
    let q = balance_query();
    let before = w.query(&q, &obs).unwrap();
    w.pin_frontier(Some(&f)).unwrap();
    w.submit_command(&cmd("p:later", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())]))).unwrap();
    w.step().unwrap();
    w.pin_frontier(Some(&f)).unwrap();
    w.set_history_retention(Some(0)).unwrap();
    assert_ne!(before.items, w.query(&q, &obs).unwrap().items);
    let mut restored = World::restore(cfg.clone(), c.clone(), &w.export_checkpoint()).unwrap();
    assert_eq!(restored.query_at(Some(&f), &q, &obs).unwrap(), before);
    restored.pin_frontier(None).unwrap();
    assert!(restored.query_at(Some(&f), &q, &obs).is_err());
    let mut trimmed = World::restore(cfg, c, &restored.export_checkpoint()).unwrap();
    assert!(trimmed.events().is_empty());
    assert_eq!(trimmed.history_retention(), Some(0));
    assert_eq!(trimmed.state_hash(), w.state_hash());
    let read = |after, through| trimmed.read_events(nexus::journal::WORLD, after, through, &nexus::EventFilter::any(), &obs, 1);
    let head = trimmed.frontier().cursor;
    let gap = read(0, None).unwrap_err();
    assert_eq!(gap.code, nexus::ErrorCode::HistoryGap);
    for field in ["retained_from", "head"] {
        assert_eq!(gap.details.get(field).and_then(Value::as_int), Some(head as i64));
    }
    assert_eq!(read(0, Some(0)).unwrap().next_cursor, 0);
    assert_eq!(read(head, None).unwrap().next_cursor, head);
    assert_eq!(read(head + 1, None).unwrap_err().code, nexus::ErrorCode::StaleCursor);
    w.step().unwrap();
    trimmed.step().unwrap();
    assert_eq!(trimmed.state_hash(), w.state_hash());
}

// Acknowledgement is an explicit producer promise. A lower queued number,
// a normal user operation and an id with different spelling all remain live.
#[test]
fn acknowledged_stream_is_fenced_across_restore_and_replay() {
    use nexus::ErrorCode;
    let cfg = WorldConfig::new("ack", 7);
    let mut content = food_content();
    // Enable the procedure boundary as a second intake path for a retired id.
    content.add_action(&json::parse(r#"{"id":"example:fresh","command":"core:emit",
        "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"freshed","value":{"event_field":"actor_id"}}}]}"#).unwrap()).unwrap();
    content.add_procedure(&json::parse(r#"{"id":"example:turn","selection":"sequential","order":"fifo",
        "steps":[{"id":"act","operations":[{"action":"example:fresh"}]}]}"#).unwrap()).unwrap();
    let mut w = setup_world(cfg.clone(), content.clone());
    w.step().unwrap();
    let produce = |id: &str, n: i64| cmd(id, "core:produce", Value::map([
        ("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", n.into()),
    ]));
    let checkpoint = w.export_checkpoint();
    let queued = at(produce("job.1", 1), 5);
    let pending = w.submit_command(&queued).unwrap();
    for id in ["job.2", "job.4", "game.1"] { w.submit_command(&produce(id, 1)).unwrap(); }
    w.step().unwrap();
    let live = w.command_status("job.4").unwrap();
    let user = w.command_status("game.1").unwrap();
    let hash = w.state_hash();
    assert_eq!(w.acknowledge_receipts(&["job.2".into(), "job.1".into()], 0).unwrap_err().code, ErrorCode::PreconditionFailed);
    assert_eq!(w.state_hash(), hash);
    w.acknowledge_receipts_with_pending(&["job.2".into(), "job.4".into()], 1, &["job.0".into()]).unwrap();
    let cp = w.export_checkpoint();
    assert_eq!(cp.get("format_version"), Some(&Value::Int(6)));
    let mut restored = World::restore(cfg.clone(), content.clone(), &cp).unwrap();
    let log = w.command_log_after(1);
    let replay = World::replay_from(cfg, content, &checkpoint, &log, 2).unwrap();
    assert_eq!(w.state_hash(), replay.state_hash());
    assert_eq!(w.state_hash(), restored.state_hash());
    for world in [&mut w, &mut restored] {
        assert_eq!(world.submit_command(&queued).unwrap(), pending);
        assert_eq!(world.submit_command(&produce("game.1", 1)).unwrap(), user);
        assert_eq!(world.submit_command(&produce("job.4", 1)).unwrap(), live);
        assert_eq!(world.submit_command(&produce("job.4", 2)).unwrap_err().code, ErrorCode::DuplicateConflict);
        let rev = world.revision();
        for quantity in [1, 2] {
            let old = produce("job.2", quantity);
            assert_eq!(world.submit_command(&old).unwrap_err().code, ErrorCode::StaleCursor);
            assert_eq!(world.schedule_work(3, edict::Phase::Scheduled, 0, old.clone()).unwrap_err().code, ErrorCode::StaleCursor);
            assert_eq!(world.resolve_boundary(&[old], None).unwrap().receipts[0].code, Some(ErrorCode::StaleCursor));
        }
        assert_eq!(world.revision(), rev);
        assert_eq!(world.command_status("job.2").unwrap_err().code, ErrorCode::StaleCursor);
        assert_eq!(world.submit_command(&produce("job.02", 1)).unwrap().status, Status::Queued);
        // An explicitly held operation below the watermark can still arrive.
        world.acknowledge_receipts_with_pending(&[], 0, &["job.0".into(), "job.2".into()]).unwrap();
        assert_eq!(world.submit_command(&produce("job.0", 1)).unwrap().status, Status::Queued);
        assert_eq!(world.submit_command(&produce("job.2", 1)).unwrap_err().code, ErrorCode::StaleCursor);
        assert_eq!(world.command_status("job.4").unwrap_err().code, ErrorCode::StaleCursor);
        world.advance_to(5, None).unwrap();
        assert_eq!(world.command_status("job.1").unwrap().status, Status::Completed);
    }
    assert_eq!(w.state_hash(), restored.state_hash());
}

#[test]
fn retiring_sealed_receipts_reclaims_the_live_index() {
    let mut w = setup_world(WorldConfig::new("bounded", 7), food_content());
    for batch in 0..6 {
        let ids: Vec<_> = (0..300).map(|i| format!("job.{}", batch * 300 + i)).collect();
        for id in &ids {
            w.submit_command(&cmd(id, "core:emit", Value::map([("event_type", "example:test".into()), ("payload", json::parse("{}").unwrap())]))).unwrap();
        }
        w.step().unwrap();
        w.acknowledge_receipts(&ids, 8).unwrap();
        assert_eq!(w.state().receipts.len(), 11);
        assert!(w.state().receipts.segments().map(|s| s.len()).sum::<usize>() < 600);
    }
}
