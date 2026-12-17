use edict::{Content, World, WorldConfig};
use nexus::provider::Provider;
use nexus::{json, ErrorCode, Intent, LocalBus, Observer, Status, Value};

fn cmd(id: &str, ty: &str, params: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: params,
    }
}

fn at(mut i: Intent, tick: i64) -> Intent {
    i.effective_tick = Some(tick);
    i
}

fn content() -> Content {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_resource("example:wood").unwrap();
    // Every new agent gets an account, and every new account gets starter food.
    c.add_rule(&json::parse(
        r#"{"id":"example:open_account","trigger":"entity.created","priority":10,
            "condition":{"op":"eq","args":[{"event_field":"type"},"agent"]},
            "effects":[{"type":"core:create_account","args":{"owner":{"event_field":"id"}}}]}"#,
    ).unwrap()).unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:starter_food","trigger":"account.created",
            "effects":[{"type":"core:produce","args":{"account":{"event_field":"id"},"resource":"example:food","quantity":5}}]}"#,
    ).unwrap()).unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:forage","trigger":"example:forage",
            "effects":[{"type":"core:produce","args":{"account":{"event_field":"account"},"resource":"example:wood",
                       "quantity":{"op":"add","args":[{"rand":{"stream":"forage","bound":5}},1]}}}]}"#,
    ).unwrap()).unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:stock_notice","trigger":"resource.produced","max_applications_per_tick":1,
            "condition":{"op":"ge","args":[{"event_field":"balance"},10]},
            "effects":[{"type":"core:emit","args":{"event_type":"example:stock_high","payload":{"map":{"account":{"event_field":"account"}}}}}]}"#,
    ).unwrap()).unwrap();
    c
}

fn agent(n: usize) -> Intent {
    cmd(&format!("host:create:{n}"), "core:create_entity", Value::map([("id", format!("agent:{n}").into()), ("type", "agent".into())]))
}

fn account_of(w: &World, agent: &str) -> String {
    let page = w.query(&Value::map([("kind", "accounts".into()), ("owner", agent.into())]), &Observer::unrestricted("t")).unwrap();
    page.items[0].get("id").unwrap().as_str().unwrap().to_string()
}

fn run_settlement(seed: u64, ticks: i64) -> World {
    let mut w = World::create(WorldConfig::new("t1", seed), content()).unwrap();
    for n in 1..=20 {
        w.submit_command(&agent(n)).unwrap();
    }
    w.step().unwrap();
    for t in 2..=ticks {
        let acct = account_of(&w, &format!("agent:{}", (t % 20) + 1));
        w.submit_command(&cmd(&format!("host:forage:{t}"), "core:emit", Value::map([
            ("event_type", "example:forage".into()),
            ("payload", Value::map([("account", acct.as_str().into())])),
        ]))).unwrap();
        w.step().unwrap();
    }
    w
}

#[test]
fn rules_build_the_world_and_ledger_conserves() {
    let mut w = run_settlement(7, 1);
    let obs = Observer::unrestricted("t");
    let agents = w.query(&Value::map([("kind", "entities".into()), ("type", "agent".into())]), &obs).unwrap();
    assert_eq!(agents.items.len(), 20);
    let a1 = account_of(&w, "agent:1");
    let a2 = account_of(&w, "agent:2");
    let bal = |w: &World, a: &str| w.query(&Value::map([("kind", "balance".into()), ("account", a.into()), ("resource", "example:food".into())]), &obs).unwrap().items[0].get("balance").unwrap().as_int().unwrap();
    assert_eq!(bal(&w, &a1), 5);

    let p = |a: &str, b: &str, q: i64| Value::map([("from", a.into()), ("to", b.into()), ("resource", "example:food".into()), ("quantity", q.into())]);
    w.submit_command(&cmd("host:t1", "core:transfer", p(&a1, &a2, 3))).unwrap();
    w.submit_command(&cmd("host:t2", "core:transfer", p(&a1, &a2, 3))).unwrap();
    w.step().unwrap();
    assert_eq!((bal(&w, &a1), bal(&w, &a2)), (2, 8));
    let failed = w.command_status("host:t2").unwrap();
    assert_eq!((failed.status, failed.code), (Status::Failed, Some(ErrorCode::InsufficientResource)));
    assert_eq!(bal(&w, &a1) + bal(&w, &a2), 10);

    // Reserved quantity is not available.
    w.submit_command(&cmd("host:r1", "core:reserve", Value::map([("account", a1.as_str().into()), ("resource", "example:food".into()), ("quantity", 2.into())]))).unwrap();
    w.submit_command(&cmd("host:t3", "core:consume", Value::map([("account", a1.as_str().into()), ("resource", "example:food".into()), ("quantity", 1.into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("host:t3").unwrap().code, Some(ErrorCode::InsufficientResource));
}

#[test]
fn an_intent_names_the_revision_its_world_is_expected_at_and_a_mismatch_changes_nothing() {
    // NEXUS 9: expected_revisions is one revision per authority, by provider instance id. The world compares its
    // own; another authority's is not its to check. A mismatch is a rejection that changes nothing.
    let mut w = run_settlement(7, 1);
    let id = w.instance_id();
    // A refusal is receipted (the receipt is state); the world itself does not move: same revision, no event.
    let (before_rev, before_events) = (w.revision(), w.events().len());
    let mut intent = cmd("host:rev", "core:emit", Value::map([("event_type", "example:ping".into())]));
    intent.expected_revisions.insert(id.clone(), "r999999".into());
    let r = w.submit_command(&intent).unwrap();
    assert_eq!((r.status.clone(), r.code), (Status::Rejected, Some(ErrorCode::RevisionConflict)));
    assert_eq!((w.revision(), w.events().len()), (before_rev, before_events), "nothing changed");
    // The world's revision: accepted, and a retry with new preconditions is the same operation (same receipt id).
    intent.expected_revisions.insert(id.clone(), w.revision());
    let r2 = w.submit_command(&intent).unwrap();
    assert_eq!(r2.status, Status::Rejected, "the first refusal is the receipt the operation id keeps (NEXUS 9: the original receipt)");
    let mut fresh = cmd("host:rev2", "core:emit", Value::map([("event_type", "example:ping".into())]));
    fresh.expected_revisions.insert(id.clone(), w.revision());
    assert_eq!(w.submit_command(&fresh).unwrap().status, Status::Queued);
    let mut other = cmd("host:rev3", "core:emit", Value::map([("event_type", "example:ping".into())]));
    other.expected_revisions.insert("alife:1".into(), "r0".into());
    assert_eq!(w.submit_command(&other).unwrap().status, Status::Queued, "another authority's revision is not this world's to check");
}

#[test]
fn events_have_causal_links_and_visibility() {
    let mut w = run_settlement(7, 1);
    let created = w.events().iter().find(|e| e.event_type == "account.created").unwrap();
    assert_eq!(created.cause_event_ids.len(), 1);
    let cause = &w.events()[created.cause_event_ids[0].strip_prefix("event:").unwrap().parse::<usize>().unwrap() - 1];
    assert_eq!(cause.event_type, "entity.created");
    assert!(w.events().iter().all(|e| e.cause_event_ids.iter().all(|c| c < &e.event_id || c.len() < e.event_id.len())));

    w.submit_command(&cmd("host:secret", "core:emit", Value::map([("event_type", "example:secret".into()), ("visibility", "policy:council".into())]))).unwrap();
    w.step().unwrap();
    let head = w.frontier().cursor;
    let scoped = w.read_events(nexus::journal::WORLD, head - 1, None, &nexus::EventFilter::any(), &Observer::scoped("npc", &[]), 10).unwrap();
    assert!(scoped.events.is_empty());
    assert_eq!(scoped.next_cursor, head);
    assert_eq!(w.read_events(nexus::journal::WORLD, head - 1, None, &nexus::EventFilter::any(), &Observer::scoped("c", &["policy:council"]), 10).unwrap().events.len(), 1);
    assert_eq!(w.read_events(nexus::journal::WORLD, head + 1, None, &nexus::EventFilter::any(), &Observer::unrestricted("x"), 10).unwrap_err().code, ErrorCode::StaleCursor);
}

#[test]
fn idempotency_revision_and_authority() {
    let mut cfg = WorldConfig::new("t2", 1);
    cfg.authorised_issuers.insert("host:test".into());
    let mut w = World::create(cfg, content()).unwrap();
    let c = agent(1);
    let r1 = w.submit_command(&c).unwrap();
    assert_eq!(r1.status, Status::Queued);
    assert_eq!(w.submit_command(&c).unwrap(), r1);
    let mut other = c.clone();
    other.parameters = Value::map([("type", "x".into())]);
    assert_eq!(w.submit_command(&other).unwrap_err().code, ErrorCode::DuplicateConflict);

    let mut stranger = agent(2);
    stranger.issuer_id = "host:evil".into();
    assert_eq!(w.submit_command(&stranger).unwrap().code, Some(ErrorCode::NotAuthorised));
    let mut stale = agent(3);
    stale.expected_revisions.insert(w.instance_id(), "r99".into());
    assert_eq!(w.submit_command(&stale).unwrap().code, Some(ErrorCode::RevisionConflict));
    assert_eq!(w.submit_command(&cmd("host:bad", "core:nope", Value::map([]))).unwrap().code, Some(ErrorCode::InvalidSchema));
    w.step().unwrap();
    assert_eq!(w.command_status(&c.operation_id).unwrap().status, Status::Completed);
    assert_eq!(w.submit_command(&at(agent(4), 1)).unwrap().code, Some(ErrorCode::PreconditionFailed));
    assert_eq!(w.advance_to(0, None).unwrap_err().code, ErrorCode::PreconditionFailed);
}

#[test]
fn reaction_limits_defer_instead_of_dropping() {
    let mut c = Content::new();
    c.add_rule(&json::parse(r#"{"id":"example:echo","trigger":"example:ping","effects":[{"type":"core:emit","args":{"event_type":"example:ping"}}]}"#).unwrap()).unwrap();
    let mut cfg = WorldConfig::new("t3", 1);
    cfg.max_reaction_depth = 3;
    let mut w = World::create(cfg, c).unwrap();
    w.submit_command(&cmd("host:ping", "core:emit", Value::map([("event_type", "example:ping".into())]))).unwrap();
    let r = w.step().unwrap();
    assert_eq!(r.reactions_deferred, 1);
    assert!(w.events().iter().any(|e| e.event_type == "diagnostic.reactions_deferred"));
    let before = w.events().len();
    w.step().unwrap();
    assert!(w.events().len() > before, "deferred work resumes next tick");
}

#[test]
fn archiving_preserves_history_and_ends_associations() {
    let mut w = run_settlement(7, 1);
    let (a1, a2) = (account_of(&w, "agent:1"), account_of(&w, "agent:2"));
    w.submit_command(&cmd("host:rel", "core:relate", Value::map([("kind", "ally".into()), ("from", "agent:1".into()), ("to", "agent:2".into())]))).unwrap();
    w.step().unwrap();
    w.submit_command(&cmd("host:arch1", "core:archive_entity", Value::map([("entity", "agent:1".into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("host:arch1").unwrap().code, Some(ErrorCode::PreconditionFailed));
    w.submit_command(&cmd("host:arch2", "core:archive_entity", Value::map([("entity", "agent:1".into()), ("transfer_to", a2.as_str().into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("host:arch2").unwrap().status, Status::Completed);
    let obs = Observer::unrestricted("t");
    assert!(w.query(&Value::map([("kind", "relationships".into())]), &obs).unwrap().items.is_empty());
    let bal = w.query(&Value::map([("kind", "balance".into()), ("account", a2.as_str().into()), ("resource", "example:food".into())]), &obs).unwrap();
    assert_eq!(bal.items[0].get("balance").unwrap().as_int(), Some(10));
    let e = w.query(&Value::map([("kind", "entity".into()), ("id", "agent:1".into())]), &obs).unwrap();
    assert_eq!(e.items[0].get("active"), Some(&Value::Bool(false)));
    w.submit_command(&cmd("host:late", "core:produce", Value::map([("account", a1.as_str().into()), ("resource", "example:food".into()), ("quantity", 1.into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("host:late").unwrap().code, Some(ErrorCode::InvalidTransition));
}

#[test]
fn deterministic_replay_and_persistence() {
    let a = run_settlement(42, 30);
    let b = run_settlement(42, 30);
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(a.journal_hash(), b.journal_hash());
    assert_ne!(a.state_hash(), run_settlement(43, 30).state_hash());

    // Replay from the accepted command log reproduces state and journal.
    let r = World::replay(WorldConfig::new("t1", 42), content(), a.command_log(), a.tick()).unwrap();
    assert_eq!(r.state_hash(), a.state_hash());
    assert_eq!(r.journal_hash(), a.journal_hash());

    // Checkpoint mid-run, restore, continue: identical to the uninterrupted run.
    let mid = run_settlement(42, 15);
    let ck = json::parse(&json::encode(&mid.export_checkpoint())).unwrap();
    let mut restored = World::restore(WorldConfig::new("t1", 42), content(), &ck).unwrap();
    assert_eq!(restored.state_hash(), mid.state_hash());
    for t in 16..=30i64 {
        let acct = account_of(&restored, &format!("agent:{}", (t % 20) + 1));
        restored.submit_command(&cmd(&format!("host:forage:{t}"), "core:emit", Value::map([
            ("event_type", "example:forage".into()),
            ("payload", Value::map([("account", acct.as_str().into())])),
        ]))).unwrap();
        restored.step().unwrap();
    }
    assert_eq!(restored.state_hash(), a.state_hash());
    assert_eq!(restored.journal_hash(), a.journal_hash());

    // Tampering and incompatible content are rejected.
    let mut bad = mid.export_checkpoint();
    if let Value::Map(m) = &mut bad {
        m.insert("tick".into(), 999.into());
    }
    assert!(World::restore(WorldConfig::new("t1", 42), content(), &bad).is_err());
    assert_eq!(World::restore(WorldConfig::new("t1", 42), Content::new(), &ck).err().unwrap().code, ErrorCode::IncompatibleVersion);
}

#[test]
fn pending_commands_survive_checkpoint_and_cancel_works() {
    let mut w = World::create(WorldConfig::new("t4", 1), content()).unwrap();
    w.submit_command(&at(agent(1), 5)).unwrap();
    w.submit_command(&at(agent(2), 5)).unwrap();
    w.cancel_command("host:create:2", "changed mind").unwrap();
    assert_eq!(w.command_status("host:create:2").unwrap().status, Status::Cancelled);
    let mut r = World::restore(WorldConfig::new("t4", 1), content(), &w.export_checkpoint()).unwrap();
    assert_eq!(r.advance_to(2, Some(1)).unwrap().complete, false);
    r.advance_to(5, None).unwrap();
    assert_eq!(r.command_status("host:create:1").unwrap().status, Status::Completed);
    assert_eq!(r.events().iter().filter(|e| e.event_type == "entity.created").count(), 1);
}

#[test]
fn works_as_a_nexus_provider() {
    let mut w = World::create(WorldConfig::new("t5", 1), content()).unwrap();
    nexus::conformance::check_submission_contract(&mut w, nexus::journal::WORLD, &agent(1)).unwrap();
    assert!(!w.validate(&cmd("host:v", "core:consume", Value::map([("account", "account:9".into()), ("resource", "example:food".into()), ("quantity", 1.into())]))).unwrap().ok);

    let mut bus = LocalBus::new();
    bus.attach(Box::new(World::create(WorldConfig::new("a", 1), content()).unwrap())).unwrap();
    // Two unpartitioned worlds claim the same shared state families, so attaching a second is refused (I-05).
    assert_eq!(bus.attach(Box::new(World::create(WorldConfig::new("b", 1), content()).unwrap())).unwrap_err().code, ErrorCode::DuplicateConflict);
    assert_eq!(bus.submit("edict:a", &agent(1)).unwrap().status, Status::Queued);
    assert_eq!(bus.registry.owner_of(nexus::ownership::family::RESOURCES), Some("edict:a"));
}

/// EDICT 16.3: a rule whose effect fails records `rule.failed` and the tick commits. A scheduled or host trigger is
/// not a committed event, so the failure cannot name it as a cause (spec 20: no forward or invalid cause
/// references); it names it in the payload instead. Before this, any failing scheduled or host-triggered rule
/// failed the whole tick with an internal error.
#[test]
fn a_failing_scheduled_or_host_rule_records_its_failure_and_the_tick_commits() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_rule(&json::parse(r#"{"id":"example:weekly","trigger":"scheduled","interval":2,"effects":[{"type":"core:produce","args":{"account":"account:none","resource":"example:food","quantity":1}}]}"#).unwrap()).unwrap();
    c.add_rule(&json::parse(r#"{"id":"example:on_ping","trigger":"example:ping","effects":[{"type":"core:produce","args":{"account":"account:none","resource":"example:food","quantity":1}}]}"#).unwrap()).unwrap();
    c.add_rule(&json::parse(r#"{"id":"example:on_host","trigger":{"host":"go"},"effects":[{"type":"core:consume","args":{"account":"account:none","resource":"example:food","quantity":1}}]}"#).unwrap()).unwrap();
    let mut w = World::create(WorldConfig::new("rf", 1), c).unwrap();
    w.step().unwrap();
    w.step().unwrap();
    w.submit_command(&cmd("host:ping", "core:emit", Value::map([("event_type", "example:ping".into())]))).unwrap();
    w.step().unwrap();
    let failed: Vec<(i64, String, Vec<String>)> = w.events().iter().filter(|e| e.event_type == "rule.failed").map(|e| (e.tick, e.payload.get("rule").and_then(Value::as_str).unwrap().to_string(), e.cause_event_ids.clone())).collect();
    assert_eq!(failed, vec![(2, "example:weekly".to_string(), vec![]), (3, "example:on_ping".to_string(), w.events().iter().filter(|e| e.event_type == "example:ping").map(|e| e.event_id.clone()).collect())]);
    let scheduled = w.events().iter().find(|e| e.event_type == "rule.failed" && e.tick == 2).unwrap();
    assert_eq!(scheduled.payload.get("event").and_then(Value::as_str), Some("scheduled:2"));
    assert_eq!(scheduled.payload.get("code").and_then(Value::as_str), Some("UNKNOWN_REFERENCE"));
    // A host trigger returns the effects its rules committed, and a failed rule commits none: the failure is in the journal.
    assert!(w.trigger_host_rules("go", Value::Null).unwrap().is_empty());
    let host = w.events().iter().rev().find(|e| e.event_type == "rule.failed").unwrap();
    assert_eq!(host.payload.get("rule").and_then(Value::as_str), Some("example:on_host"));
    assert!(host.cause_event_ids.is_empty());
    assert_eq!(host.payload.get("event").and_then(Value::as_str), Some("host_trigger:go:3"));
    w.check_invariants().unwrap();
}

#[test]
fn content_validation_rejects_bad_rules() {
    let mut c = Content::new();
    for bad in [
        r#"{"id":"example:a","trigger":"x","effects":[{"type":"core:unknown"}]}"#,
        r#"{"id":"example:a","trigger":"x","effects":[],"condition":{"op":"nope","args":[]}}"#,
        r#"{"id":"example:a","trigger":"x","effects":[],"condition":"x","phase":"early"}"#,
        r#"{"id":"noqualifier","trigger":"x","effects":[]}"#,
    ] {
        assert!(c.add_rule(&json::parse(bad).unwrap()).is_err(), "{bad}");
    }
    c.add_rule(&json::parse(r#"{"id":"example:ok","trigger":"x","effects":[]}"#).unwrap()).unwrap();
    assert_eq!(c.add_rule(&json::parse(r#"{"id":"example:ok","trigger":"x","effects":[]}"#).unwrap()).unwrap_err().code, ErrorCode::DuplicateConflict);
}

#[test]
fn a_tick_copies_the_records_its_transactions_write_and_no_others() {
    // EDICT 15.2 ("On failure before commitment, roll back the transaction"), 17 and 26: every tick and every
    // transaction keeps the state it would go back to, so a copy of the world per transaction makes a tick cost the
    // world's size times the transactions in it. Here a thousand entities and their accounts, and a tick of two
    // commands, one of them refused after it began: what the tick did not write is still the same memory as before it.
    let mut w = World::create(WorldConfig::new("cow", 1), content()).unwrap();
    for n in 0..1_000 {
        w.submit_command(&agent(n)).unwrap();
    }
    w.step().unwrap();
    w.step().unwrap();
    let before = w.state().clone();
    assert_eq!((before.entities.len(), before.accounts.len()), (1_000, 1_000));
    let (from, to) = (account_of(&w, "agent:7"), account_of(&w, "agent:8"));
    let leg = |quantity: i64| Value::map([("from", from.as_str().into()), ("to", to.as_str().into()), ("resource", "example:food".into()), ("quantity", quantity.into())]);
    w.submit_command(&cmd("host:pay", "core:transfer", leg(2))).unwrap();
    w.submit_command(&cmd("host:overpay", "core:transfer", leg(2_000))).unwrap();
    w.step().unwrap();
    assert_eq!((w.status("host:pay").unwrap().status, w.status("host:overpay").unwrap().status), (Status::Completed, Status::Failed));
    let now = w.state();
    assert!(now.entities.shares_with(&before.entities) && now.relationships.shares_with(&before.relationships), "neither was written");
    let copied: Vec<&str> = now.accounts.values().filter(|a| !std::ptr::eq(*a, &before.accounts[a.id.as_str()])).map(|a| a.id.as_str()).collect();
    let mut written = vec![from.as_str(), to.as_str()];
    written.sort();
    assert_eq!(copied, written, "only the two accounts the transfer wrote were copied");
}

#[test]
fn a_tick_backup_shares_what_the_tick_does_not_write_and_a_write_copies_only_what_it_writes() {
    // EDICT 17 ("atomic tick transaction or an equivalent recoverable transaction protocol"): the backup every tick
    // takes is a State clone; with the domain records held copy-on-write, the clone shares each collection, and a
    // write copies the record written and the path to it. A world whose beliefs are the actors' (NEXUS 7) grows its
    // records many times over, and neither a tick nor a transaction may copy all of them every time.
    use edict::state::State;
    let s = |x: &str| nexus::Value::from(x);
    let mut state = State::new("cow", 1);
    state.put_new("things", "b1", "belief", vec![("holder", s("individual:1"))]);
    state.put_new("notes", "f1", "fact", vec![]);
    let backup = state.clone();
    assert!(state.records["things"].shares_with(&backup.records["things"]), "shared until written");
    assert!(state.records["notes"].shares_with(&backup.records["notes"]));
    state.collection_mut("things").insert("b2".into(), std::sync::Arc::new(nexus::Value::Null));
    assert!(!state.records["things"].shares_with(&backup.records["things"]), "the written collection is its own");
    // Per record: only the record written is copied.
    let at = |s: &State, id: &str| s.rec("things", id).map(|r| r as *const nexus::Value).unwrap();
    let backup2 = state.clone();
    state.update("things", "b1", vec![("note", 1.into())]);
    assert_ne!(at(&state, "b1"), at(&backup2, "b1"), "the record written is a new allocation");
    assert_eq!(at(&state, "b2"), at(&backup2, "b2"), "a record not written is shared");
    assert!(state.records["notes"].shares_with(&backup.records["notes"]), "an untouched one is still shared");
    assert!(backup.rec("things", "b2").is_none() && state.rec("things", "b2").is_some(), "the clone keeps what it saw");
    assert_eq!(backup.recs("things").count(), 1);
    // Every State write goes through the copy: put_new and update on a shared collection leave the clone alone.
    state.put_new("notes", "f2", "fact", vec![]);
    state.update("things", "b1", vec![("confidence", 5.into())]);
    assert!(backup.rec("notes", "f2").is_none());
    assert_eq!(backup.rec("things", "b1").and_then(|b| b.get("confidence")), None);
    assert_eq!(state.rec("things", "b1").and_then(|b| b.get("confidence")), Some(&nexus::Value::Int(5)));
    // Updating a record that does not exist still creates nothing.
    state.update("nowhere", "x", vec![("a", 1.into())]);
    assert!(state.records.get("nowhere").is_none() || state.records.get("nowhere").unwrap().is_empty());
    // The canonical form and the round trip are unchanged by the sharing.
    let again = State::from_value(&state.to_value()).unwrap();
    assert_eq!(again.hash(), state.hash());
}


#[test]
fn the_rules_an_event_triggers_are_indexed_and_match_a_scan_of_the_content() {
    // EDICT 16.3: reactions are processed in stable order for each committed event. Which rules an event type
    // triggers is fixed by the content, so it is indexed once instead of scanned for every event of every tick.
    use edict::rules::{RuleTrigger};
    let mut c = Content::new();
    for (id, trigger) in [("example:on_raid", "example:raid"), ("example:on_raid_again", "example:raid"), ("example:on_job", "example:job_done")] {
        c.add_rule(&json::parse(&format!(r#"{{"id":"{id}","trigger":"{trigger}","effects":[{{"type":"core:emit","args":{{"event_type":"example:echo"}}}}]}}"#)).unwrap()).unwrap();
    }
    let w = World::create(WorldConfig::new("idx", 1), c).unwrap();
    let scan = |ty: &str| -> Vec<String> { w.content().rules.iter().filter(|r| matches!(&r.trigger_kind, RuleTrigger::Event(t) | RuleTrigger::StateTransition { event_type: t } if t == ty)).map(|r| r.id.clone()).collect() };
    for ty in ["example:raid", "example:job_done", "example:nothing"] {
        assert_eq!(w.rules_triggered_by(ty), scan(ty), "{ty}");
    }
    assert_eq!(w.rules_triggered_by("example:raid"), vec!["example:on_raid".to_string(), "example:on_raid_again".to_string()], "in content order");
    // A state-transition trigger is indexed under its event type too.
    let mut c = Content::new();
    c.add_rule(&json::parse(r#"{"id":"example:left","trigger":{"state_transition":"example:departed"},"effects":[]}"#).unwrap()).unwrap();
    let w = World::create(WorldConfig::new("idx2", 1), c).unwrap();
    assert_eq!(w.rules_triggered_by("example:departed").len(), 1, "{:?}", w.content().rules.iter().map(|r| (&r.id, &r.trigger_kind)).collect::<Vec<_>>());
}

/// EDICT 17: "The coordinator shall use an atomic tick transaction or an equivalent recoverable transaction
/// protocol. If a tick fails, restore its initial state and random stream positions." (AT-25: "Interrupt a tick
/// before commitment. State and random stream positions restore.") The refused tick here had already committed
/// its command's event, fired the forage rule (phase 8) and drawn from the forage stream when the module refused
/// it; the next steps must reach the world that never refused.
#[test]
fn a_tick_that_fails_after_committing_events_firing_rules_and_drawing_random_restores_everything() {
    use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};
    use nexus::{Event, NexusError, Tick};
    use std::{cell::Cell, rc::Rc};

    /// Counts the events it is shown (its persisted state) and, while armed, refuses the tick on the first
    /// `resource.produced` event of `fail_on_tick`. The switch is shared with the test and is not part of what
    /// `boxed_clone` copies, so the retry of the tick is not refused by the module's own restored state.
    #[derive(Clone)]
    struct RefusesOnProduced {
        seen: i64,
        fail_on_tick: Tick,
        armed: Rc<Cell<bool>>,
    }

    impl Module for RefusesOnProduced {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest {
                id: "test:refuses_on_produced".into(),
                version: "1".into(),
                dependencies: vec![],
                operations: vec![],
                config_schema_version: 1,
                state_schema_version: 1,
                priority: 0,
            }
        }
        fn handle_event(&mut self, ctx: &ModuleContext, event: &Event) -> nexus::Result<Batch> {
            self.seen += 1;
            if ctx.tick() == self.fail_on_tick && event.event_type == "resource.produced" && self.armed.get() {
                let quantity = event.payload.get("quantity").and_then(Value::as_int).unwrap_or(-1);
                return Err(NexusError::new(ErrorCode::Internal, format!("refused in phase 8 on resource.produced of {quantity}")));
            }
            Ok(vec![])
        }
        fn export_state(&self) -> Value {
            Value::map([("seen", self.seen.into())])
        }
        fn restore_state(&mut self, s: &Value) -> nexus::Result<()> {
            self.seen = s.get("seen").and_then(Value::as_int).unwrap_or(0);
            Ok(())
        }
        fn boxed_clone(&self) -> Box<dyn Module> {
            Box::new(self.clone())
        }
    }

    // The forage world of this file, with the module attached.
    fn world(seed: u64, armed: Rc<Cell<bool>>) -> World {
        let mut w = World::create(WorldConfig::new("t1", seed), content()).unwrap();
        let module = RefusesOnProduced { seen: 0, fail_on_tick: 2, armed };
        w.attach_modules(ModuleRegistry::load(vec![(Box::new(module), Value::Null)]).unwrap()).unwrap();
        for n in 1..=20 {
            w.submit_command(&agent(n)).unwrap();
        }
        w.step().unwrap();
        w
    }
    fn forage(w: &mut World, t: i64) {
        let acct = account_of(w, &format!("agent:{}", (t % 20) + 1));
        w.submit_command(&cmd(&format!("host:forage:{t}"), "core:emit", Value::map([
            ("event_type", "example:forage".into()),
            ("payload", Value::map([("account", acct.as_str().into())])),
        ]))).unwrap();
    }
    let seen = |w: &World| {
        w.state().rec("module_state", "test:refuses_on_produced").and_then(|s| s.get("state")).and_then(|s| s.get("seen")).and_then(Value::as_int).unwrap()
    };
    let produced = |w: &World| {
        w.events().iter().find(|e| e.tick == 2 && e.event_type == "resource.produced").unwrap().payload.get("quantity").and_then(Value::as_int).unwrap()
    };

    // One world whose module will refuse tick 2, and the same world whose module never refuses.
    let armed = Rc::new(Cell::new(false));
    let mut w = world(7, armed.clone());
    let mut control = world(7, Rc::new(Cell::new(false)));
    assert_eq!((w.state_hash(), w.journal_hash()), (control.state_hash(), control.journal_hash()));
    forage(&mut w, 2);
    forage(&mut control, 2);
    assert_eq!(seen(&w), w.events().len() as i64, "the module counted every committed event of tick 1");
    let snapshot = |w: &World| (w.state_hash(), w.tick(), w.journal_hash(), w.state().rng.clone(), w.command_log().len(), w.state().receipts.len());
    let before = snapshot(&w);
    assert_eq!(before.3.get("forage"), None, "nothing has drawn from the forage stream yet");

    // Refused in phase 8: the command's event was committed and the forage rule fired, so the stream was drawn.
    armed.set(true);
    let err = w.step().unwrap_err();
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(err.message.contains("refused in phase 8"), "{}", err.message);
    let drawn: i64 = err.message.rsplit(' ').next().unwrap().parse().unwrap();
    assert!((1..=5).contains(&drawn), "the forage rule's quantity is 1 + rand(0..5)");
    // Everything is as it was before the tick: the state and its hash, the clock, the journal, the stream
    // positions and draw counts, the command log and the receipts.
    assert_eq!(snapshot(&w), before);
    assert_eq!(w.state().rng.get("forage"), None, "the refused attempt's draw is not on the stream");
    assert_eq!(w.command_status("host:forage:2").unwrap().status, Status::Queued, "the refused tick's command is still to run: neither done nor lost");
    w.check_invariants().unwrap();

    // The next steps reach the state and journal of the world that never refused: the retry draws what the
    // refused attempt drew, and the module's count is the control's (its in-memory state was restored too).
    armed.set(false);
    w.step().unwrap();
    control.step().unwrap();
    assert_eq!(produced(&w), drawn, "the retry draws from the restored stream position");
    assert_eq!(w.command_status("host:forage:2").unwrap().status, Status::Completed);
    assert_eq!((w.state().rng["forage"].draws, control.state().rng["forage"].draws), (1, 1));
    assert_eq!(seen(&w), seen(&control), "the events of the refused attempt are not counted twice");
    assert_eq!((w.state_hash(), w.journal_hash()), (control.state_hash(), control.journal_hash()));
    for t in 3..=12 {
        forage(&mut w, t);
        forage(&mut control, t);
        w.step().unwrap();
        control.step().unwrap();
    }
    assert_eq!(w.tick(), 12);
    assert_eq!(w.state_hash(), control.state_hash());
    assert_eq!(w.journal_hash(), control.journal_hash());
    w.check_invariants().unwrap();
}
