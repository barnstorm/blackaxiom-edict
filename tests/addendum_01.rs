//! EDICT Addendum 01 acceptance tests covering ED-AT-01 through ED-AT-34,
//! including §E14.2 Infrastructure Network, §E14.3 Abstract Card Game, §E14.4 Strategic Allocation,
//! and §E12.1 Native C ABI (`include/edict_sdk.h`).

use edict::abi::*;
use edict::ext::apply_simultaneous_attr_writes;
use edict::*;
use nexus::{json, ErrorCode, Intent, Status, Value};
use std::collections::BTreeMap;

fn s(x: &str) -> Value {
    x.into()
}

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

/// ED-AT-01, ED-AT-02, ED-AT-33: Minimal nonspatial world executes generic operations without
/// individual/place/institution records, and rejects inactive society commands with MISSING_CAPABILITY.
#[test]
fn ed_at01_at02_minimal_profile_and_inactive_module_rejection() {
    let mut cfg = WorldConfig::new("minimal_w", 1);
    cfg.profile = DomainProfile::Minimal;
    let mut w = World::create(cfg, Content::new()).unwrap();

    // Generic entity creation works without society records
    w.submit_command(&cmd("c1", "core:create_entity", Value::map([("id", s("node:1")), ("type", s("generic"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("c1").unwrap().status, Status::Completed);

    // Society command rejected with MissingCapability in Minimal profile (ED-A006)
    let rej = w.submit_command(&cmd("c2", "core:create_individual", Value::map([("display_name", s("Bob"))]))).unwrap();
    assert_eq!(rej.status, Status::Rejected);
    assert_eq!(rej.code, Some(ErrorCode::MissingCapability));
    w.check_invariants().unwrap();
}

/// Activates a rule instance through the transaction manager (`core:activate_rule`, ED-A010) at the next tick and
/// returns its receipt.
fn activate(w: &mut World, id: &str, fields: &[(&str, Value)]) -> nexus::Receipt {
    let mut p: BTreeMap<nexus::Text, Value> = fields.iter().map(|(k, v)| (k.into(), v.clone())).collect();
    p.insert("id".into(), s(id));
    let op = format!("activate:{id}");
    w.submit_command(&cmd(&op, "core:activate_rule", Value::Map(p.into()))).unwrap();
    w.step().unwrap();
    w.command_status(&op).unwrap()
}

// Collections, incarnations and their visibility (ED-AT-03, ED-AT-04, ED-AT-05, ED-AT-22) and procedures,
// pending operations and stabilization (ED-AT-14 to ED-AT-20, ED-AT-30) are declarative content loaded from a
// package: `tests/general.rs`.

/// E14.2 Infrastructure Network + ED-AT-06, ED-AT-07, ED-AT-08, ED-AT-09:
/// Active rule source activation/deactivation without cumulative drift, precedence ordering,
/// cyclic derived dependency rejection, and cost/restriction evaluation.
#[test]
fn e14_2_infrastructure_network_and_active_rules() {
    let mut cfg = WorldConfig::new("infra", 1);
    cfg.profile = DomainProfile::SpatialGameplay;
    let mut w = World::create(cfg, Content::new()).unwrap();

    // Generic generator and workshop entities (no individuals or institutions)
    w.submit_command(&cmd("e1", "core:create_entity", Value::map([("id", s("gen:1")), ("type", s("example:generator")), ("attrs", Value::map([("status", s("active"))]))]))).unwrap();
    w.submit_command(&cmd("e2", "core:create_entity", Value::map([("id", s("shop:1")), ("type", s("example:workshop")), ("attrs", Value::map([("base_rate", 4.into())]))]))).unwrap();
    w.step().unwrap();

    // Additive bonus (+2) + Multiplicative bonus (x1.5 = 1500) -> (4 + 2) * 1.5 = 9 (ED-AT-07)
    let deps = Value::List(vec![s("base_rate")]);
    let r = activate(&mut w, "rule:gen_add", &[("kind", s("derived_modifier")), ("source", s("gen:1")), ("target", s("shop:1")), ("field", s("production_rate")), ("precedence", s("additive")), ("combine", s("add")), ("value", 2.into()), ("depends_on", deps.clone())]);
    assert_eq!(r.status, Status::Completed, "{}", r.message);
    let r = activate(&mut w, "rule:gen_mul", &[("kind", s("derived_modifier")), ("source", s("gen:1")), ("target", s("shop:1")), ("field", s("production_rate")), ("precedence", s("multiplicative")), ("combine", s("multiply")), ("value", 1500.into()), ("depends_on", deps)]);
    assert_eq!(r.status, Status::Completed, "{}", r.message);
    assert_eq!(w.active_rules().len(), 2);
    // The instances are state: hashed, checkpointed and restored with everything else (E12.3).
    let restored = World::restore(w.config().clone(), Content::new(), &w.export_checkpoint()).unwrap();
    assert_eq!(restored.active_rules(), w.active_rules());
    assert_eq!(restored.compute_derived("shop:1", "production_rate", 4), 9);
    assert_eq!(w.compute_derived("shop:1", "production_rate", 4), 9);

    // Deactivate generator -> derived bonus disappears cleanly without drift (ED-AT-06)
    w.submit_command(&cmd("e3", "core:set_attr", Value::map([("entity", s("gen:1")), ("key", s("status")), ("value", s("inactive"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.compute_derived("shop:1", "production_rate", 4), 4);

    // Reactivate generator -> recomputed cleanly without accumulated bonus (still 9!)
    w.submit_command(&cmd("e4", "core:set_attr", Value::map([("entity", s("gen:1")), ("key", s("status")), ("value", s("active"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.compute_derived("shop:1", "production_rate", 4), 9);

    // ED-AT-08: Cyclic derived dependency rejected
    let cyc = activate(&mut w, "rule:cyc", &[("kind", s("derived_modifier")), ("field", s("base_rate")), ("value", 1.into()), ("depends_on", Value::List(vec![s("production_rate")]))]);
    assert_eq!((cyc.status, cyc.code), (Status::Failed, Some(ErrorCode::InvalidSchema)));
    assert_eq!(w.active_rules().len(), 2, "a refused activation adds no instance");

    // ED-AT-09: Cost modifier & restriction rules
    activate(&mut w, "rule:discount", &[("kind", s("cost_modifier")), ("source", s("gen:1")), ("field", s("cost")), ("value", (-2).into()), ("event_type", s("op:craft"))]);
    assert_eq!(w.evaluate_cost("op:craft", Some("shop:1"), 5).unwrap(), 3);
    activate(&mut w, "rule:forbid", &[("kind", s("restriction")), ("source", s("gen:1")), ("target", s("shop:1")), ("precedence", s("override")), ("combine", s("set")), ("event_type", s("op:banned")), ("suppress", true.into())]);
    assert_eq!(w.evaluate_cost("op:banned", Some("shop:1"), 1).unwrap_err().code, ErrorCode::PreconditionFailed);
    // Deactivated through the transaction manager, the restriction no longer applies.
    w.submit_command(&cmd("off", "core:deactivate_rule", Value::map([("id", s("rule:forbid"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.evaluate_cost("op:banned", Some("shop:1"), 1).unwrap(), 1);
    assert!(w.events().iter().any(|e| e.event_type == "rule.deactivated" && e.correlation_id.as_deref() == Some("off")));
}

/// ED-AT-10, ED-AT-11, ED-AT-13: replacement and prevention rule instances transform a proposed event within their
/// application limits and suppress it when nothing is left; simultaneous writes to one field conflict. (The window,
/// stack and stabilization parts of the E14.3 sequence are `tests/general.rs`.)
#[test]
fn ed_at10_at11_at13_replacement_prevention_and_simultaneous_writes() {
    let mut cfg = WorldConfig::new("card_match", 11);
    cfg.profile = DomainProfile::AbstractRules;
    let mut w = World::create(cfg, Content::new()).unwrap();
    w.submit_command(&cmd("c1", "core:create_entity", Value::map([("id", s("unit:1")), ("type", s("creature")), ("attrs", Value::map([("endurance", 3.into())]))]))).unwrap();
    w.step().unwrap();
    activate(&mut w, "rule:double_dmg", &[("kind", s("replacement")), ("target", s("unit:1")), ("precedence", s("multiplicative")), ("combine", s("multiply")), ("value", 2000.into()), ("event_type", s("damage"))]);
    activate(&mut w, "rule:shield_2", &[("kind", s("prevention")), ("target", s("unit:1")), ("precedence", s("override")), ("value", 2.into()), ("event_type", s("damage"))]);
    let proposal = |id: &str, amount: i64| ProposedEvent {
        proposal_id: id.into(),
        event_type: "damage".into(),
        target: "unit:1".into(),
        amount,
        suppressed: false,
        applied_counts: BTreeMap::new(),
        lineage: vec![],
    };
    // 2 damage -> doubled to 4 -> 2 prevented -> 2 net
    let resolved = w.resolve_proposed(proposal("prop:1", 2));
    assert_eq!(resolved.amount, 2);
    assert!(!resolved.suppressed);
    assert_eq!(resolved.lineage, vec!["rule:double_dmg", "rule:shield_2"]);
    // Each rule applies once to one lineage: resolving the result again does not double it again.
    let again = w.resolve_proposed(resolved.clone());
    assert_eq!(again.lineage, resolved.lineage);
    // 1 damage -> doubled to 2 -> 2 prevented -> 0 net & suppressed (ED-AT-11)
    assert!(w.resolve_proposed(proposal("prop:2", 1)).suppressed);

    // ED-AT-13: Simultaneous writes detect conflicting writes to same (entity, key)
    let mut scratch = w.state().clone();
    assert_eq!(
        apply_simultaneous_attr_writes(&mut scratch, &[("unit:1".into(), "endurance".into(), 1.into()), ("unit:1".into(), "endurance".into(), 2.into())]).unwrap_err().code,
        ErrorCode::DuplicateConflict
    );
}

/// ED-AT-12: "Failed required effect restores the group's uncommitted state and random counters." (ED-A014: "If a
/// required effect fails before the commitment boundary, restore transaction-local state, reservations, random
/// counters, and provisional event IDs.") A rule's first effect draws from a stream for its quantity and its second
/// asks for more than the account holds; the group fails as one, the draw is not on the stream, and a later group
/// that succeeds draws the same value a world that never failed draws.
#[test]
fn ed_at12_a_failed_effect_group_restores_its_random_counters() {
    let content = || {
        let mut c = Content::new();
        c.add_resource("res:ore").unwrap();
        for (id, spend) in [("ore:dig_and_overspend", 1000), ("ore:dig", 1)] {
            c.add_rule(&json::parse(&format!(
                r#"{{"id":"{id}","trigger":"{id}",
                    "effects":[{{"type":"core:produce","args":{{"account":"acct:pit","resource":"res:ore",
                                  "quantity":{{"op":"add","args":[{{"rand":{{"stream":"ore","bound":1000}}}},1]}}}}}},
                               {{"type":"core:consume","args":{{"account":"acct:pit","resource":"res:ore","quantity":{spend}}}}}]}}"#
            )).unwrap()).unwrap();
        }
        c
    };
    let world = || {
        let mut w = World::create(WorldConfig::new("pit", 12), content()).unwrap();
        w.submit_command(&cmd("c0", "core:create_entity", Value::map([("id", s("site:pit")), ("type", s("site"))]))).unwrap();
        w.step().unwrap();
        w.submit_command(&cmd("c1", "core:create_account", Value::map([("id", s("acct:pit")), ("owner", s("site:pit"))]))).unwrap();
        w.step().unwrap();
        w
    };
    let emit = |w: &mut World, id: &str, ty: &str| {
        w.submit_command(&cmd(id, "core:emit", Value::map([("event_type", s(ty)), ("payload", Value::map([]))]))).unwrap();
        w.step().unwrap();
    };
    let ore = |w: &World| w.state().accounts["acct:pit"].balances.get("res:ore").copied().unwrap_or(0);

    let mut w = world();
    let before = (w.state().rng.get("ore").cloned(), ore(&w));
    emit(&mut w, "c2", "ore:dig_and_overspend");
    let failed: Vec<_> = w.events().iter().filter(|e| e.event_type == "rule.failed").collect();
    assert_eq!(failed.len(), 1, "the overspending group failed");
    assert_eq!((w.state().rng.get("ore").cloned(), ore(&w)), before, "the failed group left neither its draw nor its ore");

    emit(&mut w, "c3", "ore:dig");
    let mut control = world();
    emit(&mut control, "c2", "ore:dig");
    assert_eq!(ore(&w), ore(&control), "the next group draws what it would have drawn had nothing failed");
    assert_eq!((w.state().rng["ore"].draws, control.state().rng["ore"].draws), (1, 1));
}

/// E14.4 + ED-AT-24, ED-AT-26, ED-AT-34: Decision authority transfer with epoch fencing,
/// analysis branch isolation, and native C ABI (`include/edict_sdk.h`).
#[test]
fn ed_at24_at26_at34_authority_transfer_branch_isolation_and_c_abi() {
    let mut w = World::create(WorldConfig::new("fencing", 1), Content::new()).unwrap();
    let l1 = w.register_decision_provider("agent:1", "prov:a").unwrap();
    let l2 = w.transfer_decision_authority("agent:1", "prov:b").unwrap();
    assert!(l2.epoch > l1.epoch);

    // ED-AT-24: Revoked epoch rejected at command admission
    let mut stale = cmd("op:stale", "core:emit", Value::map([("event_type", s("x"))]));
    stale.issuer_id = "prov:a".into();
    stale.actor_ref = Some("agent:1".into());
    stale.execution_epoch = Some(l1.epoch);
    let rej = w.submit_command(&stale).unwrap();
    assert_eq!(rej.status, Status::Rejected);
    assert_eq!(rej.code, Some(ErrorCode::NotAuthorised));

    // ED-AT-26: Branch isolation leaves parent state, journal, and RNG untouched
    let parent_hash = w.state_hash();
    let mut branch = w.branch_clone();
    branch.step().unwrap();
    assert_eq!(w.state_hash(), parent_hash);
    assert_eq!(w.tick(), 0);
    assert_eq!(branch.tick(), 1);

    // ED-AT-34: Native C ABI round-trip (create, submit, step, hash, checkpoint, restore, destroy, buffer_free)
    unsafe {
        assert_eq!(edict_abi_version(), EDICT_ABI_VERSION);
        let cfg = br#"{"world_id":"c_world","seed":7}"#;
        let mut cw: *mut EdictWorld = std::ptr::null_mut();
        let none: *mut EdictBuffer = std::ptr::null_mut();
        assert_eq!(edict_create(EdictView { data: cfg.as_ptr(), len: cfg.len() }, &mut cw, none), EDICT_OK);

        let c_cmd = cmd("c:1", "core:create_entity", Value::map([("id", s("e:1")), ("type", s("t"))]));
        let c_js = json::encode(&c_cmd.to_value());
        let mut rec = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_submit(cw, EdictView { data: c_js.as_ptr(), len: c_js.len() }, &mut rec), EDICT_OK);
        edict_buffer_free(rec);

        assert_eq!(edict_step(cw, none), EDICT_OK);

        let mut h1 = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_state_hash(cw, &mut h1), EDICT_OK);
        let h1_str = std::str::from_utf8(std::slice::from_raw_parts(h1.data, h1.len)).unwrap().to_string();
        edict_buffer_free(h1);

        let mut cp = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_checkpoint(cw, &mut cp), EDICT_OK);
        let mut cw2: *mut EdictWorld = std::ptr::null_mut();
        assert_eq!(edict_restore(EdictView { data: cfg.as_ptr(), len: cfg.len() }, EdictView { data: cp.data, len: cp.len }, &mut cw2, none), EDICT_OK);
        edict_buffer_free(cp);

        let mut h2 = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_state_hash(cw2, &mut h2), EDICT_OK);
        let h2_str = std::str::from_utf8(std::slice::from_raw_parts(h2.data, h2.len)).unwrap().to_string();
        edict_buffer_free(h2);
        assert_eq!(h1_str, h2_str);

        edict_destroy(cw2);
        edict_destroy(cw);
    }
}

fn as_actor(id: &str, issuer: &str, actor: &str, epoch: Option<u64>, q: i64) -> Intent {
    let mut i = cmd(id, "core:produce", Value::map([("account", s("acct:g")), ("resource", s("example:food")), ("quantity", q.into())]));
    i.issuer_id = issuer.into();
    i.actor_ref = Some(actor.into());
    i.execution_epoch = epoch;
    i
}

/// BA-CAR-001 NX-01.T2 (EDICT's part), NEXUS 9: "Validate an execution epoch at the actual commit boundary, not only
/// at dispatch"; AUTH-005; ED-AT-24. A command that names an actor whose decision lease another authority holds is
/// refused `NOT_AUTHORISED` and commits nothing when it carries no execution epoch, whoever issued it; the holder's
/// command with its epoch commits; a command admitted under an epoch that a transfer revokes before its tick is
/// refused at its commit; and a reconstruction of the frontiers reproduces each outcome.
#[test]
fn nx01_t2_a_command_for_a_leased_actor_needs_the_holders_epoch_at_admission_and_at_commit() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut w = World::create(WorldConfig::new("lease_fence", 1), c).unwrap();
    w.submit_command(&cmd("c:e", "core:create_entity", Value::map([("id", s("agent:gil")), ("type", s("agent"))]))).unwrap();
    w.submit_command(&cmd("c:a", "core:create_account", Value::map([("id", s("acct:g")), ("owner", s("agent:gil"))]))).unwrap();
    w.step().unwrap();
    let lease = w.register_decision_provider("agent:gil", "host:view").unwrap();
    let journal = w.events().len();

    // No epoch, from another issuer (the host), from the narrative, and from a would-be holder: refused, nothing queued.
    for (id, issuer) in [("op:host", "host"), ("op:narrative", "session:narrative"), ("op:other", "host:other")] {
        let r = w.submit_command(&as_actor(id, issuer, "agent:gil", None, 5)).unwrap();
        assert_eq!((r.status, r.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "{id}");
        assert!(r.message.contains("agent:gil") && r.message.contains("host:view"), "the refusal names the actor and its holder: {}", r.message);
    }
    // The holder's command with its epoch commits.
    assert_eq!(w.submit_command(&as_actor("op:holder", "host:view", "agent:gil", Some(lease.epoch), 5)).unwrap().status, Status::Queued);
    w.step().unwrap();
    assert_eq!(w.command_status("op:holder").unwrap().status, Status::Completed);
    assert_eq!(w.state().accounts["acct:g"].balance("example:food"), 5, "only the holder's command committed");
    assert_eq!(w.events().len(), journal + 1);
    for id in ["op:host", "op:narrative", "op:other"] {
        assert_eq!(w.command_status(id).unwrap().status, Status::Rejected);
    }
    // A command for an actor nobody holds a lease for is admitted as before.
    w.submit_command(&cmd("c:e2", "core:create_entity", Value::map([("id", s("agent:ann")), ("type", s("agent"))]))).unwrap();
    w.step().unwrap();
    let hash3 = w.state_hash();
    let mut free = as_actor("op:free", "host", "agent:ann", None, 1);
    free.parameters = Value::map([("event_type", s("example:free"))]);
    free.action_type = "core:emit".into();
    assert_eq!(w.submit_command(&free).unwrap().status, Status::Queued);

    // Admitted under the holder's epoch for tick 6; a transfer at tick 3 revokes it before its commit.
    assert_eq!(w.submit_command(&at(as_actor("op:late", "host:view", "agent:gil", Some(lease.epoch), 7), 6)).unwrap().status, Status::Queued);
    w.advance_to(3, None).unwrap();
    let moved = w.transfer_decision_authority("agent:gil", "host:other").unwrap();
    assert!(moved.epoch > lease.epoch);
    w.advance_to(6, None).unwrap();
    let late = w.command_status("op:late").unwrap();
    assert_eq!((late.status, late.code), (Status::Failed, Some(ErrorCode::NotAuthorised)), "refused at its commit: {}", late.message);
    assert_eq!(w.state().accounts["acct:g"].balance("example:food"), 5, "the revoked epoch's command committed nothing");
    // The new holder's command commits.
    assert_eq!(w.submit_command(&as_actor("op:new", "host:other", "agent:gil", Some(moved.epoch), 2)).unwrap().status, Status::Queued);
    w.advance_to(8, None).unwrap();
    assert_eq!(w.state().accounts["acct:g"].balance("example:food"), 7);

    // The lease history is an accepted input: the reconstruction of each frontier gives each outcome again.
    let q = Value::map([("kind", s("balance")), ("account", s("acct:g")), ("resource", s("example:food"))]);
    let obs = nexus::Observer::unrestricted("t");
    assert_eq!(w.query_at_frontier(3, &q, &obs).unwrap().state_hash, hash3, "the frontier of tick 3 holds the refusals of tick 1");
    let at6 = w.query_at_frontier(6, &q, &obs).unwrap();
    assert_eq!(at6.page.items[0].get("balance").and_then(Value::as_int), Some(5));
    assert_eq!(w.query_at_frontier(8, &q, &obs).unwrap().state_hash, w.state_hash());
}

fn at(mut i: Intent, t: i64) -> Intent {
    i.effective_tick = Some(t);
    i
}

/// A pantry with 100 food, the forager `person:a` with a goal and its own account, and the world action
/// `example:forage` (take one unit of the pantry's food) that EDICT's reference decision module chooses for it every
/// tick unless another authority holds its decision lease. Tick 1 has run: the forager took one unit.
fn leased_forager_world(id: &str) -> World {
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
        ("s:e", "core:create_entity", Value::map([("id", s("store:pantry")), ("type", s("example:store"))])),
        ("s:a", "core:create_account", Value::map([("id", s("account:pantry")), ("owner", s("store:pantry"))])),
        ("s:p", "core:produce", Value::map([("account", s("account:pantry")), ("resource", s("example:food")), ("quantity", 100.into())])),
        ("s:i", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("s:g", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:eat"))])),
        ("s:ga", "core:create_account", Value::map([("id", s("acct:g")), ("owner", s("person:a"))])),
    ] {
        assert_eq!(w.submit_command(&cmd(cid, ty, p)).unwrap().status, Status::Queued, "{cid}");
    }
    w.step().unwrap();
    assert_eq!(pantry(&w), 99, "the reference module chose the forage for the unleased forager");
    w
}

fn pantry(w: &World) -> i64 {
    w.state().accounts["account:pantry"].balance("example:food")
}

fn for_forager(id: &str, issuer: &str, epoch: Option<u64>, q: i64) -> Intent {
    let mut i = as_actor(id, issuer, "person:a", epoch, q);
    i.actor_ref = Some("person:a".into());
    i
}

/// BA-CAR-001 ED-AT-30 ("Checkpoint continuity: rules, pending operations, windows, and receipts restore and replay
/// consistently") with ED-AT-24 across a save and load; Addendum 01 E12.3: the checkpoint envelope carries the
/// "decision authority epochs". A checkpoint exported while a decision lease is held carries each lease's scope,
/// holder, epoch and active flag, and the restored world rebuilds them: a command for the leased actor from another
/// issuer with no epoch is refused `NOT_AUTHORISED`, an epoch a later transfer revokes is refused at its commit, the
/// reference module stands down for the actor, and the original and restored worlds reach the same state and journal
/// hashes after the same inputs. A version-2 checkpoint, written before the envelope had leases, restores with none.
#[test]
fn ed_at30_a_restored_checkpoint_keeps_the_decision_leases_their_fence_and_the_stood_down_module() {
    let mut w = leased_forager_world("lease_cp");
    let lease = w.register_decision_provider("person:a", "host:view").unwrap();
    w.step().unwrap();
    assert_eq!(pantry(&w), 99, "the reference module stands down for the leased forager");
    // Admitted under the holder's epoch for tick 5, before the save.
    assert_eq!(w.submit_command(&at(for_forager("op:late", "host:view", Some(lease.epoch), 3), 5)).unwrap().status, Status::Queued);
    let cp = w.export_checkpoint();
    let leases = cp.get("decision_leases").and_then(Value::as_list).expect("the envelope carries the decision leases");
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].get("scope"), Some(&s("person:a")));
    assert_eq!(leases[0].get("holder"), Some(&s("host:view")));
    assert_eq!(leases[0].get("epoch").and_then(Value::as_int), Some(lease.epoch as i64));
    assert_eq!(leases[0].get("active").and_then(Value::as_bool), Some(true));

    let mut r = World::restore(w.config().clone(), w.content().clone(), &cp).unwrap();
    for world in [&mut w, &mut r] {
        // Another issuer with no epoch: refused, nothing queued.
        let refused = world.submit_command(&for_forager("op:host", "host", None, 5)).unwrap();
        assert_eq!((refused.status, refused.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "{}", refused.message);
        // A transfer revokes the epoch op:late was admitted under; it is refused at its commit.
        let moved = world.transfer_decision_authority("person:a", "host:other").unwrap();
        assert_eq!(moved.epoch, lease.epoch + 1, "the epoch continues from the saved one");
        world.advance_to(6, None).unwrap();
        let late = world.command_status("op:late").unwrap();
        assert_eq!((late.status, late.code), (Status::Failed, Some(ErrorCode::NotAuthorised)), "{}", late.message);
        assert_eq!(world.state().accounts["acct:g"].balance("example:food"), 0, "no stale epoch committed");
        assert_eq!(pantry(world), 99, "the reference module stood down at every tick");
    }
    assert_eq!((r.state_hash(), r.journal_hash()), (w.state_hash(), w.journal_hash()), "the original and restored worlds agree");

    // A version-2 checkpoint has no leases: it migrates to none, and the restored world fences nobody.
    let mut old = cp.as_map().unwrap().clone();
    old.remove("decision_leases");
    old.remove("checksum");
    old.insert("format_version".into(), Value::Int(2));
    let sum = json::hash(&Value::Map(old.clone().into()));
    old.insert("checksum".into(), sum.into());
    let mut legacy = World::restore(w.config().clone(), w.content().clone(), &Value::Map(old.into())).unwrap();
    assert_eq!(legacy.submit_command(&for_forager("op:free", "host", None, 1)).unwrap().status, Status::Queued);
}

fn reg_cmd(id: &str, scope: &str, provider: &str, operations: Option<&[&str]>) -> Intent {
    let mut m = BTreeMap::new();
    m.insert("scope".into(), s(scope));
    m.insert("provider".into(), s(provider));
    if let Some(ops) = operations {
        m.insert("operations".into(), Value::List(ops.iter().map(|o| s(o)).collect()));
    }
    cmd(id, nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::Map(m.into()))
}

fn rev_cmd(id: &str, scope: &str, provider: &str, operations: Option<&[&str]>) -> Intent {
    let mut m = BTreeMap::new();
    m.insert("scope".into(), s(scope));
    m.insert("provider".into(), s(provider));
    if let Some(ops) = operations {
        m.insert("operations".into(), Value::List(ops.iter().map(|o| s(o)).collect()));
    }
    cmd(id, nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, Value::Map(m.into()))
}

fn action_as(id: &str, issuer: &str, actor: &str, action: &str, epoch: Option<u64>, params: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: issuer.into(),
        actor_ref: Some(actor.into()),
        action_type: action.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: epoch,
        parameters: params,
    }
}

/// BA-CAR-001 OM-04.T1, SYS-05, NX-01.T2; EDICT Addendum 01 ED-A020 ("Register one active decision authority per
/// entity or collective and declared decision scope ... Reject overlapping scopes unless an explicit partition
/// establishes disjoint authority"), E12.3 ("decision authority epochs"); NEXUS 7, 9, I-14.
/// Exercises `core:register_decision_provider {scope, provider, operations?}` and `core:revoke_decision_provider`
/// through `World::submit_command` (admission) and `execute` (commit boundary), plus procedure boundary fencing,
/// checkpoint export/restore, recorded-checkpoint reconstruction, suffix-log replay across same-epoch revocation,
/// and isolated branches.
#[test]
fn ed_a020_scoped_decision_leases_fence_admission_commit_revocation_and_checkpoint() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    for action in [
        r#"{"id":"example:hang","command":"core:emit",
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"hanged","value":{"event_field":"actor_id"}}}]}"#,
        r#"{"id":"example:proclaim","command":"core:emit",
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"proclaimed","value":{"event_field":"actor_id"}}}]}"#,
        r#"{"id":"example:fresh","command":"core:emit",
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"freshed","value":{"event_field":"actor_id"}}}]}"#,
    ] {
        c.add_action(&json::parse(action).unwrap()).unwrap();
    }
    c.add_procedure(&json::parse(r#"{"id":"example:turn","selection":"sequential","order":"fifo","steps":[{"id":"act","operations":[{"action":"example:fresh"}]}]}"#).unwrap()).unwrap();

    // Minimal profile refuses both society lease commands with MISSING_CAPABILITY.
    let mut min_cfg = WorldConfig::new("minimal_leases", 1);
    min_cfg.profile = DomainProfile::Minimal;
    let mut min_w = World::create(min_cfg, Content::new()).unwrap();
    let mr = min_w.submit_command(&reg_cmd("m:reg", "person:a", "agency:1", Some(&["example:hang"]))).unwrap();
    assert_eq!((mr.status, mr.code), (Status::Rejected, Some(ErrorCode::MissingCapability)));
    let mv = min_w.submit_command(&rev_cmd("m:rev", "person:a", "agency:1", Some(&["example:hang"]))).unwrap();
    assert_eq!((mv.status, mv.code), (Status::Rejected, Some(ErrorCode::MissingCapability)));

    let mut w = World::create(WorldConfig::new("scoped_fence", 7), c).unwrap();
    for (cid, ty, p) in [
        ("s:a", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("s:solo", "core:create_individual", Value::map([("id", s("person:solo")), ("display_name", s("Solo"))])),
        ("s:acc_a", "core:create_account", Value::map([("id", s("acct:a")), ("owner", s("person:a"))])),
        ("s:acc_s", "core:create_account", Value::map([("id", s("acct:solo")), ("owner", s("person:solo"))])),
        ("s:t1", "core:create_entity", Value::map([("id", s("target:1")), ("type", s("site"))])),
        ("s:t2", "core:create_entity", Value::map([("id", s("target:2")), ("type", s("site"))])),
        ("s:inst", "core:create_institution", Value::map([("id", s("inst:council")), ("name", s("Council"))])),
    ] {
        assert_eq!(w.submit_command(&cmd(cid, ty, p)).unwrap().status, Status::Queued);
    }
    w.step().unwrap();

    // 1. Whole-actor registration, idempotent authority_revision, and conflict rejection.
    let r_whole = w.submit_command(&reg_cmd("reg:whole:1", "person:a", "agency:1", None)).unwrap();
    assert_eq!((r_whole.status, r_whole.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let r_whole_again = w.submit_command(&reg_cmd("reg:whole:2", "person:a", "agency:1", None)).unwrap();
    assert_eq!((r_whole_again.status, r_whole_again.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")), "idempotent registration still returns the current epoch");
    let r_rival = w.submit_command(&reg_cmd("reg:whole:rival", "person:a", "host:rival", None)).unwrap();
    assert_eq!((r_rival.status, r_rival.code), (Status::Rejected, Some(ErrorCode::DuplicateConflict)));

    // 2. Malformed `operations` and unknown scopes are refused with nothing mutated.
    for (id, ops_val) in [
        ("bad:empty", Value::List(vec![])),
        ("bad:empty_str", Value::List(vec![s("")])),
        ("bad:int", Value::List(vec![Value::Int(42)])),
        ("bad:sep", Value::List(vec![s("bad#op")])),
        ("bad:str", s("example:hang")),
    ] {
        let intent = cmd(id, nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:a")), ("provider", s("sess:narrative")), ("operations", ops_val)]));
        let r = w.submit_command(&intent).unwrap();
        assert_eq!((r.status, r.code), (Status::Rejected, Some(ErrorCode::InvalidSchema)), "{id}");
    }
    let r_nobody = w.submit_command(&reg_cmd("bad:nobody", "person:nobody", "sess:narrative", Some(&["example:hang"]))).unwrap();
    assert_eq!((r_nobody.status, r_nobody.code), (Status::Rejected, Some(ErrorCode::UnknownReference)));

    // 3. Disjoint operation partition coexists with whole-actor lease.
    let r_part = w.submit_command(&reg_cmd("reg:part:1", "person:a", "sess:narrative", Some(&["example:hang", "example:proclaim"]))).unwrap();
    assert_eq!((r_part.status, r_part.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    assert_eq!(r_part.details.get("epochs"), Some(&Value::map([("example:hang", 1.into()), ("example:proclaim", 1.into())])));
    // Idempotent partitioned re-registration keeps epoch 1.
    let r_part_again = w.submit_command(&reg_cmd("reg:part:2", "person:a", "sess:narrative", Some(&["example:hang"]))).unwrap();
    assert_eq!((r_part_again.status, r_part_again.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    // Conflicting multi-op registration is all-or-nothing: neither example:fresh nor example:hang changes.
    let r_conflict = w.submit_command(&reg_cmd("reg:part:conflict", "person:a", "host:rival", Some(&["example:fresh", "example:hang"]))).unwrap();
    assert_eq!((r_conflict.status, r_conflict.code), (Status::Rejected, Some(ErrorCode::DuplicateConflict)));
    // Verify example:fresh was NOT registered by the failed call: agency:1 still holds it via whole-actor lease.
    assert_eq!(
        w.submit_command(&action_as("op:fresh_by_ag", "agency:1", "person:a", "example:fresh", Some(1), Value::map([("target", s("target:1"))]))).unwrap().status,
        Status::Queued
    );

    // 4. Fence at admission: partition holder commits partitioned op only; whole-actor holder commits other ops only.
    assert_eq!(
        w.submit_command(&action_as("op:hang_ok", "sess:narrative", "person:a", "example:hang", Some(1), Value::map([("target", s("target:1"))]))).unwrap().status,
        Status::Queued
    );
    let rej_nar_other = w.submit_command(&action_as("op:nar_prod", "sess:narrative", "person:a", "core:produce", Some(1), Value::map([("account", s("acct:a")), ("resource", s("example:food")), ("quantity", 3.into())]))).unwrap();
    assert_eq!((rej_nar_other.status, rej_nar_other.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "partition holder cannot run unpartitioned op");
    let rej_ag_hang = w.submit_command(&action_as("op:ag_hang", "agency:1", "person:a", "example:hang", Some(1), Value::map([("target", s("target:2"))]))).unwrap();
    assert_eq!((rej_ag_hang.status, rej_ag_hang.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "whole-actor holder cannot run partitioned op");
    let rej_ag_hang_no_ep = w.submit_command(&action_as("op:ag_hang_ne", "agency:1", "person:a", "example:hang", None, Value::map([("target", s("target:2"))]))).unwrap();
    assert_eq!((rej_ag_hang_no_ep.status, rej_ag_hang_no_ep.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));
    let rej_rogue_hang = w.submit_command(&action_as("op:rogue_hang", "rogue", "person:a", "example:hang", None, Value::map([("target", s("target:2"))]))).unwrap();
    assert_eq!((rej_rogue_hang.status, rej_rogue_hang.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));
    let rej_wrong_ep = w.submit_command(&action_as("op:wrong_ep", "sess:narrative", "person:a", "example:hang", Some(2), Value::map([("target", s("target:2"))]))).unwrap();
    assert_eq!((rej_wrong_ep.status, rej_wrong_ep.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));
    assert_eq!(
        w.submit_command(&action_as("op:ag_prod", "agency:1", "person:a", "core:produce", Some(1), Value::map([("account", s("acct:a")), ("resource", s("example:food")), ("quantity", 4.into())]))).unwrap().status,
        Status::Queued
    );
    w.step().unwrap();
    assert_eq!(w.command_status("op:hang_ok").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("op:ag_prod").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("op:fresh_by_ag").unwrap().status, Status::Completed);
    assert_eq!(w.state().entities["target:1"].attrs.get("hanged"), Some(&s("person:a")));
    assert_eq!(w.state().entities["target:2"].attrs.get("hanged"), None);
    assert_eq!(w.state().accounts["acct:a"].balance("example:food"), 4);

    // 5. Revocation error paths and commit-boundary fencing (I-14).
    // Queue op:late_hang for tick 5 under epoch 1 before revoking.
    assert_eq!(
        w.submit_command(&at(action_as("op:late_hang", "sess:narrative", "person:a", "example:hang", Some(1), Value::map([("target", s("target:2"))])), 5)).unwrap().status,
        Status::Queued
    );
    // Wrong holder cannot revoke; all-or-nothing revoke leaves active partition untouched if another op is missing.
    let r_wrong = w.submit_command(&rev_cmd("rev:wrong", "person:a", "host:rival", Some(&["example:hang"]))).unwrap();
    assert_eq!((r_wrong.status, r_wrong.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));
    let r_partial = w.submit_command(&rev_cmd("rev:partial", "person:a", "sess:narrative", Some(&["example:hang", "example:no_such_lease"]))).unwrap();
    assert_eq!((r_partial.status, r_partial.code), (Status::Rejected, Some(ErrorCode::UnknownReference)));
    // Record checkpoint BEFORE revocation, then revoke and test commit-boundary refusal and history/replay.
    w.step().unwrap(); // tick 3
    let cp_before_rev = w.record_checkpoint();
    assert_eq!(w.submit_command(&rev_cmd("rev:ok", "person:a", "sess:narrative", Some(&["example:hang"]))).unwrap().status, Status::Completed);
    let r_again = w.submit_command(&rev_cmd("rev:again", "person:a", "sess:narrative", Some(&["example:hang"]))).unwrap();
    assert_eq!((r_again.status, r_again.code), (Status::Rejected, Some(ErrorCode::InvalidTransition)));
    w.advance_to(5, None).unwrap();
    let late = w.command_status("op:late_hang").unwrap();
    assert_eq!((late.status, late.code), (Status::Failed, Some(ErrorCode::NotAuthorised)), "revoked partition refused at commit boundary: {}", late.message);
    assert_eq!(w.state().entities["target:2"].attrs.get("hanged"), None, "revoked partition committed nothing");

    // Operation returned to whole-actor authority: agency:1 can now commit example:hang at epoch 1.
    assert_eq!(
        w.submit_command(&action_as("op:ag_reclaimed", "agency:1", "person:a", "example:hang", Some(1), Value::map([("target", s("target:2"))]))).unwrap().status,
        Status::Queued
    );
    w.step().unwrap(); // tick 6
    assert_eq!(w.command_status("op:ag_reclaimed").unwrap().status, Status::Completed);
    assert_eq!(w.state().entities["target:2"].attrs.get("hanged"), Some(&s("person:a")));

    // Re-grant bumps partition epoch strictly to 2; mixed-epoch multi-op omits authority_revision and lists details.epochs.
    let r_mixed = w.submit_command(&reg_cmd("reg:mixed", "person:a", "sess:narrative", Some(&["example:hang", "example:fresh"]))).unwrap();
    assert_eq!((r_mixed.status, r_mixed.authority_revision), (Status::Completed, None));
    assert_eq!(r_mixed.details.get("epochs"), Some(&Value::map([("example:hang", 2.into()), ("example:fresh", 1.into())])));
    assert_eq!(
        w.submit_command(&action_as("op:stale_e1", "sess:narrative", "person:a", "example:hang", Some(1), Value::map([("target", s("target:2"))]))).unwrap().code,
        Some(ErrorCode::NotAuthorised)
    );
    assert_eq!(
        w.submit_command(&action_as("op:new_e2", "sess:narrative", "person:a", "example:hang", Some(2), Value::map([("target", s("target:2"))]))).unwrap().status,
        Status::Queued
    );
    w.step().unwrap(); // tick 7
    assert_eq!(w.command_status("op:new_e2").unwrap().status, Status::Completed);

    // 6. Solo scoped lease (no whole-actor lease on person:solo): fences only its operation, supports scoped transfer
    // at a safe boundary (refusing queued old epoch at commit), and revoked solo still fences stale epoch.
    let solo_l1 = w.register_decision_provider_scoped("person:solo", "example:hang", "exec:a").unwrap();
    assert_eq!((solo_l1.base_scope(), solo_l1.partition(), solo_l1.epoch), ("person:solo", Some("example:hang"), 1));
    assert!(w.validate_decision_epoch_scoped("person:solo", "example:hang", "exec:a", 1).is_ok());
    assert_eq!(
        w.submit_command(&action_as("op:solo_rogue", "rogue", "person:solo", "example:hang", None, Value::map([("target", s("target:1"))]))).unwrap().code,
        Some(ErrorCode::NotAuthorised)
    );
    assert_eq!(
        w.submit_command(&action_as("op:solo_free_prod", "host", "person:solo", "core:produce", None, Value::map([("account", s("acct:solo")), ("resource", s("example:food")), ("quantity", 2.into())]))).unwrap().status,
        Status::Queued,
        "unpartitioned op on an actor with no whole-actor lease is not fenced"
    );
    // Queue an exec:a command for tick 8, then transfer the scoped partition to exec:b (epoch 2) before tick 8 commits.
    assert_eq!(
        w.submit_command(&at(action_as("op:solo_pre_xfer", "exec:a", "person:solo", "example:hang", Some(1), Value::map([("target", s("target:1"))])), 8)).unwrap().status,
        Status::Queued
    );
    let solo_l2 = w.transfer_decision_authority_scoped("person:solo", "example:hang", "exec:b").unwrap();
    assert_eq!((solo_l2.holder.as_str(), solo_l2.epoch), ("exec:b", 2));
    assert_eq!(w.validate_decision_epoch_scoped("person:solo", "example:hang", "exec:a", 1).unwrap_err().code, ErrorCode::NotAuthorised);
    assert_eq!(
        w.submit_command(&at(action_as("op:solo_post_xfer", "exec:b", "person:solo", "example:hang", Some(2), Value::map([("target", s("target:1"))])), 8)).unwrap().status,
        Status::Queued
    );
    w.step().unwrap(); // tick 8
    let live8_frontier_hash = w.state_hash();
    assert_eq!((w.command_status("op:solo_pre_xfer").unwrap().status, w.command_status("op:solo_pre_xfer").unwrap().code), (Status::Failed, Some(ErrorCode::NotAuthorised)));
    assert_eq!(w.command_status("op:solo_post_xfer").unwrap().status, Status::Completed);
    assert_eq!(w.state().accounts["acct:solo"].balance("example:food"), 2);
    // Revoke the solo scoped partition: stale epoch 2 is refused.
    assert_eq!(w.submit_command(&rev_cmd("rev:solo", "person:solo", "exec:b", Some(&["example:hang"]))).unwrap().status, Status::Completed);
    assert_eq!(
        w.submit_command(&action_as("op:solo_stale", "exec:b", "person:solo", "example:hang", Some(2), Value::map([("target", s("target:1"))]))).unwrap().code,
        Some(ErrorCode::NotAuthorised),
        "revoked solo partition still fences stale epoch"
    );

    // 7. Procedure boundary fence uses `effective`: partitioned `core:pass_window` admits partition holder and refuses whole-actor holder.
    let win_open = cmd("w:open", "core:open_window", Value::map([("id", s("win:1")), ("procedure", s("example:turn")), ("actors", Value::List(vec![s("person:a")]))]));
    w.resolve_boundary(&[win_open], None).unwrap();
    let r_win = w.submit_command(&reg_cmd("reg:win", "person:a", "exec:win", Some(&["core:pass_window"]))).unwrap();
    assert_eq!(r_win.authority_revision.as_deref(), Some("epoch:1"));
    let pass_ag = action_as("w:pass_ag", "agency:1", "person:a", "core:pass_window", Some(1), Value::map([("window", s("win:1")), ("actor", s("person:a"))]));
    let brej = w.resolve_boundary(&[pass_ag], None).unwrap();
    assert_eq!((brej.receipts[0].status, brej.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "boundary fence checks active partition: {}", brej.receipts[0].message);
    assert!(brej.events.is_empty());
    let pass_ok = action_as("w:pass_ok", "exec:win", "person:a", "core:pass_window", Some(1), Value::map([("window", s("win:1")), ("actor", s("person:a"))]));
    let bres = w.resolve_boundary(&[pass_ok], None).unwrap();
    assert_eq!(bres.receipts[0].status, Status::Completed);

    // 8. Replay from checkpoint taken BEFORE revocation (same-epoch active=false entry in suffix log) & query_at_frontier.
    w.step().unwrap(); // tick 9 seals the post-tick-8 revocations and boundary work into frontier 9
    let live9_hash = w.state_hash();
    let live9_jhash = w.journal_hash();
    let replayed = World::replay_from(w.config().clone(), w.content().clone(), &cp_before_rev, &w.command_log_after(3), 9).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (live9_hash.clone(), live9_jhash.clone()), "replay_from reproduces same-epoch revocation and post-revocation commits");
    assert_eq!(replayed.command_status("op:late_hang").unwrap().code, Some(ErrorCode::NotAuthorised));
    let obs = nexus::Observer::unrestricted("t");
    let q = Value::map([("kind", s("balance")), ("account", s("acct:a")), ("resource", s("example:food"))]);
    assert_eq!(w.query_at_frontier(5, &q, &obs).unwrap().page.items[0].get("balance").and_then(Value::as_int), Some(4));
    assert_eq!(w.query_at_frontier(8, &q, &obs).unwrap().state_hash, live8_frontier_hash);
    assert_eq!(w.query_at_frontier(9, &q, &obs).unwrap().state_hash, live9_hash);

    // 9. Checkpoint export (format 4) & restore & branch preserve active and revoked scoped leases.
    let cp = w.export_checkpoint();
    assert_eq!(cp.get("format_version").and_then(Value::as_int), Some(4));
    let leases = cp.get("decision_leases").and_then(Value::as_list).unwrap();
    assert!(leases.iter().any(|l| l.get("scope") == Some(&s("person:a")) && l.get("active") == Some(&true.into())));
    assert!(leases.iter().any(|l| l.get("scope") == Some(&s("person:a#example:hang")) && l.get("epoch") == Some(&2.into()) && l.get("active") == Some(&true.into())));
    assert!(leases.iter().any(|l| l.get("scope") == Some(&s("person:solo#example:hang")) && l.get("epoch") == Some(&2.into()) && l.get("active") == Some(&false.into())));

    let mut restored = World::restore(w.config().clone(), w.content().clone(), &cp).unwrap();
    let mut branch = w.create_branch(BranchSource::Current, BranchPolicy::default()).unwrap();
    for target in [&mut w, &mut restored, branch.world_mut()] {
        assert_eq!(
            target.submit_command(&action_as("op:post_cp_stale", "sess:narrative", "person:a", "example:hang", Some(1), Value::map([("target", s("target:1"))]))).unwrap().code,
            Some(ErrorCode::NotAuthorised)
        );
        assert_eq!(
            target.submit_command(&action_as("op:post_cp_ok", "sess:narrative", "person:a", "example:hang", Some(2), Value::map([("target", s("target:1"))]))).unwrap().status,
            Status::Queued
        );
        assert_eq!(
            target.submit_command(&action_as("op:post_cp_solo_stale", "exec:b", "person:solo", "example:hang", Some(2), Value::map([("target", s("target:1"))]))).unwrap().code,
            Some(ErrorCode::NotAuthorised)
        );
        target.step().unwrap();
    }
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()));

    // 10. Whole-actor revocation (command and Rust API) and scoped Rust revoke refuse stale epochs.
    let rev_whole = w.submit_command(&rev_cmd("rev:whole_a", "person:a", "agency:1", None)).unwrap();
    assert_eq!(rev_whole.status, Status::Completed);
    assert_eq!(
        w.submit_command(&action_as("op:whole_stale", "agency:1", "person:a", "core:produce", Some(1), Value::map([("account", s("acct:a")), ("resource", s("example:food")), ("quantity", 1.into())]))).unwrap().code,
        Some(ErrorCode::NotAuthorised),
        "revoked whole-actor lease fences stale epoch"
    );
    let rev_part = w.revoke_decision_provider_scoped("person:a", "example:hang").unwrap();
    assert!(!rev_part.active);
    let whole2 = w.register_decision_provider("person:solo", "agency:2").unwrap();
    let rev_solo_whole = w.revoke_decision_provider("person:solo").unwrap();
    assert_eq!((rev_solo_whole.epoch, rev_solo_whole.active), (whole2.epoch, false));
    // Collective (institution) scope is also accepted by ED-A020.
    let inst_reg = w.submit_command(&reg_cmd("reg:inst", "inst:council", "collective:decider", Some(&["example:proclaim"]))).unwrap();
    assert_eq!((inst_reg.status, inst_reg.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    assert_eq!(w.submit_command(&rev_cmd("rev:inst", "inst:council", "collective:decider", Some(&["example:proclaim"]))).unwrap().status, Status::Completed);
}

/// ED-A020 + ED-02: the reference decision module stands down completely for an actor whose whole scope another
/// authority holds, and for a scoped lease stands down ONLY for the operations in that scope while still choosing
/// other eligible actions; sparse time advancement matches tick-by-tick when all eligible actions are leased.
#[test]
fn ed_a020_reference_decision_module_stands_down_only_for_leased_operations_and_sparse_advancement_matches() {
    let make_world = |sparse: bool| {
        let mut c = Content::new();
        c.add_resource("example:food").unwrap();
        c.add_resource("example:wood").unwrap();
        c.add_action(
            &json::parse(
                r#"{"id": "example:forage", "command": "core:emit",
                    "precondition": {"op": "ge", "args": [{"balance": {"account": "account:pantry", "resource": "example:food"}}, 1]},
                    "goal_contribution": 20,
                    "effects": [{"type": "core:consume", "args": {"account": "account:pantry", "resource": "example:food", "quantity": 1}}]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        c.add_action(
            &json::parse(
                r#"{"id": "example:gather", "command": "core:emit",
                    "goal_contribution": 10,
                    "effects": [{"type": "core:produce", "args": {"account": "account:shed", "resource": "example:wood", "quantity": 1}}]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let mut cfg = WorldConfig::new("scoped_ref_mod", 9);
        cfg.sparse_advancement = sparse;
        let mut w = World::create(cfg, c).unwrap();
        for (cid, ty, p) in [
            ("s:e1", "core:create_entity", Value::map([("id", s("store:pantry")), ("type", s("store"))])),
            ("s:a1", "core:create_account", Value::map([("id", s("account:pantry")), ("owner", s("store:pantry"))])),
            ("s:p1", "core:produce", Value::map([("account", s("account:pantry")), ("resource", s("example:food")), ("quantity", 100.into())])),
            ("s:e2", "core:create_entity", Value::map([("id", s("store:shed")), ("type", s("store"))])),
            ("s:a2", "core:create_account", Value::map([("id", s("account:shed")), ("owner", s("store:shed"))])),
            ("s:i1", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
            ("s:i2", "core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
            ("s:g1", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:work"))])),
            ("s:g2", "core:set_goal", Value::map([("individual", s("person:b")), ("name", s("example:work"))])),
        ] {
            w.submit_command(&cmd(cid, ty, p)).unwrap();
        }
        w
    };
    let shed = |w: &World| w.state().accounts["account:shed"].balance("example:wood");

    let mut w = make_world(false);
    // Tick 1 (unleased): both actors choose the higher-scoring example:forage (score 20 > 10).
    w.step().unwrap();
    assert_eq!((pantry(&w), shed(&w)), (98, 0));

    // Scoped lease on (person:a, example:forage) only: person:a stands down for forage and picks gather; person:b still forages.
    w.submit_command(&reg_cmd("reg:forage", "person:a", "host:exec", Some(&["example:forage"]))).unwrap();
    w.step().unwrap();
    assert_eq!((pantry(&w), shed(&w)), (97, 1), "person:a gathered while person:b foraged");

    // Revoking (person:a, example:forage) lets the reference module choose forage for person:a again.
    w.submit_command(&rev_cmd("rev:forage", "person:a", "host:exec", Some(&["example:forage"]))).unwrap();
    w.step().unwrap();
    assert_eq!((pantry(&w), shed(&w)), (95, 1), "both foraged again after revocation");

    // Sparse advancement vs tick-by-tick when person:a has BOTH eligible actions leased by scoped partitions and
    // person:b has a whole-actor lease: zero actions fire and sparse advancement crosses the idle ticks.
    let mut sparse_w = make_world(true);
    let mut dense_w = make_world(false);
    for world in [&mut sparse_w, &mut dense_w] {
        world.step().unwrap(); // tick 1 creates entities/goals and runs both actors once
        world.submit_command(&reg_cmd("r:a_ops", "person:a", "host:exec", Some(&["example:forage", "example:gather"]))).unwrap();
        world.submit_command(&reg_cmd("r:b_all", "person:b", "agency:1", None)).unwrap();
    }
    let s_adv = sparse_w.advance_to(11, None).unwrap();
    let d_adv = dense_w.advance_to(11, None).unwrap();
    assert_eq!((s_adv.steps, d_adv.steps), (10, 10));
    assert!(s_adv.executed < d_adv.executed, "sparse advancement crosses idle ticks when every eligible action is leased: sparse={} dense={}", s_adv.executed, d_adv.executed);
    assert_eq!((pantry(&sparse_w), shed(&sparse_w)), (98, 0), "no reference decision ran for either actor");
    assert_eq!((sparse_w.state_hash(), sparse_w.journal_hash()), (dense_w.state_hash(), dense_w.journal_hash()), "sparse and dense match exactly");
}

/// Criteria:
/// - EDICT Addendum 01 E7.2 / ED-AT-18: "Ineligible actor or operation is rejected without advancing the procedure."
/// - EDICT Addendum 01 E5.2 stage 1: "Validate the command envelope, operation ID, issuer, lease epoch, and schema."
/// - EDICT Addendum 01 ED-A020: "Register one active decision authority per entity or collective and declared decision
///   scope ... Reject overlapping scopes unless an explicit partition establishes disjoint authority."
/// - BA-CAR-001 NX-01.T2: "An unauthorized or rejected intent does not mutate the world. The caller receives a defined outcome."
/// - GEN-04 & GEN-05: checkpoint/restore and replay preserve exact outcomes; rejected requests commit nothing.
#[test]
fn ed_a017_e7_2_boundary_admission_fences_acting_actor_whether_named_by_actor_ref_or_parameter_and_without_epoch() {
    let mut c = Content::new();
    c.add_action(
        &json::parse(
            r#"{"id":"example:fresh","command":"core:emit",
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"freshed","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c.add_procedure(
        &json::parse(r#"{"id":"example:turn","selection":"sequential","order":"fifo","steps":[{"id":"act","operations":[{"action":"example:fresh"}]}]}"#)
            .unwrap(),
    )
    .unwrap();

    let mut w = World::create(WorldConfig::new("boundary_fence", 11), c).unwrap();
    for (cid, ty, p) in [
        ("s:a", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("s:b", "core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
        ("s:t1", "core:create_entity", Value::map([("id", s("target:1")), ("type", s("site"))])),
        ("s:t2", "core:create_entity", Value::map([("id", s("target:2")), ("type", s("site"))])),
    ] {
        w.submit_command(&cmd(cid, ty, p)).unwrap();
    }
    w.step().unwrap();

    // Whole-actor lease on person:a held by agency:1 (epoch 1); partition person:a#core:pass_window held by exec:win (epoch 1).
    let r_whole = w.submit_command(&reg_cmd("reg:whole", "person:a", "agency:1", None)).unwrap();
    assert_eq!((r_whole.status, r_whole.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let r_pass = w.submit_command(&reg_cmd("reg:pass", "person:a", "exec:win", Some(&["core:pass_window"]))).unwrap();
    assert_eq!((r_pass.status, r_pass.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));

    // Open a procedure window for person:a, then save a checkpoint before all boundary checks (GEN-04).
    let open = cmd("w:open", "core:open_window", Value::map([("id", s("win:1")), ("procedure", s("example:turn")), ("actors", Value::List(vec![s("person:a")]))]));
    let open_res = w.resolve_boundary(&[open], None).unwrap();
    assert_eq!(open_res.receipts[0].status, Status::Completed);
    let cp_before = w.export_checkpoint();
    let mut restored = World::restore(w.config().clone(), w.content().clone(), &cp_before).unwrap();

    let boundary_req = |id: &str, issuer: &str, actor_ref: Option<&str>, action: &str, epoch: Option<u64>, params: Value| Intent {
        operation_id: id.into(),
        issuer_id: issuer.into(),
        actor_ref: actor_ref.map(str::to_string),
        action_type: action.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: epoch,
        parameters: params,
    };

    for world in [&mut w, &mut restored] {
        let snap_win = |world: &World| world.state().rec("windows", "win:1").unwrap().clone();
        let win0 = snap_win(world);
        let rev0 = world.state().revision;
        let evs0 = world.events().len();

        // 1. core:pass_window (partitioned to exec:win): agency:1 and rogue must be refused under every naming/epoch combination.
        let pass_params = Value::map([("window", s("win:1")), ("actor", s("person:a"))]);
        for (id, issuer, aref, epoch) in [
            ("p:ag_ref_none", "agency:1", Some("person:a"), None),
            ("p:ag_param_none", "agency:1", None, None),
            ("p:ag_param_999", "agency:1", None, Some(999)),
            ("p:ag_param_1", "agency:1", None, Some(1)),
            ("p:ag_ref_1", "agency:1", Some("person:a"), Some(1)),
            ("p:rogue_ref_none", "rogue", Some("person:a"), None),
            ("p:rogue_param_none", "rogue", None, None),
            ("p:rogue_param_999", "rogue", None, Some(999)),
            ("p:rogue_param_1", "rogue", None, Some(1)),
            ("p:mismatch", "exec:win", Some("person:b"), Some(1)),
        ] {
            let req = boundary_req(id, issuer, aref, "core:pass_window", epoch, pass_params.clone());
            let res = world.resolve_boundary(&[req], None).unwrap();
            assert_eq!((res.receipts[0].status, res.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "case {id}: {}", res.receipts[0].message);
            assert!(res.events.is_empty(), "case {id} committed events");
            assert_eq!(snap_win(world), win0, "case {id} mutated window");
            assert_eq!((world.state().revision, world.events().len()), (rev0, evs0), "case {id} changed revision/journal");
        }
        // Unregistered actor name in core:pass_window is also refused without mutating the window.
        let ghost_pass = boundary_req("p:ghost", "rogue", None, "core:pass_window", None, Value::map([("window", s("win:1")), ("actor", s("person:ghost"))]));
        let gres = world.resolve_boundary(&[ghost_pass], None).unwrap();
        assert_eq!(gres.receipts[0].code, Some(ErrorCode::NotAuthorised));
        assert!(gres.events.is_empty());
        assert_eq!(snap_win(world), win0);

        // 2. core:submit_operation (governed by whole-actor lease agency:1): rogue refused under (a) & (b), agency:1 refused with wrong epoch.
        let sub_params = |op_id: &str, target: &str| {
            Value::map([
                ("id", s(op_id)),
                ("window", s("win:1")),
                ("actor", s("person:a")),
                ("operation", s("example:fresh")),
                ("parameters", Value::map([("target", s(target))])),
            ])
        };
        for (id, issuer, aref, epoch) in [
            ("sub:rogue_ref_none", "rogue", Some("person:a"), None),
            ("sub:rogue_param_none", "rogue", None, None),
            ("sub:rogue_param_999", "rogue", None, Some(999)),
            ("sub:ag_param_999", "agency:1", None, Some(999)),
        ] {
            let req = boundary_req(id, issuer, aref, "core:submit_operation", epoch, sub_params(id, "target:1"));
            let res = world.resolve_boundary(&[req], None).unwrap();
            assert_eq!((res.receipts[0].status, res.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "case {id}: {}", res.receipts[0].message);
            assert!(res.events.is_empty(), "case {id} committed events");
            assert!(world.state().rec("pending_ops", id).is_none(), "case {id} created pending op");
            assert_eq!(snap_win(world), win0);
        }

        // 3. Partition core:submit_operation and core:cancel_operation to exec:win: now agency:1 and rogue are BOTH refused under (a) & (b).
        let r_sub = world.submit_command(&reg_cmd("reg:sub_cancel", "person:a", "exec:win", Some(&["core:submit_operation", "core:cancel_operation"]))).unwrap();
        assert_eq!((r_sub.status, r_sub.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
        for (id, issuer, aref, epoch) in [
            ("psub:ag_ref_none", "agency:1", Some("person:a"), None),
            ("psub:ag_param_none", "agency:1", None, None),
            ("psub:ag_param_999", "agency:1", None, Some(999)),
            ("psub:ag_param_1", "agency:1", None, Some(1)),
            ("psub:rogue_ref_none", "rogue", Some("person:a"), None),
            ("psub:rogue_param_none", "rogue", None, None),
            ("psub:rogue_param_999", "rogue", None, Some(999)),
        ] {
            let req = boundary_req(id, issuer, aref, "core:submit_operation", epoch, sub_params(id, "target:1"));
            let res = world.resolve_boundary(&[req], None).unwrap();
            assert_eq!((res.receipts[0].status, res.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "case {id}: {}", res.receipts[0].message);
            assert!(res.events.is_empty(), "case {id} committed events");
            assert!(world.state().rec("pending_ops", id).is_none(), "case {id} created pending op");
            assert_eq!(snap_win(world), win0);
        }

        // Tick-path submit_command with actor_ref: None and parameters.actor = person:a is also fenced.
        let tick_rogue = boundary_req("tick:pass_rogue", "rogue", None, "core:pass_window", None, pass_params.clone());
        let tick_rej = world.submit_command(&tick_rogue).unwrap();
        assert_eq!((tick_rej.status, tick_rej.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));
        let tick_ag = boundary_req("tick:pass_ag", "agency:1", None, "core:pass_window", None, pass_params.clone());
        let tick_rej2 = world.submit_command(&tick_ag).unwrap();
        assert_eq!((tick_rej2.status, tick_rej2.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)));

        // 4. exec:win at epoch 1 commits core:submit_operation (even with actor_ref: None, naming actor in parameters).
        let sub_ok = boundary_req("op:win_ok", "exec:win", None, "core:submit_operation", Some(1), sub_params("op:win_ok", "target:1"));
        let sres = world.resolve_boundary(&[sub_ok], None).unwrap();
        assert_eq!(sres.receipts[0].status, Status::Completed, "exec:win commits submit_operation: {}", sres.receipts[0].message);
        assert_eq!(world.state().rec("pending_ops", "op:win_ok").and_then(|o| o.get("status")), Some(&s("waiting")));

        // 5. core:cancel_operation with actor_ref: Some("person:a") and epoch: None/stale from agency:1 and rogue is refused.
        for (id, issuer, epoch) in [
            ("can:ag_none", "agency:1", None),
            ("can:ag_1", "agency:1", Some(1)),
            ("can:rogue_none", "rogue", None),
            ("can:rogue_999", "rogue", Some(999)),
        ] {
            let req = boundary_req(id, issuer, Some("person:a"), "core:cancel_operation", epoch, Value::map([("operation", s("op:win_ok"))]));
            let res = world.resolve_boundary(&[req], None).unwrap();
            assert_eq!((res.receipts[0].status, res.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "case {id}: {}", res.receipts[0].message);
            assert!(res.events.is_empty());
            assert_eq!(world.state().rec("pending_ops", "op:win_ok").and_then(|o| o.get("status")), Some(&s("waiting")));
        }

        // 6. Revoke core:submit_operation and partition inner operation example:fresh to exec:fresh: agency:1 and rogue cannot submit example:fresh.
        world.revoke_decision_provider_scoped("person:a", "core:submit_operation").unwrap();
        let r_inner = world.submit_command(&reg_cmd("reg:inner", "person:a", "exec:fresh", Some(&["example:fresh"]))).unwrap();
        assert_eq!((r_inner.status, r_inner.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
        for (id, issuer, aref, epoch) in [
            ("inner:ag_none", "agency:1", Some("person:a"), None),
            ("inner:ag_param", "agency:1", None, None),
            ("inner:rogue_param", "rogue", None, None),
        ] {
            let req = boundary_req(id, issuer, aref, "core:submit_operation", epoch, sub_params(id, "target:2"));
            let res = world.resolve_boundary(&[req], None).unwrap();
            assert_eq!((res.receipts[0].status, res.receipts[0].code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "case {id}: {}", res.receipts[0].message);
            assert!(res.events.is_empty());
        }
        let inner_ok = boundary_req("op:inner_ok", "exec:fresh", None, "core:submit_operation", Some(1), sub_params("op:inner_ok", "target:2"));
        let ires = world.resolve_boundary(&[inner_ok], None).unwrap();
        assert_eq!(ires.receipts[0].status, Status::Completed, "exec:fresh commits inner partitioned op: {}", ires.receipts[0].message);

        // 7. exec:win at epoch 1 passes the window: each pending op resolves in FIFO order, then the window closes.
        for pid in ["p:ok1", "p:ok2", "p:ok3"] {
            let pass_ok = boundary_req(pid, "exec:win", None, "core:pass_window", Some(1), pass_params.clone());
            let bres = world.resolve_boundary(&[pass_ok], None).unwrap();
            assert_eq!(bres.receipts[0].status, Status::Completed, "{pid}: {}", bres.receipts[0].message);
        }
        assert_eq!(world.state().entities["target:1"].attrs.get("freshed"), Some(&s("person:a")));
        assert_eq!(world.state().entities["target:2"].attrs.get("freshed"), Some(&s("person:a")));
        assert_eq!(world.state().rec("windows", "win:1").and_then(|w| w.get("status")), Some(&s("closed")));
        world.check_invariants().unwrap();
    }

    assert_eq!((w.state_hash(), w.journal_hash()), (restored.state_hash(), restored.journal_hash()), "restored checkpoint matches uninterrupted run (GEN-04)");
    let replayed = World::replay(w.config().clone(), w.content().clone(), w.command_log(), w.tick()).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()), "full replay matches live run");
}

/// Criteria:
/// - EDICT §21.1: "Validate the issuer against the host's configured authority. Reject commands with invalid schemas,
///   unknown types, expired effective ticks, or incompatible revisions."
/// - EDICT Addendum 01 E5.2 stage 1: "Validate the command envelope, operation ID, issuer, lease epoch, and schema."
/// - BA-CAR-001 NX-01.T2: "An unauthorized or rejected intent does not mutate the world. The caller receives a defined outcome."
/// - GEN-04 & GEN-05: rejected commands mutate no lease; checkpoint/restore and replay match uninterrupted execution.
#[test]
fn nx01_t2_decision_provider_commands_enforce_authorised_issuers_schema_version_and_expected_revision() {
    let mut c = Content::new();
    c.add_action(
        &json::parse(
            r#"{"id":"example:hang","command":"core:emit",
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"hanged","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c.add_action(
        &json::parse(
            r#"{"id":"example:proclaim","command":"core:emit",
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"proclaimed","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();

    let mut cfg = WorldConfig::new("lease_auth_check", 17);
    cfg.authorised_issuers.insert("host:trusted".into());
    cfg.authorised_issuers.insert("agency:1".into());
    cfg.authorised_issuers.insert("exec:1".into());
    let mut w = World::create(cfg.clone(), c.clone()).unwrap();

    let trusted = |id: &str, ty: &str, p: Value| Intent {
        operation_id: id.into(),
        issuer_id: "host:trusted".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    };
    for (cid, ty, p) in [
        ("s:a", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("s:b", "core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
        ("s:inst", "core:create_institution", Value::map([("id", s("inst:council")), ("name", s("Council"))])),
        ("s:ent", "core:create_entity", Value::map([("id", s("agent:k")), ("type", s("agent"))])),
        ("s:t1", "core:create_entity", Value::map([("id", s("target:1")), ("type", s("site"))])),
    ] {
        assert_eq!(w.submit_command(&trusted(cid, ty, p)).unwrap().status, Status::Queued);
    }
    w.step().unwrap();

    let lease_cmd = |id: &str, issuer: &str, ty: &str, schema_ver: u32, scope: &str, provider: &str, ops: Option<&[&str]>| {
        let mut m = BTreeMap::new();
        m.insert("scope".into(), s(scope));
        m.insert("provider".into(), s(provider));
        if let Some(ops) = ops {
            m.insert("operations".into(), Value::List(ops.iter().map(|o| s(o)).collect()));
        }
        Intent {
            operation_id: id.into(),
            issuer_id: issuer.into(),
            actor_ref: None,
            action_type: ty.into(),
            schema_version: schema_ver,
            effective_tick: None,
            expected_revisions: Default::default(),
            execution_epoch: None,
            parameters: Value::Map(m.into()),
        }
    };

    // Trusted grants whole-actor lease on person:a and partition person:a#example:hang.
    let r1 = w.submit_command(&lease_cmd("reg:whole", "host:trusted", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, 1, "person:a", "agency:1", None)).unwrap();
    assert_eq!((r1.status, r1.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let r2 = w.submit_command(&lease_cmd("reg:part", "host:trusted", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, 1, "person:a", "exec:1", Some(&["example:hang"]))).unwrap();
    assert_eq!((r2.status, r2.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));

    let cp_before = w.export_checkpoint();
    let leases_before = cp_before.get("decision_leases").cloned().unwrap();
    let mut restored = World::restore(cfg.clone(), c.clone(), &cp_before).unwrap();

    for world in [&mut w, &mut restored] {
        // 1. Unauthorized issuer ("host:rogue") cannot register (unleased actor, unpartitioned op, collective, generic entity, unregistered name) or revoke active leases (even naming real holder).
        for (id, ty, scope, prov, ops) in [
            ("rogue:reg_b", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "person:b", "rogue:p", None),
            ("rogue:reg_op", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "person:a", "rogue:p", Some(&["example:proclaim"][..])),
            ("rogue:reg_inst", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "inst:council", "rogue:p", None),
            ("rogue:reg_ent", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "agent:k", "rogue:p", None),
            ("rogue:reg_ghost", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "person:ghost", "rogue:p", None),
            ("rogue:rev_whole", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, "person:a", "agency:1", None),
            ("rogue:rev_part", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, "person:a", "exec:1", Some(&["example:hang"][..])),
        ] {
            let intent = lease_cmd(id, "host:rogue", ty, 1, scope, prov, ops);
            let r = world.submit_command(&intent).unwrap();
            assert_eq!((r.status, r.code), (Status::Rejected, Some(ErrorCode::NotAuthorised)), "{id}: {}", r.message);
            assert_eq!(world.command_status(id).unwrap(), r, "{id} rejection receipt is stored");
            assert_eq!(world.export_checkpoint().get("decision_leases").unwrap(), &leases_before, "{id} mutated decision_leases");
        }

        // 2. Incompatible schema_version (99 and 0) from trusted issuer is rejected IncompatibleVersion with leases unchanged.
        for (id, ver, ty, scope, prov, ops) in [
            ("ver:reg_99", 99, nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "person:b", "agency:2", None),
            ("ver:reg_0", 0, nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, "person:a", "exec:2", Some(&["example:proclaim"][..])),
            ("ver:rev_whole_99", 99, nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, "person:a", "agency:1", None),
            ("ver:rev_part_99", 99, nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, "person:a", "exec:1", Some(&["example:hang"][..])),
        ] {
            let intent = lease_cmd(id, "host:trusted", ty, ver, scope, prov, ops);
            let r = world.submit_command(&intent).unwrap();
            assert_eq!((r.status, r.code), (Status::Rejected, Some(ErrorCode::IncompatibleVersion)), "{id}: {}", r.message);
            assert_eq!(world.command_status(id).unwrap(), r);
            assert_eq!(world.export_checkpoint().get("decision_leases").unwrap(), &leases_before, "{id} mutated decision_leases");
        }

        // 3. Stale expected_revisions and mismatched effective_tick are rejected with leases unchanged.
        let mut stale_rev = lease_cmd("stale:reg", "host:trusted", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, 1, "person:b", "agency:2", None);
        stale_rev.expected_revisions.insert(world.instance_id(), "r999".into());
        let r_stale = world.submit_command(&stale_rev).unwrap();
        assert_eq!((r_stale.status, r_stale.code), (Status::Rejected, Some(ErrorCode::RevisionConflict)));

        let mut bad_tick = lease_cmd("tick:rev", "host:trusted", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, 1, "person:a", "exec:1", Some(&["example:hang"]));
        bad_tick.effective_tick = Some(world.tick() + 5);
        let r_tick = world.submit_command(&bad_tick).unwrap();
        assert_eq!((r_tick.status, r_tick.code), (Status::Rejected, Some(ErrorCode::PreconditionFailed)));
        assert_eq!(world.export_checkpoint().get("decision_leases").unwrap(), &leases_before);

        // 4. Both active leases still govern and commit their operations.
        assert_eq!(
            world.submit_command(&action_as("ok:hang", "exec:1", "person:a", "example:hang", Some(1), Value::map([("target", s("target:1"))]))).unwrap().status,
            Status::Queued
        );
        assert_eq!(
            world.submit_command(&action_as("ok:proc", "agency:1", "person:a", "example:proclaim", Some(1), Value::map([("target", s("target:1"))]))).unwrap().status,
            Status::Queued
        );
        world.step().unwrap();
        assert_eq!(world.command_status("ok:hang").unwrap().status, Status::Completed);
        assert_eq!(world.command_status("ok:proc").unwrap().status, Status::Completed);
        assert_eq!(world.state().entities["target:1"].attrs.get("hanged"), Some(&s("person:a")));
        assert_eq!(world.state().entities["target:1"].attrs.get("proclaimed"), Some(&s("person:a")));
        world.check_invariants().unwrap();
    }

    assert_eq!((w.state_hash(), w.journal_hash()), (restored.state_hash(), restored.journal_hash()), "restored run equals uninterrupted run (GEN-04)");
    let replayed = World::replay(cfg, c, w.command_log(), w.tick()).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()), "replay reproduces rejected and accepted lease commands");
}

/// Criteria:
/// - EDICT §21.1, AT-04, AT-05: "Use `command_id` as an idempotency key. Store its canonical payload hash and receipt.
///   Repeated identical submissions shall return the stored receipt. Reject reuse of the ID with a different payload."
/// - EDICT Addendum 01 ED-A023: "An identical retry shall return the recorded receipt without duplicating effects. A
///   conflicting payload shall return `DUPLICATE_CONFLICT`."
/// - NEXUS §9, I-14, BA-CAR-001 NX-01.T2, GEN-04, GEN-05.
#[test]
fn nx01_t2_decision_provider_commands_preserve_idempotency_across_retries_regrants_conflicts_and_checkpoints() {
    let mut c = Content::new();
    c.add_action(
        &json::parse(
            r#"{"id":"example:hang","command":"core:emit",
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"hanged","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c.add_action(
        &json::parse(
            r#"{"id":"example:proclaim","command":"core:emit",
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"proclaimed","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();

    let cfg = WorldConfig::new("lease_idempotency", 23);
    let mut w = World::create(cfg.clone(), c.clone()).unwrap();
    for (cid, ty, p) in [
        ("s:a", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("s:b", "core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
        ("s:t1", "core:create_entity", Value::map([("id", s("target:1")), ("type", s("site"))])),
        ("s:t2", "core:create_entity", Value::map([("id", s("target:2")), ("type", s("site"))])),
    ] {
        w.submit_command(&cmd(cid, ty, p)).unwrap();
    }
    w.step().unwrap();

    // 0. Both commands pass NEXUS's reusable Provider submission conformance check (idempotency, conflict, status).
    let conf_reg = reg_cmd("conf:reg", "person:b", "agency:b", Some(&["example:hang"]));
    nexus::conformance::check_submission_contract(&mut w, nexus::journal::WORLD, &conf_reg).unwrap();
    let conf_rev = rev_cmd("conf:rev", "person:b", "agency:b", Some(&["example:hang"]));
    nexus::conformance::check_submission_contract(&mut w, nexus::journal::WORLD, &conf_rev).unwrap();

    // 1. Register whole-actor lease on person:a and partition person:a#example:hang (epoch 1).
    let reg_whole_1 = reg_cmd("reg:whole:1", "person:a", "agency:1", None);
    let r_w1 = w.submit_command(&reg_whole_1).unwrap();
    assert_eq!((r_w1.status, r_w1.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let log_len_after_w1 = w.command_log().len();
    assert_eq!(w.submit_command(&reg_whole_1).unwrap(), r_w1, "identical whole-actor register retry answers from stored receipt");
    assert_eq!(w.command_log().len(), log_len_after_w1, "identical retry does not log a lease twice");

    let reg_part_1 = reg_cmd("reg:part:1", "person:a", "exec:1", Some(&["example:hang"]));
    let r_p1 = w.submit_command(&reg_part_1).unwrap();
    assert_eq!((r_p1.status, r_p1.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let log_len_after_p1 = w.command_log().len();
    assert_eq!(w.submit_command(&reg_part_1).unwrap(), r_p1);
    assert_eq!(w.command_log().len(), log_len_after_p1, "identical partition register retry does not log twice");

    // 2. (a) Immediate identical retry of core:revoke_decision_provider returns the same Completed receipt and does not log twice.
    let rev_part_1 = rev_cmd("rev:part:1", "person:a", "exec:1", Some(&["example:hang"]));
    let rv1 = w.submit_command(&rev_part_1).unwrap();
    assert_eq!(rv1.status, Status::Completed);
    let log_len_after_rv1 = w.command_log().len();
    let rv1_retry = w.submit_command(&rev_part_1).unwrap();
    assert_eq!(rv1_retry, rv1, "immediate identical retry of revoke returns stored Completed receipt");
    assert_eq!(w.command_status("rev:part:1").unwrap(), rv1);
    assert_eq!(w.command_log().len(), log_len_after_rv1, "identical revoke retry does not log twice");

    // 3. (c) Delayed identical retry of old epoch-1 registration AFTER revocation returns original epoch:1 receipt without granting epoch 2.
    let r_p1_delayed = w.submit_command(&reg_part_1).unwrap();
    assert_eq!(r_p1_delayed, r_p1, "delayed retry of epoch-1 register returns stored epoch:1 receipt");
    assert_eq!(w.command_log().len(), log_len_after_rv1, "delayed register retry logs nothing");
    assert_eq!(
        w.submit_command(&action_as("check:no_e2", "exec:1", "person:a", "example:hang", Some(2), Value::map([("target", s("target:1"))]))).unwrap().code,
        Some(ErrorCode::NotAuthorised),
        "delayed retry of reg:part:1 must NOT have granted epoch 2"
    );

    // 4. Re-grant (person:a, example:hang, exec:1) under a fresh operation_id -> epoch 2.
    let reg_part_2 = reg_cmd("reg:part:2", "person:a", "exec:1", Some(&["example:hang"]));
    let r_p2 = w.submit_command(&reg_part_2).unwrap();
    assert_eq!((r_p2.status, r_p2.authority_revision.as_deref()), (Status::Completed, Some("epoch:2")));

    // 5. (b) Delayed identical retry of old epoch-1 revocation AFTER epoch 2 is granted returns stored receipt and leaves epoch 2 ACTIVE!
    let log_before_delayed_rev = w.command_log().len();
    let rv1_delayed = w.submit_command(&rev_part_1).unwrap();
    assert_eq!(rv1_delayed, rv1, "delayed retry of epoch-1 revoke returns stored receipt");
    assert_eq!(w.command_log().len(), log_before_delayed_rev, "delayed revoke retry logs nothing");
    assert_eq!(
        w.submit_command(&action_as("ok:e2_still_active", "exec:1", "person:a", "example:hang", Some(2), Value::map([("target", s("target:1"))]))).unwrap().status,
        Status::Queued,
        "epoch 2 must remain active after delayed retry of epoch-1 revoke"
    );
    w.step().unwrap();
    assert_eq!(w.command_status("ok:e2_still_active").unwrap().status, Status::Completed);
    assert_eq!(w.state().entities["target:1"].attrs.get("hanged"), Some(&s("person:a")));

    // 6. (d) Reusing either register or revoke operation_id with a different payload returns DuplicateConflict with leases unchanged.
    let leases_snap = w.export_checkpoint().get("decision_leases").cloned().unwrap();
    let log_before_conflict = w.command_log().len();
    let conflict_reg = reg_cmd("reg:part:1", "person:a", "exec:other", Some(&["example:hang"]));
    assert_eq!(w.submit_command(&conflict_reg).unwrap_err().code, ErrorCode::DuplicateConflict);
    let conflict_rev = rev_cmd("rev:part:1", "person:a", "exec:1", Some(&["example:proclaim"]));
    assert_eq!(w.submit_command(&conflict_rev).unwrap_err().code, ErrorCode::DuplicateConflict);
    assert_eq!(w.export_checkpoint().get("decision_leases").unwrap(), &leases_snap);
    assert_eq!(w.command_log().len(), log_before_conflict);

    // 7. Checkpoint & restore preserve lease-command idempotency receipts and leases (GEN-04, ED-AT-30).
    let cp = w.export_checkpoint();
    let mut restored = World::restore(cfg.clone(), c.clone(), &cp).unwrap();
    let mut branch = w.create_branch(BranchSource::Current, BranchPolicy::default()).unwrap();
    for target in [&mut w, &mut restored, branch.world_mut()] {
        assert_eq!(target.submit_command(&rev_part_1).unwrap(), rv1, "post-restore delayed revoke retry returns stored receipt");
        assert_eq!(target.submit_command(&reg_part_1).unwrap(), r_p1, "post-restore delayed register retry returns stored receipt");
        assert_eq!(target.submit_command(&conflict_reg).unwrap_err().code, ErrorCode::DuplicateConflict);
        assert_eq!(target.submit_command(&conflict_rev).unwrap_err().code, ErrorCode::DuplicateConflict);
        assert_eq!(
            target.submit_command(&action_as("ok:post_cp_e2", "exec:1", "person:a", "example:hang", Some(2), Value::map([("target", s("target:2"))]))).unwrap().status,
            Status::Queued,
            "epoch 2 remains active after post-restore retries"
        );
        target.step().unwrap();
        assert_eq!(target.command_status("ok:post_cp_e2").unwrap().status, Status::Completed);
    }
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()));

    // 8. Whole-actor lease transfer keeps active partition intact; revoking partition then hands the operation to the NEW whole-actor holder (epoch 2).
    let cp_pre_xfer = w.record_checkpoint();
    let xfer_tick = w.tick();
    assert_eq!(
        w.submit_command(&at(action_as("op:ag1_late", "agency:1", "person:a", "example:proclaim", Some(1), Value::map([("target", s("target:2"))])), xfer_tick + 2)).unwrap().status,
        Status::Queued
    );
    let moved = w.transfer_decision_authority("person:a", "agency:2").unwrap();
    assert_eq!((moved.holder.as_str(), moved.epoch), ("agency:2", 2));
    // Active partition person:a#example:hang (exec:1, epoch 2) still commits after whole-actor transfer.
    assert_eq!(
        w.submit_command(&at(action_as("op:part_after_whole_xfer", "exec:1", "person:a", "example:hang", Some(2), Value::map([("target", s("target:1"))])), xfer_tick + 2)).unwrap().status,
        Status::Queued
    );
    // New whole-actor holder agency:2 commits unpartitioned op at epoch 2.
    assert_eq!(
        w.submit_command(&at(action_as("op:ag2_ok", "agency:2", "person:a", "example:proclaim", Some(2), Value::map([("target", s("target:2"))])), xfer_tick + 2)).unwrap().status,
        Status::Queued
    );
    w.advance_to(xfer_tick + 2, None).unwrap();
    assert_eq!((w.command_status("op:ag1_late").unwrap().status, w.command_status("op:ag1_late").unwrap().code), (Status::Failed, Some(ErrorCode::NotAuthorised)));
    assert_eq!(w.command_status("op:part_after_whole_xfer").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("op:ag2_ok").unwrap().status, Status::Completed);

    // Revoke the partition now: example:hang falls back to agency:2 (epoch 2), NOT agency:1 (epoch 1).
    let rev_part_2 = rev_cmd("rev:part:2", "person:a", "exec:1", Some(&["example:hang"]));
    assert_eq!(w.submit_command(&rev_part_2).unwrap().status, Status::Completed);
    assert_eq!(
        w.submit_command(&action_as("op:ag1_fallback_stale", "agency:1", "person:a", "example:hang", Some(1), Value::map([("target", s("target:2"))]))).unwrap().code,
        Some(ErrorCode::NotAuthorised)
    );
    assert_eq!(
        w.submit_command(&action_as("op:ag2_fallback_ok", "agency:2", "person:a", "example:hang", Some(2), Value::map([("target", s("target:2"))]))).unwrap().status,
        Status::Queued
    );
    w.step().unwrap();
    assert_eq!(w.command_status("op:ag2_fallback_ok").unwrap().status, Status::Completed);
    w.check_invariants().unwrap();

    // Full replay from genesis and replay_from pre-transfer checkpoint both match live hashes bit-for-bit.
    let full_replay = World::replay(cfg.clone(), c.clone(), w.command_log(), w.tick()).unwrap();
    assert_eq!((full_replay.state_hash(), full_replay.journal_hash()), (w.state_hash(), w.journal_hash()));
    let suffix_replay = World::replay_from(cfg, c, &cp_pre_xfer, &w.command_log_after(xfer_tick), w.tick()).unwrap();
    assert_eq!((suffix_replay.state_hash(), suffix_replay.journal_hash()), (w.state_hash(), w.journal_hash()));
    let obs = nexus::Observer::unrestricted("t");
    let q = Value::map([("kind", s("entity")), ("id", s("target:2"))]);
    assert_eq!(w.query_at_frontier(w.tick(), &q, &obs).unwrap().state_hash, w.state_hash());
}
