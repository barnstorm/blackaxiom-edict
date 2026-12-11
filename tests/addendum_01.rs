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
    let mut p: BTreeMap<String, Value> = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    p.insert("id".into(), s(id));
    let op = format!("activate:{id}");
    w.submit_command(&cmd(&op, "core:activate_rule", Value::Map(p))).unwrap();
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
    let sum = json::hash(&Value::Map(old.clone()));
    old.insert("checksum".into(), sum.into());
    let mut legacy = World::restore(w.config().clone(), w.content().clone(), &Value::Map(old)).unwrap();
    assert_eq!(legacy.submit_command(&for_forager("op:free", "host", None, 1)).unwrap().status, Status::Queued);
}
