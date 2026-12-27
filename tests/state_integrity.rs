use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};
use edict::rules::Expr;
use edict::state::State;
use edict::{Content, ResourceDef, World, WorldConfig};
use nexus::{json, Checkpoint, ErrorCode, Intent, Reservation, ReservationProvider, Status, Value};
use std::collections::BTreeMap;

fn cmd(id: &str, ty: &str, parameters: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters,
    }
}

fn s(x: &str) -> Value {
    x.into()
}

fn reseal(cp: &Value) -> Value {
    let mut cp = cp.clone();
    {
        let Value::Map(body) = &mut cp else {
            panic!("checkpoint object")
        };
        let state = body.get("state").unwrap().clone();
        body.insert("state_hash".into(), json::hash(&state).into());
        body.remove("checksum");
    }
    let checksum = json::hash(&cp);
    let Value::Map(body) = &mut cp else {
        unreachable!()
    };
    body.insert("checksum".into(), checksum.into());
    cp
}

fn account_world() -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_resource("example:wood").unwrap();
    let mut w = World::create(WorldConfig::new("integrity", 7), c).unwrap();
    for (id, ty, p) in [
        (
            "e",
            "core:create_entity",
            Value::map([("id", s("store:a")), ("type", s("store"))]),
        ),
        (
            "other",
            "core:create_entity",
            Value::map([("id", s("store:b")), ("type", s("store"))]),
        ),
        (
            "a1",
            "core:create_account",
            Value::map([("id", s("acct:a1")), ("owner", s("store:a"))]),
        ),
        (
            "a2",
            "core:create_account",
            Value::map([("id", s("acct:a2")), ("owner", s("store:a"))]),
        ),
        (
            "dest",
            "core:create_account",
            Value::map([("id", s("acct:dest")), ("owner", s("store:b"))]),
        ),
    ]
    .into_iter()
    {
        w.submit_command(&cmd(id, ty, p)).unwrap();
    }
    w.step().unwrap();
    w
}

#[test]
fn ed_r04_t3_belief_batch_link_and_archive_failures_restore_every_earlier_write() {
    let mut w = account_world();
    w.submit_command(&cmd(
        "person",
        "core:create_individual",
        Value::map([("id", s("person:a")), ("display_name", s("A"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "def",
        "core:define_fact",
        Value::map([("predicate", s("example:known"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "fact",
        "core:assert_fact",
        Value::map([
            ("id", s("fact:known")),
            ("subject", s("store:a")),
            ("predicate", s("example:known")),
            ("value", true.into()),
        ]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "pa",
        "core:create_place",
        Value::map([("id", s("place:a")), ("name", s("A"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "pb",
        "core:create_place",
        Value::map([("id", s("place:b")), ("name", s("B"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "reverse",
        "core:link_places",
        Value::map([("from", s("place:b")), ("to", s("place:a"))]),
    ))
    .unwrap();
    w.step().unwrap();

    let batch = Value::map([
        ("holder", s("person:a")),
        (
            "beliefs",
            Value::List(vec![
                Value::map([("fact", s("fact:known")), ("confidence", 500.into())]),
                Value::map([("fact", s("fact:missing")), ("confidence", 600.into())]),
            ]),
        ),
    ]);
    w.submit_command(&cmd("batch", "core:set_beliefs", batch))
        .unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("batch").unwrap().status, Status::Failed);
    assert!(
        w.state()
            .recs("beliefs")
            .all(|(_, b)| b.get("fact") != Some(&s("fact:known"))),
        "the first belief was rolled back"
    );

    w.submit_command(&cmd(
        "both",
        "core:link_places",
        Value::map([
            ("from", s("place:a")),
            ("to", s("place:b")),
            ("bidirectional", true.into()),
        ]),
    ))
    .unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("both").unwrap().status, Status::Failed);
    assert!(
        w.state()
            .rec("place_links", "link:place:a>place:b")
            .is_none(),
        "the forward half was rolled back"
    );

    let mut cp = w.export_checkpoint();
    {
        let Value::Map(body) = &mut cp else {
            unreachable!()
        };
        let Value::Map(state) = body.get_mut("state").unwrap() else {
            unreachable!()
        };
        let Value::Map(accounts) = state.get_mut("accounts").unwrap() else {
            unreachable!()
        };
        let Value::Map(a1) = accounts.get_mut("acct:a1").unwrap() else {
            unreachable!()
        };
        a1.insert("balances".into(), Value::map([("example:food", 1.into())]));
        let Value::Map(a2) = accounts.get_mut("acct:a2").unwrap() else {
            unreachable!()
        };
        a2.insert("balances".into(), Value::map([("example:wood", 1.into())]));
        let Value::Map(dest) = accounts.get_mut("acct:dest").unwrap() else {
            unreachable!()
        };
        dest.insert(
            "balances".into(),
            Value::map([
                ("example:food", 0.into()),
                ("example:wood", i64::MAX.into()),
            ]),
        );
    }
    let mut w = World::restore(
        WorldConfig::new("integrity", 7),
        w.content().clone(),
        &reseal(&cp),
    )
    .unwrap();
    w.submit_command(&cmd(
        "archive",
        "core:archive_entity",
        Value::map([("entity", s("store:a")), ("transfer_to", s("acct:dest"))]),
    ))
    .unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("archive").unwrap().status, Status::Failed);
    assert_eq!(
        w.state().balance("acct:a1", "example:food"),
        1,
        "the first transfer leg was rolled back"
    );
    assert_eq!(w.state().balance("acct:dest", "example:food"), 0);
}

#[derive(Clone)]
struct MigrationProbe {
    id: &'static str,
    deps: Vec<&'static str>,
    seen: i64,
    refuse_migration: bool,
    migrated_from: Option<i64>,
}

impl MigrationProbe {
    fn new(id: &'static str, deps: &[&'static str], refuse_migration: bool) -> Self {
        Self {
            id,
            deps: deps.to_vec(),
            seen: 0,
            refuse_migration,
            migrated_from: None,
        }
    }
}

impl Module for MigrationProbe {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest {
            id: self.id.into(),
            version: "2".into(),
            dependencies: self.deps.iter().map(|s| s.to_string()).collect(),
            operations: vec![],
            config_schema_version: 1,
            state_schema_version: 2,
            priority: 0,
        }
    }
    fn export_state(&self) -> Value {
        let mut out = Value::map([("seen", self.seen.into())]);
        if let Some(from) = self.migrated_from {
            let Value::Map(m) = &mut out else {
                unreachable!()
            };
            m.insert("migrated_from".into(), from.into());
        }
        out
    }
    fn restore_state(&mut self, state: &Value) -> nexus::Result<()> {
        self.seen = state.get("seen").and_then(Value::as_int).unwrap_or(0);
        self.migrated_from = state.get("migrated_from").and_then(Value::as_int);
        Ok(())
    }
    fn migrate_state(&self, from_version: i64, mut state: Value) -> nexus::Result<Value> {
        if self.refuse_migration {
            return Err(nexus::NexusError::new(
                ErrorCode::IncompatibleVersion,
                format!("{} refuses module state v{from_version}", self.id),
            ));
        }
        let seen = state.get("seen").and_then(Value::as_int).unwrap_or(0) + 10;
        let Value::Map(m) = &mut state else {
            return Err(nexus::NexusError::new(
                ErrorCode::InvalidSchema,
                "module state must be a map",
            ));
        };
        m.insert("seen".into(), seen.into());
        m.insert("migrated_from".into(), from_version.into());
        Ok(state)
    }
    fn handle_phase(&mut self, _ctx: &ModuleContext, _phase: &str) -> nexus::Result<Batch> {
        Ok(vec![])
    }
    fn boxed_clone(&self) -> Box<dyn Module> {
        Box::new(self.clone())
    }
}

fn module_checkpoint() -> (World, Value) {
    let w = World::create(WorldConfig::new("modules", 3), Content::new()).unwrap();
    let mut cp = w.export_checkpoint();
    {
        let Value::Map(body) = &mut cp else {
            unreachable!()
        };
        let Value::Map(state) = body.get_mut("state").unwrap() else {
            unreachable!()
        };
        let Value::Map(records) = state.get_mut("records").unwrap() else {
            unreachable!()
        };
        let mut module_state = BTreeMap::new();
        for id in ["good", "bad"] {
            module_state.insert(
                id.into(),
                Value::map([
                    ("id", s(id)),
                    ("version", 1.into()),
                    ("state", Value::map([("seen", 2.into())])),
                ]),
            );
        }
        records.insert("module_state".into(), Value::Map(module_state.into()));
    }
    let cp = reseal(&cp);
    (w, cp)
}

#[test]
fn ed_r04_t5_sys_r01_module_migration_succeeds_and_refusal_is_atomic() {
    let (_w, cp) = module_checkpoint();
    let mut restored = World::restore(WorldConfig::new("modules", 3), Content::new(), &cp).unwrap();
    restored
        .attach_modules(
            ModuleRegistry::load(vec![(
                Box::new(MigrationProbe::new("good", &[], false)),
                Value::Null,
            )])
            .unwrap(),
        )
        .unwrap();
    let state = restored.state().rec("module_state", "good").unwrap();
    assert_eq!(state.get("version"), Some(&Value::Int(2)));
    assert_eq!(
        state.get("state").and_then(|s| s.get("seen")),
        Some(&Value::Int(12))
    );
    assert_eq!(
        state.get("state").and_then(|s| s.get("migrated_from")),
        Some(&Value::Int(1))
    );

    let (_w, cp) = module_checkpoint();
    let mut live = World::restore(WorldConfig::new("modules", 3), Content::new(), &cp).unwrap();
    let before = live.state_hash();
    let registry = ModuleRegistry::load(vec![
        (
            Box::new(MigrationProbe::new("good", &[], false)),
            Value::Null,
        ),
        (
            Box::new(MigrationProbe::new("bad", &["good"], true)),
            Value::Null,
        ),
    ])
    .unwrap();
    let e = live.attach_modules(registry).unwrap_err();
    assert_eq!(e.code, ErrorCode::IncompatibleVersion);
    assert_eq!(
        live.state_hash(),
        before,
        "the first module's migrated state was rolled back"
    );
}

#[test]
fn ed_r04_t5_restore_uses_resource_definitions_and_checks_invariants_without_partial_live_restore()
{
    let mut def = ResourceDef::new("example:debt").unwrap();
    def.allow_debt = true;
    let mut c = Content::new();
    c.add_resource_def(def).unwrap();
    let mut w = World::create(WorldConfig::new("restore", 9), c.clone()).unwrap();
    w.submit_command(&cmd(
        "e",
        "core:create_entity",
        Value::map([("id", s("store:a")), ("type", s("store"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "a",
        "core:create_account",
        Value::map([("id", s("acct:a")), ("owner", s("store:a"))]),
    ))
    .unwrap();
    w.step().unwrap();
    let mut cp = w.export_checkpoint();
    {
        let Value::Map(body) = &mut cp else {
            unreachable!()
        };
        let Value::Map(state) = body.get_mut("state").unwrap() else {
            unreachable!()
        };
        let Value::Map(accounts) = state.get_mut("accounts").unwrap() else {
            unreachable!()
        };
        let Value::Map(a) = accounts.get_mut("acct:a").unwrap() else {
            unreachable!()
        };
        a.insert(
            "balances".into(),
            Value::map([("example:debt", (-3).into())]),
        );
    }
    let restored = World::restore(WorldConfig::new("restore", 9), c.clone(), &reseal(&cp)).unwrap();
    assert_eq!(
        restored.state().balance("acct:a", "example:debt"),
        -3
    );

    let mut cp = w.export_checkpoint();
    {
        let Value::Map(body) = &mut cp else {
            unreachable!()
        };
        let Value::Map(state) = body.get_mut("state").unwrap() else {
            unreachable!()
        };
        let Value::Map(accounts) = state.get_mut("accounts").unwrap() else {
            unreachable!()
        };
        let Value::Map(a) = accounts.get_mut("acct:a").unwrap() else {
            unreachable!()
        };
        a.insert(
            "expiring".into(),
            Value::map([(
                "example:debt",
                Value::List(vec![Value::map([
                    ("expires_tick", 8.into()),
                    ("quantity", 2.into()),
                ])]),
            )]),
        );
        a.insert("balances".into(), Value::map([("example:debt", 2.into())]));
    }
    let e = World::restore(WorldConfig::new("restore", 9), c.clone(), &reseal(&cp))
        .err()
        .unwrap();
    assert_eq!(e.code, ErrorCode::InvalidSchema);
    assert!(e.message.contains("does not expire"));

    let mut def = ResourceDef::new("example:debt").unwrap();
    def.conserved = true;
    let mut conserved = Content::new();
    conserved.add_resource_def(def).unwrap();
    let mut cw = World::create(WorldConfig::new("restore", 9), conserved.clone()).unwrap();
    cw.submit_command(&cmd(
        "e",
        "core:create_entity",
        Value::map([("id", s("store:a")), ("type", s("store"))]),
    ))
    .unwrap();
    cw.submit_command(&cmd(
        "a",
        "core:create_account",
        Value::map([("id", s("acct:a")), ("owner", s("store:a"))]),
    ))
    .unwrap();
    cw.submit_command(&cmd(
        "p",
        "core:produce",
        Value::map([
            ("account", s("acct:a")),
            ("resource", s("example:debt")),
            ("quantity", 8.into()),
        ]),
    ))
    .unwrap();
    cw.step().unwrap();
    let mut corrupt = cw.export_checkpoint();
    {
        let Value::Map(body) = &mut corrupt else {
            unreachable!()
        };
        let Value::Map(state) = body.get_mut("state").unwrap() else {
            unreachable!()
        };
        let Value::Map(accounts) = state.get_mut("accounts").unwrap() else {
            unreachable!()
        };
        let Value::Map(a) = accounts.get_mut("acct:a").unwrap() else {
            unreachable!()
        };
        a.insert("balances".into(), Value::map([("example:debt", 9.into())]));
    }
    let e = World::restore(WorldConfig::new("restore", 9), conserved, &reseal(&corrupt))
        .err()
        .unwrap();
    assert_eq!(e.code, ErrorCode::InvalidSchema);
    assert!(e.message.contains("conservation"));

    let before = w.state_hash();
    let e = Checkpoint::restore_checkpoint(&mut w, &reseal(&cp)).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidSchema);
    assert_eq!(
        w.state_hash(),
        before,
        "a refused restore leaves the live world untouched"
    );
}

#[test]
fn sys_r01_every_supported_checkpoint_version_migrates_and_unsupported_versions_do_not_mutate() {
    for version in [1, 2] {
        let text =
            std::fs::read_to_string(format!("tests/fixtures/checkpoint_v{version}.json")).unwrap();
        let cp = json::parse(&text).unwrap();
        let mut c = Content::new();
        c.add_resource("example:food").unwrap();
        let mut w = World::restore(WorldConfig::new("legacy", 5), c, &cp).unwrap();
        assert_eq!(w.tick(), 2);
        assert_eq!(w.state().balance("account:a", "example:food"), 7);
        assert!(w.command_log().is_empty());
        w.submit_command(&cmd(
            &format!("v{version}:produce"),
            "core:produce",
            Value::map([
                ("account", s("account:a")),
                ("resource", s("example:food")),
                ("quantity", 3.into()),
            ]),
        ))
        .unwrap();
        w.step().unwrap();
        assert_eq!(
            w.state().balance("account:a", "example:food"),
            10,
            "v{version} semantics continue"
        );
        assert_eq!(w.export_checkpoint().get("format_version"), Some(&Value::Int(4)));
        w.check_invariants().unwrap();
    }

    let original = json::parse(include_str!("fixtures/checkpoint_v1.json")).unwrap();
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut live = World::restore(WorldConfig::new("legacy", 5), c.clone(), &original).unwrap();
    // A legacy payload relabelled 5 lacks the required retention metadata.
    // Version 6 is the first unknown version.
    for version in [0, 5, 6, 99] {
        let mut cp = original.clone();
        let Value::Map(body) = &mut cp else {
            unreachable!()
        };
        body.insert("format_version".into(), version.into());
        body.remove("checksum");
        let cp = reseal(&cp);
        let e = World::restore(WorldConfig::new("legacy", 5), c.clone(), &cp)
            .err()
            .unwrap();
        assert_eq!(e.code, ErrorCode::IncompatibleVersion);
        let before = live.state_hash();
        let e = Checkpoint::restore_checkpoint(&mut live, &cp).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleVersion);
        assert_eq!(
            live.state_hash(),
            before,
            "v{version} refusal did not mutate the live world"
        );
    }
}

/// Format 3 wrote a completed task `resolved`; format 4 names it `completed` (spec 19: "States: pending, accepted,
/// completed, failed, cancelled, expired"). The migration renames the record, keeps its result and receipt, and
/// the world continues from it: a second, different result is still the conflict spec 19.1 names.
#[test]
fn sys_r01_a_version_three_checkpoint_with_a_resolved_task_migrates_to_the_spec_named_status() {
    let cp = json::parse(include_str!("fixtures/checkpoint_v3.json")).unwrap();
    assert_eq!(cp.get("format_version"), Some(&Value::Int(3)));
    let task = cp.get("state").and_then(|s| s.get("records")).and_then(|r| r.get("external_tasks")).and_then(|t| t.get("task:1")).unwrap();
    assert_eq!(task.get("status"), Some(&s("resolved")));
    assert!(task.get("late_results").is_none() && task.get("participants").is_none(), "a format-3 task carries none of the format-4 fields");
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let cfg = WorldConfig::new("legacy3", 11);
    let mut w = World::restore(cfg.clone(), c.clone(), &cp).unwrap();
    let task = w.state().rec("external_tasks", "task:1").unwrap().clone();
    assert_eq!(task.get("status"), Some(&s("completed")));
    assert_eq!(task.get("result").and_then(|r| r.get("done")), Some(&Value::Bool(true)));
    assert_eq!(task.get("resolution_key"), Some(&s("k:1")));
    assert_eq!(w.tick(), 3);
    assert_eq!(w.export_checkpoint().get("format_version"), Some(&Value::Int(4)));
    w.submit_command(&cmd("again", "core:resolve_external_task", Value::map([("task", s("task:1")), ("idempotency_key", s("k:2")), ("result", Value::map([("done", false.into())]))]))).unwrap();
    w.step().unwrap();
    let again = w.command_status("again").unwrap();
    assert_eq!((again.status.clone(), again.code), (Status::Failed, Some(ErrorCode::DuplicateConflict)), "{}", again.message);
    assert_eq!(w.state().rec("external_tasks", "task:1").unwrap().get("result").and_then(|r| r.get("done")), Some(&Value::Bool(true)), "the first result stands");
    w.submit_command(&cmd("t2", "core:create_external_task", Value::map([("id", s("task:2")), ("kind", s("legacy:errand")), ("subject", s("person:1"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("t2").unwrap().status, Status::Completed, "the migrated world carries on");
    assert_eq!(w.state().rec("external_tasks", "task:2").unwrap().get("status"), Some(&s("pending")));
    w.check_invariants().unwrap();
}

fn reservation_world_with_sparse(sparse: bool) -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut cfg = WorldConfig::new("reservations", 4);
    cfg.sparse_advancement = sparse;
    let mut w = World::create(cfg, c).unwrap();
    w.submit_command(&cmd(
        "person",
        "core:create_individual",
        Value::map([("id", s("person:a")), ("display_name", s("A"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "account",
        "core:create_account",
        Value::map([("id", s("acct:a")), ("owner", s("person:a"))]),
    ))
    .unwrap();
    w.submit_command(&cmd(
        "stock",
        "core:produce",
        Value::map([
            ("account", s("acct:a")),
            ("resource", s("example:food")),
            ("quantity", 5.into()),
        ]),
    ))
    .unwrap();
    w.step().unwrap();
    w
}

fn reservation_world() -> World {
    reservation_world_with_sparse(false)
}

fn reservation(id: &str, expiry_tick: Option<i64>, epoch: u64) -> Reservation {
    Reservation {
        reservation_id: id.into(),
        intent_id: format!("{id}:intent"),
        owner: "acct:a".into(),
        resource: "example:food".into(),
        quantity: 2,
        expiry_tick,
        lease_epoch: epoch,
    }
}

#[test]
fn ed_r03_t3_reservations_have_no_phantom_record_release_only_on_success_and_expire_on_time() {
    let mut w = reservation_world();
    let req = reservation("res:short", Some(w.tick() + 2), 3);
    assert_eq!(w.acquire_reservation(req).unwrap().status, Status::Queued);
    assert!(
        w.state().rec("reservations", "res:short").is_none(),
        "a queued command is not a held reservation"
    );
    w.step().unwrap();
    assert!(w.state().rec("reservations", "res:short").is_some());
    w.advance_to(3, None).unwrap();
    assert!(
        w.state().rec("reservations", "res:short").is_none(),
        "expiry removed the tracking record"
    );
    assert_eq!(
        w.state().available("acct:a", "example:food"),
        5,
        "expiry released the ledger hold"
    );

    w.submit_command(&cmd(
        "zero",
        "core:consume",
        Value::map([
            ("account", s("acct:a")),
            ("resource", s("example:food")),
            ("quantity", 5.into()),
        ]),
    ))
    .unwrap();
    w.step().unwrap();
    assert_eq!(
        w.acquire_reservation(reservation("res:empty", None, 3))
            .unwrap()
            .status,
        Status::Queued
    );
    w.step().unwrap();
    assert!(
        w.state().rec("reservations", "res:empty").is_none(),
        "a failed reserve leaves no phantom record"
    );

    let mut w = reservation_world();
    w.acquire_reservation(reservation("res:release", None, 3))
        .unwrap();
    w.step().unwrap();
    w.submit_command(&cmd(
        "manual:release",
        "core:release",
        Value::map([
            ("account", s("acct:a")),
            ("resource", s("example:food")),
            ("quantity", 2.into()),
        ]),
    ))
    .unwrap();
    w.step().unwrap();
    w.release_reservation("res:release", 3).unwrap();
    w.step().unwrap();
    assert!(
        w.state().rec("reservations", "res:release").is_some(),
        "a failed release does not erase the reservation record"
    );
}

#[test]
fn ed_r03_t3_reservation_fencing_uses_the_account_owner_not_the_account_id() {
    let mut w = reservation_world();
    // The actor's decisions are leased to an agency at epoch 1: a reservation under that epoch is the agency's,
    // whoever the holder is (NEXUS 13: the reservation carries the epoch, not the holder); another epoch is refused.
    let lease = w
        .register_decision_provider("person:a", "agency:one")
        .unwrap();
    assert_eq!(lease.epoch, 1);
    let rejected = w
        .acquire_reservation(reservation("res:wrong-epoch", None, 2))
        .unwrap();
    assert_eq!(
        (rejected.status, rejected.code),
        (Status::Rejected, Some(ErrorCode::NotAuthorised))
    );
    assert!(w.state().rec("reservations", "res:wrong-epoch").is_none());
    let accepted = w
        .acquire_reservation(reservation("res:right-epoch", None, 1))
        .unwrap();
    assert_eq!(accepted.status, Status::Queued, "{}", accepted.message);
    w.step().unwrap();
    assert_eq!(
        w.state().available("acct:a", "example:food"),
        3,
        "the reservation under the lease's epoch was taken"
    );
    assert_eq!(
        w.release_reservation("res:right-epoch", 2).unwrap_err().code,
        ErrorCode::NotAuthorised,
        "a release under another epoch is refused"
    );
    assert_eq!(
        w.state().available("acct:a", "example:food"),
        3,
        "and the hold stands"
    );
    assert_eq!(
        w.release_reservation("res:right-epoch", 1).unwrap().status,
        Status::Queued
    );
    w.step().unwrap();
    assert_eq!(
        w.state().available("acct:a", "example:food"),
        5,
        "released under the epoch that acquired it"
    );
}

#[test]
fn ed_r04_t1_sparse_advancement_stops_for_reservation_expiry() {
    for sparse in [false, true] {
        let mut w = reservation_world_with_sparse(sparse);
        w.acquire_reservation(reservation("res:due", Some(8), 3))
            .unwrap();
        w.advance_to(10, None).unwrap();
        assert!(
            w.state().rec("reservations", "res:due").is_none(),
            "sparse={sparse}"
        );
        assert_eq!(
            w.state().available("acct:a", "example:food"),
            5,
            "sparse={sparse}"
        );
    }
}

#[test]
fn ed_r04_t1_sparse_advancement_keeps_invariant_check_ticks() {
    let mut cfg = WorldConfig::new("invariant-schedule", 2);
    cfg.sparse_advancement = true;
    cfg.invariant_check_interval = Some(3);
    let mut w = World::create(cfg, Content::new()).unwrap();
    let result = w.advance_to(10, None).unwrap();
    assert_eq!(result.tick, 10);
    assert_eq!(
        result.executed, 4,
        "initial tick 1, then invariant checks at ticks 3, 6 and 9"
    );
}

#[test]
fn sys_r04_t4_expression_depth_is_bounded_at_load_and_evaluation() {
    const MAX: usize = 64;
    fn nested(depth: usize) -> Value {
        let mut v = Value::Bool(true);
        for _ in 0..depth {
            v = Value::map([("op", s("not")), ("args", Value::List(vec![v]))]);
        }
        v
    }
    let ok = Value::map([
        ("id", s("example:depth_ok")),
        ("trigger", s("example:go")),
        ("condition", nested(MAX - 1)),
        ("effects", Value::List(vec![])),
    ]);
    let mut c = Content::new();
    c.add_rule(&ok).unwrap();
    let too_deep = Value::map([
        ("id", s("example:depth_bad")),
        ("trigger", s("example:go")),
        ("condition", nested(MAX)),
        ("effects", Value::List(vec![])),
    ]);
    let e = c.add_rule(&too_deep).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidSchema);

    let mut expr = Expr::Lit(Value::Bool(true));
    for _ in 0..MAX {
        expr = Expr::Call("not".into(), vec![expr]);
    }
    let mut state = State::new("depth", 1);
    let e = expr.eval(&mut state, None).unwrap_err();
    assert_eq!(e.code, ErrorCode::WorkLimitReached);
}
