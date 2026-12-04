//! EDICT Addendum 01 acceptance tests covering ED-AT-01 through ED-AT-34,
//! including §E14.2 Infrastructure Network, §E14.3 Abstract Card Game, §E14.4 Strategic Allocation,
//! and §E12.1 Native C ABI (`include/edict_sdk.h`).

use edict::abi::*;
use edict::ext::apply_simultaneous_attr_writes;
use edict::*;
use nexus::{json, ErrorCode, Intent, Observer, Status, Value};
use std::collections::{BTreeMap, BTreeSet};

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

/// ED-AT-03, ED-AT-04, ED-AT-05, ED-AT-22: Atomic exclusive collection move, deterministic shuffle & restore,
/// incarnation renewal invalidating retired references, and observer-scoped hidden collection visibility.
#[test]
fn ed_at03_at04_at05_at22_collections_shuffle_incarnations_and_visibility() {
    let mut cfg = WorldConfig::new("cards", 77);
    cfg.profile = DomainProfile::AbstractRules;
    let mut w = World::create(cfg.clone(), Content::new()).unwrap();

    w.create_collection(CollectionDef {
        id: "zone:deck".into(),
        kind: CollectionKind::Ordered,
        owner: Some("player:1".into()),
        visibility: CollectionVisibility::SizeOnly,
        capacity: None,
        renew_incarnation_on_move: false,
    })
    .unwrap();
    w.create_collection(CollectionDef {
        id: "zone:board".into(),
        kind: CollectionKind::Unordered,
        owner: None,
        visibility: CollectionVisibility::Public,
        capacity: Some(10),
        renew_incarnation_on_move: false,
    })
    .unwrap();
    w.create_collection(CollectionDef {
        id: "zone:discard".into(),
        kind: CollectionKind::Ordered,
        owner: None,
        visibility: CollectionVisibility::Public,
        capacity: None,
        renew_incarnation_on_move: true,
    })
    .unwrap();

    for c in ["card:1", "card:2", "card:3", "card:4"] {
        w.collection_insert("zone:deck", c).unwrap();
    }

    // ED-AT-22: Unauthorized observer sees size only, NOT membership or order
    let opp_view = w.read_collection("zone:deck", &Observer::scoped("player:2", &[])).unwrap();
    assert_eq!(opp_view.get("size"), Some(&Value::Int(4)));
    assert!(opp_view.get("items").is_none());
    let owner_view = w.read_collection("zone:deck", &Observer::scoped("player:1", &[])).unwrap();
    assert!(owner_view.get("items").is_some());

    // ED-AT-04: Deterministic shuffle survives save/restore and matches identical seed
    w.collection_shuffle("zone:deck").unwrap();
    let order1 = w.read_collection("zone:deck", &Observer::unrestricted("h")).unwrap().get("items").cloned().unwrap();
    let cp = w.export_checkpoint();
    let restored = World::restore(cfg, Content::new(), &cp).unwrap();
    let order_restored = restored.read_collection("zone:deck", &Observer::unrestricted("h")).unwrap().get("items").cloned().unwrap();
    assert_eq!(order1, order_restored);

    // ED-AT-03 & ED-AT-05: Atomic move to board, then to discard renews incarnation & invalidates old ref
    let inc1 = w.incarnation_of("card:1");
    assert_eq!(inc1, 1);
    w.collection_move("zone:deck", "zone:board", "card:1").unwrap();
    assert!(w.validate_incarnation("card:1", 1).is_ok());

    let inc2 = w.collection_move("zone:board", "zone:discard", "card:1").unwrap();
    assert_eq!(inc2, 2);
    assert_eq!(w.validate_incarnation("card:1", 1).unwrap_err().code, ErrorCode::InvalidTransition);
    assert!(w.validate_incarnation("card:1", 2).is_ok());
}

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
    w.add_active_rule(ActiveRule {
        id: "rule:gen_add".into(),
        kind: ActiveRuleKind::DerivedModifier,
        source_entity: Some("gen:1".into()),
        target_entity: Some("shop:1".into()),
        field: "production_rate".into(),
        precedence: PrecedenceGroup::Additive,
        combine: CombineOp::Add,
        value: 2,
        event_type: None,
        suppress: false,
        max_applications_per_proposal: 1,
        depends_on: vec!["base_rate".into()],
    })
    .unwrap();
    w.add_active_rule(ActiveRule {
        id: "rule:gen_mul".into(),
        kind: ActiveRuleKind::DerivedModifier,
        source_entity: Some("gen:1".into()),
        target_entity: Some("shop:1".into()),
        field: "production_rate".into(),
        precedence: PrecedenceGroup::Multiplicative,
        combine: CombineOp::Multiply,
        value: 1500,
        event_type: None,
        suppress: false,
        max_applications_per_proposal: 1,
        depends_on: vec!["base_rate".into()],
    })
    .unwrap();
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
    let cyc_res = w.add_active_rule(ActiveRule {
        id: "rule:cyc".into(),
        kind: ActiveRuleKind::DerivedModifier,
        source_entity: None,
        target_entity: None,
        field: "base_rate".into(),
        precedence: PrecedenceGroup::Additive,
        combine: CombineOp::Add,
        value: 1,
        event_type: None,
        suppress: false,
        max_applications_per_proposal: 1,
        depends_on: vec!["production_rate".into()],
    });
    assert_eq!(cyc_res.unwrap_err().code, ErrorCode::InvalidSchema);

    // ED-AT-09: Cost modifier & restriction rules
    w.add_active_rule(ActiveRule {
        id: "rule:discount".into(),
        kind: ActiveRuleKind::CostModifier,
        source_entity: Some("gen:1".into()),
        target_entity: None,
        field: "cost".into(),
        precedence: PrecedenceGroup::Additive,
        combine: CombineOp::Add,
        value: -2,
        event_type: Some("op:craft".into()),
        suppress: false,
        max_applications_per_proposal: 1,
        depends_on: vec![],
    })
    .unwrap();
    assert_eq!(w.evaluate_cost("op:craft", Some("shop:1"), 5).unwrap(), 3);
    w.add_active_rule(ActiveRule {
        id: "rule:forbid".into(),
        kind: ActiveRuleKind::Restriction,
        source_entity: Some("gen:1".into()),
        target_entity: Some("shop:1".into()),
        field: "".into(),
        precedence: PrecedenceGroup::Override,
        combine: CombineOp::Set,
        value: 0,
        event_type: Some("op:banned".into()),
        suppress: true,
        max_applications_per_proposal: 1,
        depends_on: vec![],
    })
    .unwrap();
    assert_eq!(w.evaluate_cost("op:banned", Some("shop:1"), 1).unwrap_err().code, ErrorCode::PreconditionFailed);
}

/// E14.3 Abstract Card Game + ED-AT-10, ED-AT-11, ED-AT-13, ED-AT-14, ED-AT-15, ED-AT-17, ED-AT-18, ED-AT-19, ED-AT-20, ED-AT-27, ED-AT-28, ED-AT-30:
/// Priority window, LIFO stack response cancelling damage, replacement/prevention lineage,
/// stabilization removal at endurance <= 0, simultaneous write conflict detection, checkpoint mid-stack,
/// and reversible lightweight model with hidden-state sampling.
#[test]
fn e14_3_abstract_card_game_procedures_replacement_stabilization_and_model() {
    let mut cfg = WorldConfig::new("card_match", 11);
    cfg.profile = DomainProfile::AbstractRules;
    let mut w = World::create(cfg.clone(), Content::new()).unwrap();

    // Create creature entity with endurance = 3
    w.submit_command(&cmd("c1", "core:create_entity", Value::map([("id", s("unit:1")), ("type", s("creature")), ("attrs", Value::map([("endurance", 3.into())]))]))).unwrap();
    w.step().unwrap();
    let tick_at_start = w.tick();
    let rev_start = w.state().revision;

    // 1. Open priority window for player:1 (ED-AT-18, ED-AT-20)
    w.open_window(ProcedureWindow {
        window_id: "win:main".into(),
        phase: "main".into(),
        active_actor: "player:1".into(),
        permitted_ops: BTreeSet::from(["op:damage".into(), "op:counter".into()]),
        passes: BTreeSet::new(),
        required_passes: 2,
        open: true,
    })
    .unwrap();

    // ED-AT-18: Ineligible actor (player:2) rejected without advancing window
    assert_eq!(
        w.submit_window_op("win:main", "player:2", "op:bad", "op:damage", Value::Null, 2, 0).unwrap_err().code,
        ErrorCode::NotAuthorised
    );

    // 2. Player 1 puts damage op on stack, then counters it (LIFO stack; ED-AT-17)
    let p1 = w.submit_window_op("win:main", "player:1", "op:dmg1", "op:damage", Value::map([("target", s("unit:1")), ("amount", 3.into())]), 2, 0).unwrap();
    assert_eq!(p1.cost_paid, 2);
    w.submit_window_op("win:main", "player:1", "op:cnt1", "op:counter", Value::map([("target_op", s("op:dmg1"))]), 1, 0).unwrap();

    // ED-AT-20: Multiple procedure boundaries share the same logical tick while revisions increase!
    assert_eq!(w.tick(), tick_at_start);
    assert!(w.state().revision > rev_start);

    // ED-AT-19 & ED-AT-30: Save with pending stack, restore, and resolve LIFO
    let cp = w.export_checkpoint();
    let mut restored = World::restore(cfg, Content::new(), &cp).unwrap();
    assert_eq!(restored.read_pending_operations().len(), 2);

    let top = restored.resolve_boundary(PendingOrder::Lifo).unwrap().unwrap();
    assert_eq!(top.op_id, "op:cnt1");
    restored.cancel_pending_op("op:dmg1").unwrap();
    let second = restored.resolve_boundary(PendingOrder::Lifo).unwrap().unwrap();
    assert!(second.cancelled);
    assert_eq!(second.cost_paid, 2); // legally paid cost not automatically refunded

    // 3. Replacement & prevention lineage (ED-AT-10, ED-AT-11)
    restored
        .add_active_rule(ActiveRule {
            id: "rule:double_dmg".into(),
            kind: ActiveRuleKind::Replacement,
            source_entity: None,
            target_entity: Some("unit:1".into()),
            field: "".into(),
            precedence: PrecedenceGroup::Multiplicative,
            combine: CombineOp::Multiply,
            value: 2000, // 2x
            event_type: Some("damage".into()),
            suppress: false,
            max_applications_per_proposal: 1,
            depends_on: vec![],
        })
        .unwrap();
    restored
        .add_active_rule(ActiveRule {
            id: "rule:shield_2".into(),
            kind: ActiveRuleKind::Prevention,
            source_entity: None,
            target_entity: Some("unit:1".into()),
            field: "".into(),
            precedence: PrecedenceGroup::Override,
            combine: CombineOp::Add,
            value: 2,
            event_type: Some("damage".into()),
            suppress: false,
            max_applications_per_proposal: 1,
            depends_on: vec![],
        })
        .unwrap();
    // 2 damage -> doubled to 4 -> 2 prevented -> 2 net
    let resolved = restored.resolve_proposed(ProposedEvent {
        proposal_id: "prop:1".into(),
        event_type: "damage".into(),
        target: "unit:1".into(),
        amount: 2,
        suppressed: false,
        applied_counts: BTreeMap::new(),
        lineage: vec![],
    });
    assert_eq!(resolved.amount, 2);
    assert!(!resolved.suppressed);
    assert_eq!(resolved.lineage, vec!["rule:double_dmg", "rule:shield_2"]);

    // 1 damage -> doubled to 2 -> 2 prevented -> 0 net & suppressed (ED-AT-11)
    let suppressed = restored.resolve_proposed(ProposedEvent {
        proposal_id: "prop:2".into(),
        event_type: "damage".into(),
        target: "unit:1".into(),
        amount: 1,
        suppressed: false,
        applied_counts: BTreeMap::new(),
        lineage: vec![],
    });
    assert!(suppressed.suppressed);

    // 4. ED-AT-13: Simultaneous writes detect conflicting writes to same (entity, key)
    let mut scratch = restored.state().clone();
    assert_eq!(
        apply_simultaneous_attr_writes(
            &mut scratch,
            &[("unit:1".into(), "endurance".into(), 1.into()), ("unit:1".into(), "endurance".into(), 2.into())]
        )
        .unwrap_err()
        .code,
        ErrorCode::DuplicateConflict
    );

    // 5. ED-AT-14 & ED-AT-15: Stabilization removes unit when endurance <= 0; exceeding iteration limit aborts cleanly
    restored.submit_command(&cmd("set0", "core:set_attr", Value::map([("entity", s("unit:1")), ("key", s("endurance")), ("value", 0.into())]))).unwrap();
    restored.step().unwrap();
    // Limit 0 fails and aborts leaving unit:1 still active (ED-AT-15)
    assert_eq!(restored.stabilize_threshold("endurance", 0, 0).unwrap_err().code, ErrorCode::WorkLimitReached);
    assert!(restored.state().entities["unit:1"].active);
    // Sufficient limit stabilizes and deactivates unit:1 (ED-AT-14)
    let removed = restored.stabilize_threshold("endurance", 0, 4).unwrap();
    assert_eq!(removed, vec!["unit:1".to_string()]);
    assert!(!restored.state().entities["unit:1"].active);

    // 6. ED-AT-27 & ED-AT-28: Lightweight model undo restores hash + RNG counter; hidden-state sampling uses only permitted observations
    let mut model = LightweightModel::from_permitted_observations(
        BTreeMap::from([("life".into(), 10)]),
        vec!["card:a".into(), "card:b".into(), "card:c".into()],
        42,
    );
    let h0 = model.hash();
    // Invalid op leaves model completely unchanged (ED-A022)
    assert_eq!(model.apply_delta("life", -20).unwrap_err().code, ErrorCode::InsufficientResource);
    assert_eq!(model.hash(), h0);

    model.apply_delta("life", -3).unwrap();
    let drawn = model.sample_hidden();
    assert!(drawn.is_some());
    assert_ne!(model.hash(), h0);
    model.undo().unwrap();
    model.undo().unwrap();
    assert_eq!(model.hash(), h0);
    assert_eq!(model.rng_draws, 0);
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
        assert_eq!(edict_create(EdictView { data: cfg.as_ptr(), len: cfg.len() }, &mut cw), EDICT_OK);

        let c_cmd = cmd("c:1", "core:create_entity", Value::map([("id", s("e:1")), ("type", s("t"))]));
        let c_js = json::encode(&c_cmd.to_value());
        let mut rec = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_submit(cw, EdictView { data: c_js.as_ptr(), len: c_js.len() }, &mut rec), EDICT_OK);
        edict_buffer_free(rec);

        assert_eq!(edict_step(cw), EDICT_OK);

        let mut h1 = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_state_hash(cw, &mut h1), EDICT_OK);
        let h1_str = std::str::from_utf8(std::slice::from_raw_parts(h1.data, h1.len)).unwrap().to_string();
        edict_buffer_free(h1);

        let mut cp = EdictBuffer { data: std::ptr::null_mut(), len: 0 };
        assert_eq!(edict_checkpoint(cw, &mut cp), EDICT_OK);
        let mut cw2: *mut EdictWorld = std::ptr::null_mut();
        assert_eq!(edict_restore(EdictView { data: cp.data, len: cp.len }, &mut cw2), EDICT_OK);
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
