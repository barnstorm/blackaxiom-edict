//! EDICT speaking the NEXUS Phase 2 contract: SharedQuery, Advance, Checkpoint, family scopes, and Composition.

use edict::ext::DomainProfile;
use edict::{Content, World, WorldConfig};
use nexus::ownership::family;
use nexus::{Advance, Checkpoint, Composition, Intent, Observer, Provider, SharedQuery, Slots, Value};

fn cmd(id: &str, ty: &str, params: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: params,
    }
}

/// A world advertises the belief and goal families only where its profile runs their commands (NEXUS 7): an agency
/// that sees them asks the world to record what its actors believe and pursue, so a world that would refuse must
/// not declare them.
#[test]
fn a_world_declares_the_belief_and_goal_families_only_where_their_commands_run() {
    let mut cfg = WorldConfig::new("minimal", 1);
    cfg.profile = DomainProfile::Minimal;
    let minimal = World::create(cfg, Content::new()).unwrap();
    let scopes = Provider::describe(&minimal).authority_scopes;
    assert!(!scopes.iter().any(|s| s == nexus::ownership::family::BELIEFS || s == nexus::ownership::family::GOALS), "the minimal profile refuses the society commands, so it declares neither: {scopes:?}");
    assert!(scopes.iter().any(|s| s == nexus::ownership::family::FACTS), "the facts are still the world's");
    let full = World::create(WorldConfig::new("full", 1), Content::new()).unwrap();
    let scopes = Provider::describe(&full).authority_scopes;
    assert!(scopes.iter().any(|s| s == nexus::ownership::family::BELIEFS) && scopes.iter().any(|s| s == nexus::ownership::family::GOALS), "the full profile declares both: {scopes:?}");
}

#[test]
fn edict_answers_shared_queries_declares_family_scopes_and_runs_in_composition() {
    let mut w = World::create(WorldConfig::new("w1", 7), Content::default()).unwrap();
    let desc = w.describe();
    assert!(desc.authority_scopes.contains(&family::ENTITIES.to_string()));
    assert!(desc.authority_scopes.contains(&family::FACTS.to_string()));
    assert!(desc.authority_scopes.contains(&family::BELIEFS.to_string()), "the world owns persistent beliefs in the integrated profile (NEXUS 7) and says so through the contract");
    assert!(desc.authority_scopes.iter().all(|s| !s.starts_with("edict:")), "scopes must be shared family names");

    w.submit_command(&cmd("c1", "core:create_individual", Value::map([("id", "ind:alice".into()), ("display_name", "Alice".into())]))).unwrap();
    w.submit_command(&cmd("c2", "core:create_individual", Value::map([("id", "ind:bob".into()), ("display_name", "Bob".into())]))).unwrap();
    w.submit_command(&cmd("c3", "core:set_attr", Value::map([("entity", "ind:alice".into()), ("key", "role".into()), ("value", "clerk".into())]))).unwrap();
    w.submit_command(&cmd("c4", "core:define_dimension", Value::map([("name", "trust".into()), ("min", 0.into()), ("max", 10.into()), ("initial", 2.into())]))).unwrap();
    w.submit_command(&cmd("c5", "core:set_dimension", Value::map([("from", "ind:alice".into()), ("to", "ind:bob".into()), ("dimension", "trust".into()), ("value", 8.into())]))).unwrap();
    w.submit_command(&cmd("c6", "core:define_fact", Value::map([("predicate", "open".into()), ("kind", "current".into())]))).unwrap();
    w.submit_command(&cmd("c7", "core:assert_fact", Value::map([("id", "fact:open".into()), ("subject", "market:1".into()), ("predicate", "open".into()), ("value", true.into())]))).unwrap();
    w.submit_command(&cmd("c8", "core:set_belief", Value::map([("holder", "ind:alice".into()), ("fact", "fact:open".into()), ("confidence", 1000.into())]))).unwrap();

    // Advance via nexus::Advance
    let f = Advance::advance_to(&mut w, 1, 100).unwrap();
    assert_eq!(f.tick, 1);

    let obs = Observer::unrestricted("test");
    let ents = w.query_at(None, &SharedQuery::EntitiesOfType { entity_type: "individual".into() }.to_value(), &obs).unwrap();
    assert_eq!(ents.items.len(), 2);
    // Asked about one entity, the world says what its lists say.
    for of in ["individual", "place", "unheard_of"] {
        let page = w.query_at(None, &SharedQuery::EntitiesOfType { entity_type: of.into() }.to_value(), &obs).unwrap();
        for id in ["ind:alice", "ind:bob", "market:1", "ind:nobody", "individual"] {
            let listed = page.items.iter().any(|i| i.get("id").and_then(Value::as_str) == Some(id));
            assert_eq!(w.entity_is(id, of, None, &obs), Some(listed), "{id} {of}");
            assert_eq!(w.entity_is(id, of, Some(&w.frontier()), &obs), Some(listed), "{id} {of}");
        }
    }
    let past = nexus::Frontier { tick: 0, ..w.frontier() };
    assert_eq!(w.entity_is("ind:alice", "individual", Some(&past), &obs), None, "a frontier this world never had is not answered for");

    let avail = w.query_at(None, &SharedQuery::EntityAvailable { entity_id: "ind:alice".into() }.to_value(), &obs).unwrap();
    assert_eq!(avail.items[0].get("available").and_then(Value::as_bool), Some(true));

    let attr = w.query_at(None, &SharedQuery::EntityAttr { entity_id: "ind:alice".into(), key: "role".into() }.to_value(), &obs).unwrap();
    assert_eq!(attr.items[0].get("value").and_then(Value::as_str), Some("clerk"));

    let rel = w.query_at(None, &SharedQuery::Relationship { from: "ind:alice".into(), to: "ind:bob".into(), dimension: "trust".into() }.to_value(), &obs).unwrap();
    assert_eq!(rel.items[0].get("value").and_then(Value::as_int), Some(8));

    let knows = w.query_at(None, &SharedQuery::ObserverKnows { observer_id: "ind:alice".into(), predicate: "fact:open".into() }.to_value(), &obs).unwrap();
    assert_eq!(knows.items[0].get("knows").and_then(Value::as_bool), Some(true));

    let wf = w.query_at(None, &SharedQuery::WorldFact { predicate: "open".into(), subject: Some("market:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(wf.items[0].get("value").and_then(Value::as_bool), Some(true));

    let facts = w.query_at(None, &SharedQuery::Facts { subject: Some("market:1".into()), predicate: Some("open".into()) }.to_value(), &obs).unwrap();
    assert_eq!(facts.items.len(), 1);

    // What a holder believes, as the world keeps it (an agency's projection reads this beside `belief.updated`):
    // the holder's own observer reads it, another holder's does not, an unrestricted one does.
    w.submit_command(&cmd("c8b", "core:set_belief", Value::map([("holder", "ind:alice".into()), ("proposition", Value::map([("subject", "shelf:1".into()), ("predicate", "stock".into()), ("value", "low".into())])), ("confidence", 700.into())]))).unwrap();
    Advance::advance_to(&mut w, 2, 100).unwrap();
    let beliefs = |obs: &Observer| w.query_at(None, &SharedQuery::Beliefs { holder: "ind:alice".into(), subject: None }.to_value(), obs).unwrap().items;
    let own = beliefs(&Observer::scoped("ind:alice", &["belief:ind:alice"]));
    assert_eq!(own.len(), 2, "the fact belief and the proposition belief");
    let stock = own.iter().find(|b| b.get("predicate").and_then(Value::as_str) == Some("stock")).expect("the proposition belief");
    assert_eq!(stock.get("holder").and_then(Value::as_str), Some("ind:alice"));
    assert_eq!(stock.get("subject").and_then(Value::as_str), Some("shelf:1"));
    assert_eq!(stock.get("value").and_then(Value::as_str), Some("low"));
    assert_eq!(stock.get("confidence").and_then(Value::as_int), Some(700));
    assert!(beliefs(&Observer::scoped("ind:bob", &["belief:ind:bob"])).is_empty(), "another holder's observer reads nothing");
    assert_eq!(beliefs(&Observer::unrestricted("t")).len(), 2);
    let one = w.query_at(None, &SharedQuery::Beliefs { holder: "ind:alice".into(), subject: Some("shelf:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(one.items.len(), 1, "filtered by subject");

    // Checkpoint trait round-trip
    let h1 = Checkpoint::state_hash(&w);
    let cp = Checkpoint::export_checkpoint(&w).unwrap();
    Advance::advance_to(&mut w, 3, 100).unwrap();
    Checkpoint::restore_checkpoint(&mut w, &cp).unwrap();
    assert_eq!(Checkpoint::state_hash(&w), h1);

    // Runs inside nexus::Composition with no link crate
    let slots = Slots { clock: "host:clock".into(), world: Some(w.describe().instance_id), ..Slots::default() };
    let mut comp = Composition::new("sess:edict", &slots, &[&w]).unwrap();
    let rep = comp.step_tick(&mut w, None, None, &obs, 2, 100).unwrap();
    assert_eq!(rep.tick, 2);
}

/// An advance the budget stops short answers, through the contract, the frontier it reached, before the target:
/// what `AdvanceResult::complete == false` says natively. A world asked again with budget enough reaches the target.
#[test]
fn an_advance_the_budget_stops_short_answers_the_frontier_it_reached() {
    for sparse in [false, true] {
        let mut cfg = WorldConfig::new("short", 1);
        cfg.sparse_advancement = sparse;
        let mut w = World::create(cfg, Content::new()).unwrap();
        let native = w.clone().advance_to(10, Some(3)).unwrap();
        assert_eq!((native.tick, native.complete), (3, false));
        let f = Advance::advance_to(&mut w, 10, 3).unwrap();
        assert_eq!(f.tick, 3, "sparse {sparse}");
        assert_eq!(f, w.frontier());
        assert!(f.tick < 10);
        let f = Advance::advance_to(&mut w, 10, 100).unwrap();
        assert_eq!(f.tick, 10);
    }
}

fn produce(id: &str, account: &str, q: i64) -> Intent {
    cmd(id, "core:produce", Value::map([("account", account.into()), ("resource", "example:food".into()), ("quantity", q.into())]))
}

fn food_world(id: &str) -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut w = World::create(WorldConfig::new(id, 3), c).unwrap();
    w.submit_command(&cmd("c:e", "core:create_entity", Value::map([("id", "store:a".into()), ("type", "store".into())]))).unwrap();
    w.submit_command(&cmd("c:a", "core:create_account", Value::map([("id", "account:a".into()), ("owner", "store:a".into())]))).unwrap();
    w.step().unwrap();
    w
}

/// BA-CAR-001 SYS-08 and GEN-05 (EDICT's part); NEXUS 9, 11, I-08 and `nexus::contract::WITHDRAW_REASON`: an operation
/// the coordinator cancels because its tick was aborted is withdrawn. It is answered `cancelled`, then forgotten: its
/// receipt and payload hash leave the index (`status` answers `UNKNOWN_REFERENCE`), and the same id offered again is a
/// new operation that runs, not the withdrawn one's `cancelled` receipt. A cancellation for any other reason keeps its
/// receipt as before. NEXUS's own conformance check holds the world to it, and the withdrawal reaches the replay, the
/// reconstruction of a later frontier and a restored checkpoint.
#[test]
fn an_operation_withdrawn_under_the_abort_reason_is_forgotten_and_its_id_runs_again() {
    // NEXUS's check: submit queued, cancel under the reason, status unknown, the id taken again as new.
    let mut w = food_world("withdraw");
    nexus::conformance::check_withdrawal(&mut w, &produce("op:retry", "account:a", 5)).expect("EDICT withdraws as the contract says");
    // The id submitted again is queued and runs at the next tick, once.
    w.step().unwrap();
    assert_eq!(Provider::status(&w, "op:retry").unwrap().status, nexus::Status::Completed);
    assert_eq!(w.state().balance("account:a", "example:food"), 5, "the re-offered operation ran once");

    // The re-offered id may carry another payload: it is a new operation, not a DUPLICATE_CONFLICT.
    let mut w = food_world("withdraw-2");
    assert_eq!(w.submit_command(&produce("op:x", "account:a", 2)).unwrap().status, nexus::Status::Queued);
    let cancelled = Provider::cancel(&mut w, "op:x", nexus::contract::WITHDRAW_REASON).unwrap();
    assert_eq!((cancelled.status, cancelled.operation_id.as_str()), (nexus::Status::Cancelled, "op:x"));
    assert_eq!(Provider::status(&w, "op:x").unwrap_err().code, nexus::ErrorCode::UnknownReference);
    assert_eq!(w.submit_command(&produce("op:x", "account:a", 7)).unwrap().status, nexus::Status::Queued);
    // A cancellation for another reason keeps its receipt, and the id stays taken (spec 21.1).
    assert_eq!(w.submit_command(&produce("op:kept", "account:a", 1)).unwrap().status, nexus::Status::Queued);
    let kept = Provider::cancel(&mut w, "op:kept", "the host changed its mind").unwrap();
    assert_eq!(kept.status, nexus::Status::Cancelled);
    assert_eq!(Provider::status(&w, "op:kept").unwrap().status, nexus::Status::Cancelled);
    let again = w.submit_command(&produce("op:kept", "account:a", 1)).unwrap();
    assert_eq!((again.status, again.message.as_str()), (nexus::Status::Cancelled, "the host changed its mind"), "the stored receipt answers a repeat");
    let cp = w.export_checkpoint();
    w.advance_to(4, None).unwrap();
    assert_eq!(w.state().balance("account:a", "example:food"), 7, "only the second op:x ran");
    assert_eq!(w.command_status("op:x").unwrap().status, nexus::Status::Completed);

    // Replay from genesis, a reconstruction of each frontier, and the restored checkpoint reach the live world.
    let replayed = World::replay(w.config().clone(), w.content().clone(), w.command_log(), 4).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()));
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);
    let obs = Observer::unrestricted("t");
    assert_eq!(w.query_at_frontier(4, &q, &obs).unwrap().state_hash, w.state_hash());
    let mut restored = World::restore(w.config().clone(), w.content().clone(), &cp).unwrap();
    restored.advance_to(4, None).unwrap();
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()));
}

/// The withdrawal between a recorded checkpoint and a later one: a checkpoint recorded after an operation was
/// withdrawn and its id offered again (the abort's retry) holds the new operation, and a reconstruction from it does
/// not withdraw that one again nor submit the first one a second time.
#[test]
fn a_checkpoint_recorded_between_a_withdrawal_and_the_retry_reconstructs_the_retry() {
    let mut w = food_world("withdraw-cp");
    w.submit_command(&produce("op:r", "account:a", 2)).unwrap();
    Provider::cancel(&mut w, "op:r", nexus::contract::WITHDRAW_REASON).unwrap();
    w.submit_command(&produce("op:r", "account:a", 2)).unwrap();
    w.record_checkpoint();
    w.advance_to(5, None).unwrap();
    assert_eq!(w.state().balance("account:a", "example:food"), 2);
    let q = Value::map([("kind", "balance".into()), ("account", "account:a".into()), ("resource", "example:food".into())]);
    let at5 = w.query_at_frontier(5, &q, &Observer::unrestricted("t")).unwrap();
    assert_eq!(at5.state_hash, w.state_hash(), "the frontier of tick 5 is the live state");
}

/// Replay from an exported checkpoint with the log after it (`World::replay_from` with `command_log_after`, EDICT
/// 18, 20; ED-04.T2) over a withdrawal and its retry in the checkpoint's tick: the log after the checkpoint holds the
/// first submission, the withdrawal and the retry, which may carry another payload (a withdrawn id is a new
/// operation; NEXUS 9). The entries the checkpoint already holds are not replayed onto it again, so the first
/// submission is not offered to a state holding the retry, and the retry is not withdrawn. Checkpoints exported after
/// the retry, and between the first submission and the withdrawal, both replay to the live world.
#[test]
fn a_replay_from_a_checkpoint_in_the_tick_of_a_withdrawal_and_its_retry_reaches_the_live_world() {
    for (retry, case) in [(7, "another payload"), (2, "the same payload")] {
        // Exported after the retry.
        let mut w = food_world("withdraw-replay");
        w.submit_command(&produce("op:r", "account:a", 2)).unwrap();
        Provider::cancel(&mut w, "op:r", nexus::contract::WITHDRAW_REASON).unwrap();
        assert_eq!(w.submit_command(&produce("op:r", "account:a", retry)).unwrap().status, nexus::Status::Queued);
        let tick = w.state().tick;
        let after_retry = w.export_checkpoint();
        w.advance_to(4, None).unwrap();
        assert_eq!(w.state().balance("account:a", "example:food"), retry, "{case}: only the retry ran");
        let replayed = World::replay_from(w.config().clone(), w.content().clone(), &after_retry, &w.command_log_after(tick), 4)
            .unwrap_or_else(|e| panic!("{case}: replay from the checkpoint after the retry: {}", e.message));
        assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()), "{case}: after the retry");
        assert_eq!(replayed.command_status("op:r").unwrap().status, nexus::Status::Completed, "{case}");

        // Exported between the first submission and the withdrawal.
        let mut w = food_world("withdraw-replay");
        w.submit_command(&produce("op:r", "account:a", 2)).unwrap();
        let before_withdrawal = w.export_checkpoint();
        Provider::cancel(&mut w, "op:r", nexus::contract::WITHDRAW_REASON).unwrap();
        w.submit_command(&produce("op:r", "account:a", retry)).unwrap();
        w.advance_to(4, None).unwrap();
        let replayed = World::replay_from(w.config().clone(), w.content().clone(), &before_withdrawal, &w.command_log_after(tick), 4)
            .unwrap_or_else(|e| panic!("{case}: replay from the checkpoint before the withdrawal: {}", e.message));
        assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()), "{case}: before the withdrawal");
        assert_eq!(replayed.state().balance("account:a", "example:food"), retry, "{case}");
    }
}

#[test]
fn entity_hooks_follow_committed_role_answers_and_attribute_writes() {
    let labels = nexus::Labels::default();
    let mut w = World::create_in(WorldConfig::new("w1", 7), Content::default(), labels.clone()).unwrap();
    let observer = Observer::unrestricted("test");
    let baseline = w.entity_hooks(None, None, &observer, &labels).unwrap().through;
    let id = "ind:alice";
    w.submit_command(&cmd("c1", "core:create_individual", Value::map([("id", id.into()), ("display_name", "Alice".into())]))).unwrap();
    assert!(w.entity_hooks(Some(baseline), None, &observer, &labels).unwrap().changed.unwrap().is_empty());
    w.step().unwrap();
    let created = w.entity_hooks(Some(baseline), None, &observer, &labels).unwrap();
    let key = nexus::HookKey::subject(labels.find(id).unwrap());
    assert_eq!(created.changed.unwrap(), [key]);
    let old = w.frontier();
    w.submit_command(&cmd("c2", "core:set_availability", Value::map([("individual", id.into()), ("status", "unavailable".into())]))).unwrap();
    w.step().unwrap();
    assert!(w.entity_hooks(Some(baseline), Some(&old), &observer, &labels).is_none());
    assert!(w.entity_hooks(Some(baseline), None, &observer, &nexus::Labels::default()).is_none());
    let moved = w.entity_hooks(Some(created.through), None, &observer, &labels).unwrap();
    assert_eq!(moved.changed.unwrap(), [key]);
    for (op, value) in [("c3", 4_i64), ("c4", 7), ("c5", 7)] {
        w.submit_command(&cmd(op, "core:set_attr", Value::map([("entity", id.into()), ("key", "rank".into()), ("value", value.into())]))).unwrap();
        w.step().unwrap();
    }
    assert!(w.entity_hooks(Some(moved.through), None, &observer, &labels).unwrap().changed.unwrap().is_empty());
    let changes: Vec<_> = w.events().iter().filter(|e| e.event_type == "entity.attribute_set")
        .filter_map(|e| e.payload.get(nexus::CHANGES_KEY)?.as_list()?.first()).collect();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].get("subject").and_then(Value::as_str), Some(id));
    assert_eq!(changes[0].get("field").and_then(Value::as_str), Some("rank"));
    assert!(changes[0].get("old").is_none());
    assert_eq!(changes[1].get("old"), Some(&4_i64.into()));
    assert_eq!(changes[1].get("new"), Some(&7_i64.into()));
}

#[test]
fn relation_hooks_name_every_value_a_reader_is_answered_differently_for() {
    let labels = nexus::Labels::default();
    let mut w = World::create_in(WorldConfig::new("w1", 7), Content::default(), labels.clone()).unwrap();
    let observer = Observer::unrestricted("test");
    let mut n = 0;
    let mut run = |w: &mut World, kind: &str, params: &[(&'static str, Value)]| {
        n += 1;
        w.submit_command(&cmd(&format!("c{n}"), kind, Value::map(params.iter().map(|(k, v)| (*k, v.clone()))))).unwrap();
        w.step().unwrap();
        assert_eq!(w.command_status(&format!("c{n}")).unwrap().status, nexus::Status::Completed, "{kind}");
    };
    let define = |name: &str, decay: i64| [("name", Value::from(name)), ("min", 0.into()), ("max", 100.into()), ("initial", 10.into()), ("decay", decay.into())];
    let set = |from: &str, to: &str, dimension: &str, value: i64| [("from", Value::from(from)), ("to", to.into()), ("dimension", dimension.into()), ("value", value.into())];
    for id in ["ind:a", "ind:b"] {
        run(&mut w, "core:create_individual", &[("id", id.into()), ("display_name", id.into())]);
    }
    let undefined = w.relation_hooks(None, None, &observer, &labels).unwrap();
    assert!(undefined.changed.is_none(), "no place to count from: everything");
    run(&mut w, "core:define_dimension", &define("trust", 0));
    run(&mut w, "core:define_dimension", &define("anger", 5));
    let defined = w.relation_hooks(Some(undefined.through), None, &observer, &labels).unwrap();
    assert!(defined.changed.is_none(), "a definition answers for every pair with no value of its own");

    let key = |from: &str, to: &str, dimension: &str| nexus::RelationKey { dimension: labels.find(dimension).unwrap(), from: labels.find(from).unwrap(), to: labels.find(to).unwrap() };
    let since = |w: &World, at: nexus::HookCursor| {
        let hooks = w.relation_hooks(Some(at), None, &observer, &labels).unwrap();
        (hooks.changed.unwrap(), hooks.through)
    };
    run(&mut w, "core:set_dimension", &set("ind:a", "ind:b", "trust", 10));
    let (changed, at) = since(&w, defined.through);
    assert!(changed.is_empty(), "the value it already answered with");
    let old = w.frontier();
    run(&mut w, "core:set_dimension", &set("ind:a", "ind:b", "trust", 40));
    let (changed, at) = since(&w, at);
    assert_eq!(changed, [key("ind:a", "ind:b", "trust")], "and not the pair the other way round");
    assert!(w.relation_hooks(Some(at), Some(&old), &observer, &labels).is_none(), "not for another frontier");
    assert!(w.relation_hooks(Some(at), None, &observer, &nexus::Labels::default()).is_none(), "nor in other labels");

    // Decay tells of each step it takes, and of nothing once it has come to rest.
    run(&mut w, "core:set_dimension", &set("ind:b", "ind:a", "anger", 20));
    let (_, mut at) = since(&w, at);
    let held = |w: &World| w.state().dim_value("ind:b", "ind:a", "anger");
    let mut steps = 0;
    for _ in 0..6 {
        let before = held(&w);
        w.step().unwrap();
        let (changed, through) = since(&w, at);
        at = through;
        assert_eq!(changed.contains(&key("ind:b", "ind:a", "anger")), held(&w) != before);
        assert_eq!(changed.len(), usize::from(held(&w) != before));
        steps += changed.len();
    }
    assert!(steps > 0 && held(&w) == Value::Int(10), "{steps} {:?}", held(&w));

    // A restored world starts a history of its own.
    let restored = World::restore_in(WorldConfig::new("w1", 7), Content::default(), &w.export_checkpoint(), labels.clone()).unwrap();
    assert!(restored.relation_hooks(Some(at), None, &observer, &labels).unwrap().changed.is_none());
}

/// An earlier frontier is answered as it stood: the page the contract gives is the one the history gives, and one
/// entity's type is what the list of that frontier says.
#[test]
fn an_earlier_frontier_is_answered_through_the_contract_as_it_stood() {
    let obs = Observer::unrestricted("test");
    let mut w = World::create(WorldConfig::new("w1", 7), Content::default()).unwrap();
    for (n, id) in ["ind:alice", "ind:bob"].iter().enumerate() {
        w.submit_command(&cmd(&format!("c{n}"), "core:create_individual", Value::map([("id", (*id).into()), ("display_name", (*id).into())]))).unwrap();
    }
    w.submit_command(&cmd("c3", "core:define_dimension", Value::map([("name", "trust".into()), ("min", 0.into()), ("max", 10.into()), ("initial", 2.into())]))).unwrap();
    w.submit_command(&cmd("c4", "core:set_dimension", Value::map([("from", "ind:alice".into()), ("to", "ind:bob".into()), ("dimension", "trust".into()), ("value", 8.into())]))).unwrap();
    w.step().unwrap();
    let before = w.frontier();
    w.submit_command(&cmd("late", "core:create_individual", Value::map([("id", "ind:late".into()), ("display_name", "Late".into())]))).unwrap();
    w.submit_command(&cmd("later", "core:set_dimension", Value::map([("from", "ind:alice".into()), ("to", "ind:bob".into()), ("dimension", "trust".into()), ("value", 1.into())]))).unwrap();
    w.step().unwrap();
    for q in [
        SharedQuery::EntitiesOfType { entity_type: "individual".into() },
        SharedQuery::EntityAvailable { entity_id: "ind:late".into() },
        SharedQuery::EntityAvailable { entity_id: "ind:alice".into() },
        SharedQuery::Relationship { from: "ind:alice".into(), to: "ind:bob".into(), dimension: "trust".into() },
    ] {
        let through = w.query_at(Some(&before), &q.to_value(), &obs).unwrap();
        assert_eq!(through.items, w.query_at_frontier(before.tick, &q.to_value(), &obs).unwrap().page.items, "{q:?}");
    }
    assert_eq!(w.entity_is("ind:late", "individual", None, &obs), Some(true));
    assert_eq!(w.entity_is("ind:late", "individual", Some(&before), &obs), Some(false), "not yet, then");
    assert_eq!(w.entity_is("ind:alice", "individual", Some(&before), &obs), Some(true));
}
