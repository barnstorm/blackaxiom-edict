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
    assert_eq!(replayed.state().accounts["account:a"].balance("example:food"), 13);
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
    assert_eq!(w.state().accounts["account:a"].balance("example:food"), 7);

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
    assert_eq!(w.state().accounts["account:a"].balance("example:food"), 7);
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
    assert_eq!(w.state().accounts["account:a"].balance("example:food"), 7);

    // Replay from the v1 checkpoint with a new command after its tick (tick 2).
    let extra = at(cmd("c4", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 3.into())])), 4);
    let replayed = World::replay_from(WorldConfig::new("legacy", 5), c, &cp, &[extra], 5).unwrap();
    assert_eq!(replayed.state().accounts["account:a"].balance("example:food"), 10);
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
    assert_eq!(r.state().accounts["account:a"].balance("example:food"), 8, "4 + 2 + 5 - 3");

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
    assert_eq!((r.tick(), r.state().accounts["account:a"].balance("example:food")), (30, 8));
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
    assert_eq!((r.state().accounts["account:pa"].balance("example:food"), r.state().accounts["account:pb"].balance("example:food")), (9, 3));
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
    let checksum = json::hash(&Value::Map(body.clone()));
    body.insert("checksum".into(), checksum.into());
    let err = World::restore(cfg, c, &Value::Map(body)).err().expect("a journal with a missing cause is refused");
    assert!(err.message.contains("journal"), "{}", err.message);
}
