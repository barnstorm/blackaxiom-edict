//! Acceptance test suite covering EDICT spec AT-01 through AT-28, invariants (29.1),
//! phase-6 decision hook (NEXUS 11), reports/projections (25), and NEXUS conformance.

use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};
use edict::{diagnostics, scenario, AutonomousIntent, Content, DecisionHook, Phase, World, WorldConfig};
use nexus::{conformance, ErrorCode, Intent, NexusError, Observer, Status, Tick, Value};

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

fn s(x: &str) -> Value {
    x.into()
}

fn run(w: &mut World, id: &str, ty: &str, p: Value) -> Status {
    let r = w.submit_command(&cmd(id, ty, p)).unwrap();
    if r.status == Status::Rejected {
        return Status::Rejected;
    }
    w.step().unwrap();
    w.command_status(id).unwrap().status
}

fn base_world(id: &str, seed: u64) -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    World::create(WorldConfig::new(id, seed), c).unwrap()
}

#[derive(Clone)]
struct CompetingHook {
    intents: Vec<AutonomousIntent>,
}

impl DecisionHook for CompetingHook {
    fn collect(&mut self, _view: &dyn nexus::Provider, _observer: &nexus::Observer, tick: Tick, _budget: usize) -> nexus::Result<Vec<AutonomousIntent>> {
        if tick == 2 {
            Ok(self.intents.clone())
        } else {
            Ok(vec![])
        }
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

/// AT-07 & AT-24: Concurrent autonomous intents resolve in stable priority/actor/id order;
/// diagnostics on vs off produce identical committed state hashes.
#[test]
fn at07_and_at24_concurrent_intents_and_diagnostics_invariance() {
    let setup = |diag: bool| -> World {
        let mut cfg = WorldConfig::new("at07", 5);
        cfg.diagnostics_enabled = diag;
        let mut c = Content::new();
        c.add_resource("example:food").unwrap();
        let mut w = World::create(cfg, c).unwrap();
        w.submit_command(&cmd("c1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]))).unwrap();
        w.submit_command(&cmd("c2", "core:create_individual", Value::map([("id", s("person:2")), ("display_name", s("P2"))]))).unwrap();
        w.submit_command(&cmd("c3", "core:create_account", Value::map([("id", s("acct:shared")), ("owner", s("person:1"))]))).unwrap();
        w.submit_command(&cmd("c4", "core:create_account", Value::map([("id", s("acct:p2")), ("owner", s("person:2"))]))).unwrap();
        w.submit_command(&cmd("c5", "core:produce", Value::map([("account", s("acct:shared")), ("resource", s("example:food")), ("quantity", 5.into())]))).unwrap();
        w.step().unwrap();

        // Two intents compete for the same 5 units of food; higher priority wins cleanly.
        w.set_decision_hook(Box::new(CompetingHook {
            intents: vec![
                AutonomousIntent {
                    intent_id: "intent:low".into(),
                    actor_id: "person:2".into(),
                    action_id: "core:transfer".into(),
                    parameters: Value::map([("from", s("acct:shared")), ("to", s("acct:p2")), ("resource", s("example:food")), ("quantity", 4.into())]),
                    priority: 10,
                    due_tick: 2,
                },
                AutonomousIntent {
                    intent_id: "intent:high".into(),
                    actor_id: "person:1".into(),
                    action_id: "core:consume".into(),
                    parameters: Value::map([("account", s("acct:shared")), ("resource", s("example:food")), ("quantity", 4.into())]),
                    priority: 50,
                    due_tick: 2,
                },
            ],
        }));
        w.step().unwrap();
        w
    };

    let w_off = setup(false);
    let w_on = setup(true);
    // AT-24: committed state hashes match identically with diagnostics on vs off
    assert_eq!(w_off.state_hash(), w_on.state_hash());
    assert!(w_off.decision_traces().is_empty());
    assert_eq!(w_on.decision_traces().len(), 2);
    assert_eq!(w_on.decision_traces()[0].intent_id, "intent:high");
    assert_eq!(w_on.decision_traces()[0].outcome, "completed");
    assert_eq!(w_on.decision_traces()[1].intent_id, "intent:low");
    assert_eq!(w_on.decision_traces()[1].outcome, "rejected");
    // Balance is non-negative (1 left)
    assert_eq!(w_on.state().accounts["acct:shared"].balance("example:food"), 1);
    w_on.check_invariants().unwrap();
}

/// AT-08: Failure after a reservation rolls back with no leaked reservation.
#[test]
fn at08_rollback_after_reservation_leaves_no_leak() {
    let mut w = base_world("at08", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "a1", "core:create_account", Value::map([("id", s("acct:1")), ("owner", s("person:1"))]));
    run(&mut w, "p1", "core:produce", Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 5.into())]));
    // First reservation (3) succeeds inside multi-step task creation, second reservation (4) exceeds available (2) -> entire op rolls back!
    let status = run(
        &mut w,
        "t1",
        "core:create_external_task",
        Value::map([
            ("id", s("task:fail")),
            ("kind", s("deliver")),
            (
                "reservations",
                Value::List(vec![
                    Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 3.into())]),
                    Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 4.into())]),
                ]),
            ),
        ]),
    );
    assert_eq!(status, Status::Failed);
    assert_eq!(w.state().accounts["acct:1"].available("example:food"), 5);
    assert!(w.state().rec("external_tasks", "task:fail").is_none());
    w.check_invariants().unwrap();
}

/// AT-09: Directional relationship A->B does not modify B->A unless an explicit rule applies.
#[test]
fn at09_directional_relationships() {
    let mut w = base_world("at09", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))]));
    run(&mut w, "i2", "core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))]));
    run(&mut w, "d1", "core:define_dimension", Value::map([("name", s("trust")), ("min", (-1000).into()), ("max", 1000.into()), ("initial", 0.into())]));
    run(&mut w, "s1", "core:set_dimension", Value::map([("from", s("person:a")), ("to", s("person:b")), ("dimension", s("trust")), ("value", 600.into())]));
    assert_eq!(w.state().rec("relationship_dimensions", "dim:trust:person:a>person:b").unwrap().get("value"), Some(&Value::Int(600)));
    assert!(w.state().rec("relationship_dimensions", "dim:trust:person:b>person:a").is_none());
    w.check_invariants().unwrap();
}

/// AT-10 & AT-11: Vacating an office triggers appointment policy at the next decision phase;
/// historical appointment remains; removing all eligible candidates leaves the office vacant.
#[test]
fn at10_and_at11_office_vacancy_appointment_policy() {
    let mut w = base_world("at10", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1")), ("capabilities", Value::List(vec![s("lead")]))]));
    run(&mut w, "i2", "core:create_individual", Value::map([("id", s("person:2")), ("display_name", s("P2")), ("capabilities", Value::List(vec![s("lead")]))]));
    run(&mut w, "in1", "core:create_institution", Value::map([("id", s("inst:guild")), ("name", s("Guild"))]));
    run(&mut w, "m1", "core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s("person:1"))]));
    run(&mut w, "m2", "core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s("person:2"))]));
    run(
        &mut w,
        "o1",
        "core:create_office",
        Value::map([
            ("id", s("office:master")),
            ("institution", s("inst:guild")),
            ("title", s("Master")),
            ("required_capabilities", Value::List(vec![s("lead")])),
            ("auto_appoint", true.into()),
        ]),
    );
    // Auto-appointment fills office in phase 6 with person:1 (canonical order)
    assert_eq!(w.state().rec("offices", "office:master").unwrap().get("holder"), Some(&s("person:1")));

    // Deactivate person:1 -> office vacated and automatically re-filled by person:2 in phase 6
    run(&mut w, "de1", "core:deactivate_individual", Value::map([("individual", s("person:1"))]));
    assert_eq!(w.state().rec("offices", "office:master").unwrap().get("holder"), Some(&s("person:2")));
    // Historical appointment for person:1 remains with end_tick set
    let appts: Vec<&Value> = w.state().recs("appointments").map(|(_, v)| v).collect();
    assert_eq!(appts.len(), 2);
    assert!(appts.iter().any(|a| a.get("individual") == Some(&s("person:1")) && !matches!(a.get("end_tick"), Some(Value::Null))));

    // AT-11: Remove last eligible candidate -> office stays vacant; no individual created
    run(&mut w, "de2", "core:deactivate_individual", Value::map([("individual", s("person:2"))]));
    assert_eq!(w.state().rec("offices", "office:master").unwrap().get("holder"), Some(&Value::Null));
    assert_eq!(w.state().recs("individuals").count(), 2);
    w.check_invariants().unwrap();
}

/// AT-12: Revoking a required permission causes subsequent action to fail permission validation.
#[test]
fn at12_revoke_authority_blocks_subsequent_action() {
    let mut w = base_world("at12", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "g1", "core:grant_authority", Value::map([("id", s("grant:1")), ("subject", s("person:1")), ("action", s("core:emit")), ("effect", s("allow"))]));
    assert!(edict::domain::authorised(w.state(), "person:1", "core:emit"));

    let mut allowed_cmd = cmd("op:ok", "core:emit", Value::map([("event_type", s("example:act")), ("require_authority", true.into())]));
    allowed_cmd.actor_ref = Some("person:1".into());
    w.submit_command(&allowed_cmd).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("op:ok").unwrap().status, Status::Completed);

    // Revoke grant:1
    assert_eq!(run(&mut w, "rv1", "core:revoke_authority", Value::map([("grant", s("grant:1"))])), Status::Completed);
    assert!(!edict::domain::authorised(w.state(), "person:1", "core:emit"));

    let mut blocked_cmd = cmd("op:blocked", "core:emit", Value::map([("event_type", s("example:act")), ("require_authority", true.into())]));
    blocked_cmd.actor_ref = Some("person:1".into());
    w.submit_command(&blocked_cmd).unwrap();
    w.step().unwrap();
    let rec = w.command_status("op:blocked").unwrap();
    assert_eq!(rec.status, Status::Failed);
    assert_eq!(rec.code, Some(ErrorCode::NotAuthorised));
    w.check_invariants().unwrap();
}

/// AT-13 & AT-14: Changing an unobserved fact leaves beliefs unchanged until information arrives via channel;
/// duplicate deliveries from one source do not increase confidence.
#[test]
fn at13_and_at14_unobserved_facts_and_information_channels() {
    let mut w = base_world("at13", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "i2", "core:create_individual", Value::map([("id", s("person:2")), ("display_name", s("P2"))]));
    run(&mut w, "f1", "core:assert_fact", Value::map([("id", s("fact:harvest")), ("subject", s("place:s1")), ("predicate", s("status")), ("value", s("good"))]));
    run(&mut w, "ch1", "core:create_channel", Value::map([("id", s("channel:courier")), ("delay", 2.into()), ("reliability", 1000.into())]));

    // Update unobserved fact -> person:2 still has no belief
    run(&mut w, "uf1", "core:update_fact", Value::map([("fact", s("fact:harvest")), ("value", s("scarce"))]));
    assert!(w.state().rec("beliefs", "belief:person:2:fact:harvest").is_none());

    // Transmit over delayed channel (delay = 2 ticks)
    run(&mut w, "tx1", "core:transmit_information", Value::map([("channel", s("channel:courier")), ("sender", s("person:1")), ("recipient", s("person:2")), ("fact", s("fact:harvest")), ("confidence", 600.into())]));
    // Not delivered yet
    assert!(w.state().rec("beliefs", "belief:person:2:fact:harvest").is_none());
    w.advance_to(w.tick() + 2, None).unwrap();
    assert_eq!(w.state().rec("beliefs", "belief:person:2:fact:harvest").unwrap().get("confidence"), Some(&Value::Int(600)));
    // The delivery says what arrived: who learned it, the fact, what it is about and how strongly it was carried.
    let d = &w.events().iter().find(|e| e.event_type == "information.delivered").unwrap().payload;
    assert_eq!(d.get("recipient"), Some(&s("person:2")));
    assert_eq!(d.get("fact"), Some(&s("fact:harvest")));
    assert_eq!(d.get("subject"), Some(&s("place:s1")));
    assert_eq!(d.get("confidence"), Some(&Value::Int(600)));
    // And what it says and whose word it is, so the one told can believe it without reading the fact records.
    let fact = w.state().rec("facts", "fact:harvest").unwrap().clone();
    assert_eq!(d.get("predicate"), fact.get("predicate"));
    assert_eq!(d.get("value"), fact.get("value"));
    assert_eq!((d.get("sender"), d.get("source")), (Some(&s("person:1")), Some(&s("person:1"))));
    let t = &w.events().iter().find(|e| e.event_type == "information.transmitted").unwrap().payload;
    assert_eq!((t.get("sender"), t.get("recipient"), t.get("fact")), (Some(&s("person:1")), Some(&s("person:2")), Some(&s("fact:harvest"))));

    // AT-14: Duplicate transmission from same source does not corroborate
    run(&mut w, "tx2", "core:transmit_information", Value::map([("channel", s("channel:courier")), ("sender", s("person:1")), ("recipient", s("person:2")), ("fact", s("fact:harvest")), ("confidence", 600.into())]));
    w.advance_to(w.tick() + 2, None).unwrap();
    assert_eq!(w.state().rec("beliefs", "belief:person:2:fact:harvest").unwrap().get("confidence"), Some(&Value::Int(600)));
    w.check_invariants().unwrap();
}

/// AT-16: Save with a pending external task and reservation; restore exposes the same task ID and reservation.
#[test]
fn at16_pending_task_with_reservation_survives_checkpoint() {
    let mut w = base_world("at16", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "a1", "core:create_account", Value::map([("id", s("acct:1")), ("owner", s("person:1"))]));
    run(&mut w, "p1", "core:produce", Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 10.into())]));
    assert_eq!(
        run(
            &mut w,
            "t1",
            "core:create_external_task",
            Value::map([
                ("id", s("task:ship")),
                ("kind", s("shipping")),
                ("reservations", Value::List(vec![Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 4.into())])])),
            ]),
        ),
        Status::Completed
    );
    assert_eq!(w.state().accounts["acct:1"].available("example:food"), 6);
    assert_eq!(w.read_pending_tasks(Some("shipping")).len(), 1);

    let cp = w.export_checkpoint();
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let mut restored = World::restore(WorldConfig::new("at16", 1), c, &cp).unwrap();
    let pending = restored.read_pending_tasks(None);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].get("id"), Some(&s("task:ship")));
    assert_eq!(restored.state().accounts["acct:1"].available("example:food"), 6);

    // Resolving releases the reservation cleanly
    assert_eq!(run(&mut restored, "r1", "core:resolve_external_task", Value::map([("task", s("task:ship")), ("idempotency_key", s("k1")), ("result", s("done"))])), Status::Completed);
    assert_eq!(restored.state().accounts["acct:1"].available("example:food"), 10);
    assert!(restored.read_pending_tasks(None).is_empty());
    restored.check_invariants().unwrap();
}

/// AT-20: Scheduling work for an already completed phase executes at the next eligible tick.
#[test]
fn at20_schedule_for_completed_phase_runs_next_tick() {
    let mut w = base_world("at20", 1);
    w.step().unwrap();
    assert_eq!(w.tick(), 1);
    // Tick 1 already completed; scheduling for (tick 1, Phase::Commands) rolls to tick 2
    w.schedule_work(1, Phase::Commands, 0, cmd("pw:1", "core:emit", Value::map([("event_type", s("example:scheduled_hit"))]))).unwrap();
    assert_eq!(w.events().iter().filter(|e| e.event_type == "example:scheduled_hit").count(), 0);
    w.step().unwrap();
    assert_eq!(w.tick(), 2);
    let hit = w.events().iter().find(|e| e.event_type == "example:scheduled_hit").unwrap();
    assert_eq!(hit.tick, 2);
    w.check_invariants().unwrap();
}

#[derive(Clone)]
struct FailingModule {
    counter: i64,
}

impl Module for FailingModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest {
            id: "test:fail".into(),
            version: "1".into(),
            dependencies: vec![],
            operations: vec![],
            config_schema_version: 1,
            state_schema_version: 1,
            priority: 0,
        }
    }
    fn handle_phase(&mut self, ctx: &ModuleContext, phase: &str) -> nexus::Result<Batch> {
        if phase == "decision" && ctx.tick() == 2 {
            self.counter += 99;
            return Err(NexusError::new(ErrorCode::Internal, "simulated tick interrupt"));
        }
        Ok(vec![])
    }
    fn export_state(&self) -> Value {
        Value::map([("counter", self.counter.into())])
    }
    fn restore_state(&mut self, s: &Value) -> nexus::Result<()> {
        self.counter = s.get("counter").and_then(Value::as_int).unwrap_or(0);
        Ok(())
    }
    fn boxed_clone(&self) -> Box<dyn Module> {
        Box::new(self.clone())
    }
}

/// AT-25: Interrupting a tick before commitment restores state, RNG streams, journal, and modules.
#[test]
fn at25_interrupted_tick_restores_state_and_rng() {
    let mut w = base_world("at25", 99);
    w.attach_modules(ModuleRegistry::load(vec![(Box::new(FailingModule { counter: 0 }), Value::Null)]).unwrap()).unwrap();
    w.step().unwrap();
    let hash_before = w.state_hash();
    let tick_before = w.tick();
    let events_before = w.events().len();

    assert!(w.step().is_err());
    assert_eq!(w.tick(), tick_before);
    assert_eq!(w.state_hash(), hash_before);
    assert_eq!(w.events().len(), events_before);
    w.check_invariants().unwrap();
}

/// AT-26: Archiving an individual with active commitments executes termination effects and preserves history.
#[test]
fn at26_archive_individual_with_active_commitments() {
    let mut w = base_world("at26", 1);
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "i2", "core:create_individual", Value::map([("id", s("person:2")), ("display_name", s("P2"))]));
    run(&mut w, "cm1", "core:create_commitment", Value::map([("id", s("commitment:1")), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 3.into())]));
    assert_eq!(
        run(&mut w, "ar1", "core:archive_individual", Value::map([("individual", s("person:1")), ("deactivate", true.into())])),
        Status::Completed
    );
    assert_eq!(w.state().rec("individuals", "person:1").unwrap().get("status"), Some(&s("archived")));
    assert_eq!(w.state().rec("commitments", "commitment:1").unwrap().get("status"), Some(&s("cancelled")));
    assert!(w.events().iter().any(|e| e.event_type == "commitment.cancelled"));
    w.check_invariants().unwrap();
}

/// AT-27: Executing queries between ticks does not change state hash or RNG draw counts.
#[test]
fn at27_queries_between_ticks_are_pure() {
    let mut w = scenario::create(3).unwrap();
    w.advance_to(10, None).unwrap();
    let hash_before = w.state_hash();
    let draws_before: Vec<(String, u64)> = w.state().rng.iter().map(|(k, v)| (k.clone(), v.draws)).collect();
    let obs = Observer::unrestricted("test");
    for q in [
        Value::map([("kind", s("entity_status")), ("id", s("person:1"))]),
        Value::map([("kind", s("institution_structure")), ("id", s("inst:transport"))]),
        Value::map([("kind", s("local_resources")), ("place", s("place:s1"))]),
        Value::map([("kind", s("commitments"))]),
    ] {
        assert!(!w.query(&q, &obs).unwrap().items.is_empty());
    }
    assert_eq!(w.state_hash(), hash_before);
    let draws_after: Vec<(String, u64)> = w.state().rng.iter().map(|(k, v)| (k.clone(), v.draws)).collect();
    assert_eq!(draws_before, draws_after);
}

/// AT-28 + Spec 25/29.1 + NEXUS conformance + branch isolation:
/// Reference scenario runs 30 ticks with all invariants holding, structured reports generated,
/// branch_clone isolated, and NEXUS conformance checks passing.
#[test]
fn at28_reference_scenario_invariants_reports_branch_and_conformance() {
    let mut w = scenario::create(1).unwrap();
    w.advance_to(30, None).unwrap();
    w.check_invariants().unwrap();

    // Reports generated from committed events without mutating state
    let hash = w.state_hash();
    let reports = diagnostics::generate_reports(&w, 0);
    assert!(!reports.is_empty());
    assert_eq!(w.state_hash(), hash);

    // Branch clone is isolated from parent
    let mut branch = w.branch_clone();
    branch.advance_to(35, None).unwrap();
    assert_eq!(w.tick(), 30);
    assert_eq!(branch.tick(), 35);
    assert_ne!(w.state_hash(), branch.state_hash());

    // NEXUS conformance checks
    conformance::check_stale_cursor(&w, nexus::journal::WORLD).unwrap();
    conformance::check_filtered_cursor(&w, nexus::journal::WORLD, "belief:person:1").unwrap();
    conformance::check_scope_and_through(&w, nexus::journal::WORLD).unwrap();

    // Close summary
    let summary = w.close();
    assert_eq!(summary.get("tick"), Some(&Value::Int(30)));
}

/// Spec 16.1: Scheduled rules, host-triggered rules, state-transition triggers, and rule cooldowns.
#[test]
fn rule_triggers_and_cooldowns() {
    let mut c = Content::new();
    c.add_rule(
        &nexus::json::parse(
            r#"{"id":"example:heartbeat","trigger":{"scheduled":{"every":2}},"cooldown":3,
                "effects":[{"type":"core:emit","args":{"event_type":"example:beat"}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    c.add_rule(
        &nexus::json::parse(
            r#"{"id":"example:host_alert","trigger":{"host":"alarm"},
                "effects":[{"type":"core:emit","args":{"event_type":"example:alarm_fired"}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut w = World::create(WorldConfig::new("rules_ext", 1), c).unwrap();
    w.advance_to(8, None).unwrap();
    // Tick 2 fires (cooldown 3 -> blocks tick 4), tick 6 fires (blocks tick 8): total 2 beats
    let beats: Vec<i64> = w.events().iter().filter(|e| e.event_type == "example:beat").map(|e| e.tick).collect();
    assert_eq!(beats, vec![2, 6]);

    let fired = w.trigger_host_rules("alarm", Value::map([])).unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].event_type, "example:alarm_fired");
    w.check_invariants().unwrap();
}

/// Spec 12.1: Rich resource definitions (capacity limits and debt-allowed resources).
#[test]
fn resource_defs_capacity_and_debt() {
    let mut c = Content::new();
    let mut grain = edict::ResourceDef::new("example:grain").unwrap();
    grain.max_per_account = Some(10);
    c.add_resource_def(grain).unwrap();
    let mut credit = edict::ResourceDef::new("example:credit").unwrap();
    credit.allow_debt = true;
    c.add_resource_def(credit).unwrap();

    let mut w = World::create(WorldConfig::new("resdef", 1), c).unwrap();
    run(&mut w, "i1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]));
    run(&mut w, "a1", "core:create_account", Value::map([("id", s("acct:1")), ("owner", s("person:1"))]));
    assert_eq!(run(&mut w, "p1", "core:produce", Value::map([("account", s("acct:1")), ("resource", s("example:grain")), ("quantity", 8.into())])), Status::Completed);
    // Exceeds max_per_account (10)
    assert_eq!(run(&mut w, "p2", "core:produce", Value::map([("account", s("acct:1")), ("resource", s("example:grain")), ("quantity", 5.into())])), Status::Failed);
    // Debt allowed for credit
    assert_eq!(run(&mut w, "c1", "core:consume", Value::map([("account", s("acct:1")), ("resource", s("example:credit")), ("quantity", 15.into())])), Status::Completed);
    assert_eq!(w.state().accounts["acct:1"].balance("example:credit"), -15);
    w.check_invariants().unwrap();
}

/// Spec 14.1-14.3: Declarative goal evaluation (completion & expiry) and declarative action catalog.
#[test]
fn declarative_goals_and_actions_runtime() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_action(
        &nexus::json::parse(
            r#"{"id":"example:forage_action","command":"core:emit",
                "required_capabilities":["forager"],
                "goal_contribution":500,"expected_benefit":200,"resource_cost":100,
                "parameters":{"event_type":"example:foraged"}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut w = World::create(WorldConfig::new("decl", 1), c).unwrap();
    run(
        &mut w,
        "i1",
        "core:create_individual",
        Value::map([("id", s("person:1")), ("display_name", s("P1")), ("capabilities", Value::List(vec![s("forager")]))]),
    );
    run(
        &mut w,
        "g1",
        "core:set_goal",
        Value::map([("individual", s("person:1")), ("name", s("gather")), ("deadline_tick", 5.into())]),
    );
    // Active goal + forager capability -> declarative action fires automatically in phase 6/7
    assert!(w.events().iter().any(|e| e.event_type == "example:foraged"));
    // Advance past deadline_tick -> goal expires
    w.advance_to(6, None).unwrap();
    assert_eq!(w.state().rec("goals", "goal:person:1:gather").unwrap().get("status"), Some(&s("expired")));
    w.check_invariants().unwrap();
}

/// Spec 20, 21.3, 25: Filtered journal queries, revision-bound cursor pagination, and remaining projections.
#[test]
fn filtered_journal_pagination_and_projections() {
    let mut w = scenario::create(1).unwrap();
    w.advance_to(10, None).unwrap();
    let obs = Observer::unrestricted("test");

    // Filtered journal query
    let filter = edict::EventFilter {
        min_tick: Some(2),
        max_tick: Some(10),
        event_type: Some("commitment.proposed".into()),
        ..Default::default()
    };
    let evs = w.read_events(nexus::journal::WORLD, 0, None, &filter, &obs, 100).unwrap();
    assert!(!evs.events.is_empty());
    assert!(evs.events.iter().all(|e| e.event_type == "commitment.proposed" && e.tick >= 2 && e.tick <= 10));

    // Revision-bound query pagination
    let q = Value::map([("kind", s("entities")), ("limit", 5.into())]);
    let (p1, c1) = w.query_paged(&q, &obs).unwrap();
    assert_eq!(p1.items.len(), 5);
    let cur1 = c1.expect("should have next cursor");
    let (p2, _) = w.query_paged(&Value::map([("kind", s("entities")), ("limit", 5.into()), ("cursor", s(&cur1))]), &obs).unwrap();
    assert_eq!(p2.items.len(), 5);
    assert_ne!(p1.items[0], p2.items[0]);

    // Stale cursor after state advances
    w.step().unwrap();
    let stale = w.query(&Value::map([("kind", s("entities")), ("cursor", s(&cur1))]), &obs);
    assert_eq!(stale.unwrap_err().code, ErrorCode::StaleCursor);

    // Remaining spec 25 projections
    assert!(w.query(&Value::map([("kind", s("active_goals"))]), &obs).is_ok());
    assert!(w.query(&Value::map([("kind", s("scheduled_work"))]), &obs).is_ok());
    assert!(w.query(&Value::map([("kind", s("pending_tasks"))]), &obs).is_ok());
    let changes = w.query(&Value::map([("kind", s("changes_since")), ("cursor", 0.into()), ("limit", 5.into())]), &obs).unwrap();
    assert_eq!(changes.items.len(), 5);
    // Unauthorised observer cannot read scheduled_work
    assert_eq!(
        w.query(&Value::map([("kind", s("scheduled_work"))]), &Observer::scoped("npc", &[])).unwrap_err().code,
        ErrorCode::NotAuthorised
    );
}
