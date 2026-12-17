//! Action definitions and their lifecycle (EDICT §14.2, §15.2–15.4, §19.1; Addendum 01 ED-A019): every field of an
//! action definition is validated and consumed, scheduled actions reserve at start and complete at their due tick
//! (or are interrupted, fail or are cancelled, each with its own effects), external actions are tasks whose result
//! applies the outcome, a rival intent is rejected or deferred by its action, and legal actions are enumerated as
//! the observer may read them.

use edict::{ActionDef, Content, DecisionHook, World, WorldConfig};
use nexus::{ErrorCode, Intent, Observer, Provider, Status, Tick, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn run(w: &mut World, id: &str, ty: &str, p: Value) -> Status {
    w.submit_command(&cmd(id, ty, p)).unwrap();
    w.step().unwrap();
    w.command_status(id).unwrap().status
}

#[derive(Clone)]
struct Hook {
    by_tick: Vec<(Tick, Vec<edict::AutonomousIntent>)>,
    seen: Rc<RefCell<Vec<Value>>>,
}

impl DecisionHook for Hook {
    fn collect(&mut self, view: &dyn Provider, observer: &nexus::Observer, tick: Tick, _budget: usize) -> nexus::Result<Vec<edict::AutonomousIntent>> {
        let page = view.query_at(None, &Value::map([("kind", s("operations")), ("actor", s("person:worker"))]), observer)?;
        self.seen.borrow_mut().push(Value::List(page.items.clone()));
        Ok(self.by_tick.iter().filter(|(t, _)| *t == tick).flat_map(|(_, v)| v.clone()).collect())
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

fn intent(id: &str, action: &str, params: Vec<(&str, Value)>) -> edict::AutonomousIntent {
    edict::AutonomousIntent { intent_id: id.into(), actor_id: "person:worker".into(), action_id: action.into(), parameters: Value::Map(params.into_iter().map(|(k, v)| (k.into(), v)).collect()), priority: 0, due_tick: 0 }
}

/// The actor, its account with ten wood, two sites and a resource; the content is the caller's.
fn world(actions: &str, hook: Option<Hook>, sparse: bool) -> World {
    let mut c = Content::new();
    c.add_resource("example:wood").unwrap();
    for a in nexus::json::parse(actions).unwrap().as_list().unwrap().clone() {
        c.add_action(&a).unwrap();
    }
    let mut cfg = WorldConfig::new("lifecycle", 5);
    cfg.sparse_advancement = sparse;
    let mut w = World::create(cfg, c).unwrap();
    run(&mut w, "w", "core:create_individual", Value::map([("id", s("person:worker")), ("display_name", s("Worker")), ("capabilities", Value::List(vec![s("builder")]))]));
    run(&mut w, "a", "core:create_account", Value::map([("id", s("acct:worker")), ("owner", s("person:worker"))]));
    run(&mut w, "p", "core:produce", Value::map([("account", s("acct:worker")), ("resource", s("example:wood")), ("quantity", 10.into())]));
    for site in ["site:a", "site:b"] {
        run(&mut w, site, "core:create_entity", Value::map([("id", s(site)), ("type", s("site")), ("attrs", Value::map([("ready", true.into()), ("built", false.into()), ("stopped", false.into()), ("retry", false.into())]))]));
    }
    if let Some(hook) = hook {
        w.set_decision_hook(Box::new(hook));
    }
    w
}

const BUILD: &str = r#"{"id":"example:build","command":"core:emit","goal_contribution":500,"required_capabilities":["builder"],
  "parameter_types":{"target":"string"},
  "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"ready"}},{"lit":true}]},
  "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"built","value":{"lit":true}}}],
  "costs":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":1}}],
  "reservations":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":2}}],
  "failure_effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"retry","value":{"lit":true}}}]}"#;

/// ED-R03.T1: every section 14.2 field is validated at load and consumed at execution; an unknown field or a
/// mistyped score term is refused (spec 14.2, 14.3, 21.2).
#[test]
fn ed_r03_t1_action_fields_are_validated_at_load_and_consumed_at_execution() {
    let refused = |why: &str, action: &str| {
        let e = ActionDef::parse(&nexus::json::parse(action).unwrap_or_else(|e| panic!("{why}: {e:?}"))).err().unwrap_or_else(|| panic!("{why} was accepted"));
        assert_eq!(e.code, ErrorCode::InvalidSchema, "{why}: {}", e.message);
    };
    refused("an unknown field", r#"{"id":"example:x","command":"core:emit","mode":"scheduled"}"#);
    refused("a score term of another type", r#"{"id":"example:x","command":"core:emit","goal_contribution":"high"}"#);
    refused("a scheduled action without a duration", r#"{"id":"example:x","command":"core:emit","execution_mode":"scheduled"}"#);
    refused("an unknown execution mode", r#"{"id":"example:x","command":"core:emit","execution_mode":"later"}"#);
    refused("a duration that is not positive", r#"{"id":"example:x","command":"core:emit","execution_mode":"scheduled","duration_ticks":0}"#);
    refused("an unknown parameter type", r#"{"id":"example:x","command":"core:emit","parameter_types":{"target":"place"}}"#);
    refused("targets over a collection expressions may not read", r#"{"id":"example:x","command":"core:emit","targets":{"parameter":"target","collection":"receipts"}}"#);
    refused("an outcome with an unknown field", r#"{"id":"example:x","command":"core:emit","outcomes":[{"name":"a","unless":{"lit":true}}]}"#);
    refused("an unknown rival policy", r#"{"id":"example:x","command":"core:emit","on_rival":"ignore"}"#);
    refused("an interruption policy that is not one", r#"{"id":"example:x","command":"core:emit","interruption_policy":"restart"}"#);
    refused("a cost without a quantity", r#"{"id":"example:x","command":"core:emit","costs":[{"account":{"lit":"acct:worker"},"resource":"example:wood"}]}"#);
    refused("targets with an unknown key", r#"{"id":"example:x","command":"core:emit","targets":{"parameter":"target","collection":"individuals","order":"random"}}"#);
    // A whole world refuses the same content at load.
    let mut c = Content::new();
    assert_eq!(c.add_action(&nexus::json::parse(r#"{"id":"example:x","command":"core:emit","extra":1}"#).unwrap()).err().unwrap().code, ErrorCode::InvalidSchema);

    // Consumed at execution: the parameter types, the permission, the reservations, the costs, the outcome rule.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut all = String::from("[");
    all.push_str(BUILD);
    all.push_str(",");
    all.push_str(r#"{"id":"example:guarded","command":"core:emit","requires_authority":true,"authority_scope":"example:yard","goal_contribution":600,"effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"actor_id"},"key":"guarded","value":{"lit":true}}}]}"#);
    all.push_str(",");
    all.push_str(r#"{"id":"example:report","command":"core:emit","goal_contribution":700,"parameters":{"site":{"lit":"site:a"}},"outcomes":[{"name":"ready","when":{"attr":{"entity":{"lit":"site:b"},"key":"ready"}},"effects":[{"type":"core:set_attr","args":{"entity":{"lit":"site:b"},"key":"reported","value":{"lit":"ready"}}}]},{"name":"otherwise","effects":[{"type":"core:set_attr","args":{"entity":{"lit":"site:b"},"key":"reported","value":{"lit":"otherwise"}}}]}]}"#);
    all.push(']');
    let mut w = world(&all, Some(Hook { by_tick: vec![], seen: seen.clone() }), false);
    // A wrong-typed parameter is refused at execution; a required one must be present.
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h1", "example:build", Value::map([("target", 3.into())])) }).unwrap();
    w.step().unwrap();
    let r = w.command_status("h1").unwrap();
    assert_eq!((r.status.clone(), r.code), (Status::Failed, Some(ErrorCode::InvalidSchema)), "{}", r.message);
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h2", "example:build", Value::map([])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h2").unwrap().code, Some(ErrorCode::InvalidSchema), "a required typed parameter");
    // Permission: without the grant the guarded action is refused and nothing changes.
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h3", "example:guarded", Value::map([])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h3").unwrap().code, Some(ErrorCode::NotAuthorised));
    assert!(w.state().entities["person:worker"].attrs.get("guarded").is_none());
    run(&mut w, "g", "core:grant_authority", Value::map([("id", s("grant:yard")), ("grantor", s("host:test")), ("subject", s("person:worker")), ("action", s("example:guarded")), ("effect", s("allow")), ("scope", s("example:yard"))]));
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h4", "example:guarded", Value::map([])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h4").unwrap().status, Status::Completed, "{}", w.command_status("h4").unwrap().message);
    assert_eq!(w.state().entities["person:worker"].attrs["guarded"], Value::Bool(true));
    // Reservations are checked and released, costs consumed; a cost beyond the balance fails the action.
    let wood = |w: &World| (w.state().accounts["acct:worker"].balance("example:wood"), w.state().accounts["acct:worker"].available("example:wood"));
    assert_eq!(wood(&w), (10, 10));
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h5", "example:build", Value::map([("target", s("site:a"))])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h5").unwrap().status, Status::Completed, "{}", w.command_status("h5").unwrap().message);
    assert_eq!(w.command_status("h5").unwrap().details.get("outcome"), Some(&s("default")));
    assert_eq!(wood(&w), (9, 9), "one wood consumed, the reservation released");
    assert_eq!(w.state().entities["site:a"].attrs["built"], Value::Bool(true));
    // Outcome alternatives: the first whose condition holds names the outcome and supplies the effects.
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h6", "example:report", Value::map([])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h6").unwrap().details.get("outcome"), Some(&s("ready")));
    assert_eq!(w.state().entities["site:b"].attrs["reported"], s("ready"));
    run(&mut w, "notready", "core:set_attr", Value::map([("entity", s("site:b")), ("key", s("ready")), ("value", false.into())]));
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("h7", "example:report", Value::map([])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("h7").unwrap().details.get("outcome"), Some(&s("otherwise")));
    assert_eq!(w.state().entities["site:b"].attrs["reported"], s("otherwise"));
    w.check_invariants().unwrap();
}

/// Spec 14.2 target selection and 14.4: the reference module enumerates one candidate per matching record, in
/// canonical order and at most the limit, and reads the precondition with the binding in place.
#[test]
fn ed_r03_t1_target_selection_enumerates_bindings_in_canonical_order_within_the_limit() {
    let actions = r#"[{"id":"example:patrol","command":"core:emit","goal_contribution":500,"required_capabilities":["builder"],
      "targets":{"parameter":"target","collection":"individuals","where":{"status":"active"},"limit":1},
      "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"ready"}},{"lit":true}]},
      "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"patrolled","value":{"lit":true}}}]}]"#;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut w = world(actions, Some(Hook { by_tick: vec![], seen: seen.clone() }), false);
    // person:extra sorts before person:worker and is not ready: with limit 1 the only binding is not ready and
    // nothing is chosen; with limit 2 the ready binding is chosen.
    run(&mut w, "extra", "core:create_individual", Value::map([("id", s("person:extra")), ("display_name", s("Extra")), ("capabilities", Value::List(vec![s("builder")])), ("attributes", Value::map([("ready", false.into())]))]));
    run(&mut w, "ready", "core:set_attr", Value::map([("entity", s("person:worker")), ("key", s("ready")), ("value", true.into())]));
    run(&mut w, "g", "core:set_goal", Value::map([("individual", s("person:worker")), ("name", s("patrol"))]));
    w.step().unwrap();
    assert!(!w.events().iter().any(|e| e.event_type == "example:patrol"), "the first binding alone is not ready");
    assert!(w.state().entities["person:worker"].attrs.get("patrolled").is_none());
    let wider = actions.replace("\"limit\":1", "\"limit\":2");
    let mut w = world(&wider, Some(Hook { by_tick: vec![], seen }), false);
    run(&mut w, "extra", "core:create_individual", Value::map([("id", s("person:extra")), ("display_name", s("Extra")), ("capabilities", Value::List(vec![s("builder")])), ("attributes", Value::map([("ready", false.into())]))]));
    run(&mut w, "ready", "core:set_attr", Value::map([("entity", s("person:worker")), ("key", s("ready")), ("value", true.into())]));
    run(&mut w, "g", "core:set_goal", Value::map([("individual", s("person:worker")), ("name", s("patrol"))]));
    w.step().unwrap();
    let tick = w.tick();
    let patrols: Vec<&nexus::Event> = w.events().iter().filter(|e| e.event_type == "example:patrol" && e.tick == tick).map(|e| &**e).collect();
    assert_eq!(patrols.len(), 1, "one intent per actor per tick");
    assert_eq!(patrols[0].payload.get("target"), Some(&s("person:worker")), "the binding whose precondition holds");
    assert_eq!(w.state().entities["person:worker"].attrs["patrolled"], Value::Bool(true));
    assert!(w.state().entities["person:extra"].attrs.get("patrolled").is_none());
}

const SCHEDULED: &str = r#"[{"id":"example:build","command":"core:emit","execution_mode":"scheduled","duration_ticks":3,"goal_contribution":500,"required_capabilities":["builder"],
  "parameter_types":{"target":"string"},
  "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"ready"}},{"lit":true}]},
  "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"built","value":{"lit":true}}}],
  "costs":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":1}}],
  "reservations":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":2}}],
  "interruption_effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"stopped","value":{"lit":true}}}],
  "cancellation_effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"cancelled","value":{"lit":true}}}],
  "failure_effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"retry","value":{"lit":true}}}]}]"#;

/// The world at tick 1 with a host command naming the scheduled action queued for tick 2: no decision module,
/// so a sparse world crosses the ticks between the start and the due tick.
fn queued(sparse: bool) -> World {
    let mut w = world(SCHEDULED, None, sparse);
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("i:build", "example:build", Value::map([("target", s("site:a"))])) }).unwrap();
    w
}

fn started(sparse: bool) -> World {
    let mut w = queued(sparse);
    let next = w.tick() + 1;
    w.advance_to(next, None).unwrap();
    w
}

fn wood(w: &World) -> (i64, i64) {
    (w.state().accounts["acct:worker"].balance("example:wood"), w.state().accounts["acct:worker"].available("example:wood"))
}

fn record(w: &World) -> Value {
    w.state().recs("scheduled_actions").map(|(_, r)| r.clone()).next().expect("a scheduled action record")
}

/// ED-R04.T1 and ED-R03.T2 (spec 15.4): a scheduled action reserves its required resources at start and stores
/// its due tick, participants, remaining work, interruption policy and reservation ids; at its due tick it is
/// validated again and completes with its effects, or fails with its failure effects; a deactivated participant
/// interrupts it by its policy; a command cancels it with its cancellation effects; sparse advancement reaches the
/// same state at the due tick; a checkpoint and a replay preserve it.
#[test]
fn ed_r04_t1_scheduled_actions_reserve_at_start_and_end_at_their_due_tick_by_their_policy() {
    let mut dense = started(false);
    let start_tick = dense.tick();
    let due_tick = start_tick + 3;
    assert_eq!(wood(&dense), (10, 8), "two wood reserved at the start, none consumed");
    assert_eq!(dense.command_status("i:build").unwrap().status, Status::Completed, "the intent started the action");
    let r = record(&dense);
    assert_eq!((r.get("action_id").cloned(), r.get("participants").cloned(), r.get("start_tick").cloned(), r.get("due_tick").cloned(), r.get("remaining_work").cloned(), r.get("interruption_policy").cloned(), r.get("status").cloned()), (Some(s("example:build")), Some(Value::List(vec![s("person:worker")])), Some(Value::Int(start_tick)), Some(Value::Int(due_tick)), Some(Value::Int(3)), Some(s("cancel")), Some(s("running"))));
    assert_eq!(r.get("reservations"), Some(&Value::List(vec![Value::map([("account", s("acct:worker")), ("resource", s("example:wood")), ("quantity", 2.into())])])));
    assert!(dense.events().iter().any(|e| e.event_type == "action.scheduled" && e.tick == start_tick && e.payload.get("due_tick") == Some(&Value::Int(due_tick))));
    assert_eq!(dense.state().entities["site:a"].attrs["built"], Value::Bool(false));
    // Not due at the two ticks after the start: the hold stands.
    dense.step().unwrap();
    dense.step().unwrap();
    assert_eq!((dense.tick(), wood(&dense)), (due_tick - 1, (10, 8)));
    // Due: validated again, completed with its effects and costs, the hold released.
    dense.step().unwrap();
    assert_eq!(dense.tick(), due_tick);
    assert_eq!(wood(&dense), (9, 9), "one wood consumed at completion, the hold released");
    assert_eq!(dense.state().entities["site:a"].attrs["built"], Value::Bool(true));
    let r = record(&dense);
    assert_eq!((r.get("status").cloned(), r.get("remaining_work").cloned(), r.get("outcome").cloned(), r.get("end_tick").cloned()), (Some(s("completed")), Some(Value::Int(0)), Some(s("default")), Some(Value::Int(due_tick))));
    let done = dense.events().iter().find(|e| e.event_type == "action.completed").unwrap();
    assert_eq!((done.tick, done.payload.get("outcome").cloned()), (due_tick, Some(s("default"))));
    dense.check_invariants().unwrap();
    // Sparse advancement crosses the two ticks after the start and runs the start and due ticks: the same state.
    let mut sparse = queued(true);
    let result = sparse.advance_to(due_tick, None).unwrap();
    // The start tick, the tick after it (a tick that committed something is always followed by a run, ED-02),
    // and the due tick; the tick between is crossed.
    assert_eq!((result.executed, sparse.tick()), (3, due_tick), "the start tick, its successor and the due tick");
    assert_eq!((sparse.state_hash(), sparse.journal_hash()), (dense.state_hash(), dense.journal_hash()));

    // Interruption by policy cancel: the worker deactivated before the due tick; interruption effects, release.
    let mut w = started(false);
    assert_eq!(run(&mut w, "off", "core:deactivate_individual", Value::map([("individual", s("person:worker"))])), Status::Completed);
    assert_eq!(w.tick(), start_tick + 1);
    assert_eq!(wood(&w), (10, 10), "the hold is released when the action is interrupted");
    assert_eq!(w.state().entities["site:a"].attrs["stopped"], Value::Bool(true), "the interruption effects");
    assert_eq!(w.state().entities["site:a"].attrs["built"], Value::Bool(false), "nothing was built");
    let r = record(&w);
    assert_eq!((r.get("status").cloned(), r.get("remaining_work").cloned()), (Some(s("cancelled")), Some(Value::Int(0))));
    assert!(w.events().iter().any(|e| e.event_type == "action.interrupted" && e.tick == start_tick + 1));
    w.check_invariants().unwrap();

    // Interruption by policy complete: the action completes now, validated again.
    let completing = SCHEDULED.replace("\"interruption_effects\"", "\"interruption_policy\":\"complete\",\n  \"interruption_effects\"");
    let mut w = world(&completing, None, false);
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("i:build", "example:build", Value::map([("target", s("site:a"))])) }).unwrap();
    w.step().unwrap();
    assert_eq!(record(&w).get("interruption_policy"), Some(&s("complete")));
    assert_eq!(run(&mut w, "off", "core:deactivate_individual", Value::map([("individual", s("person:worker"))])), Status::Completed);
    assert_eq!(w.state().entities["site:a"].attrs["built"], Value::Bool(true), "completed by policy");
    assert_eq!(wood(&w), (9, 9));
    assert_eq!(record(&w).get("status"), Some(&s("completed")));
    assert!(w.events().iter().any(|e| e.event_type == "action.interrupted" && e.payload.get("policy") == Some(&s("complete")) && e.payload.get("outcome") == Some(&s("default"))));

    // Failure: the precondition no longer holds at the due tick; failure effects, release, nothing built.
    let mut w = started(false);
    assert_eq!(run(&mut w, "unready", "core:set_attr", Value::map([("entity", s("site:a")), ("key", s("ready")), ("value", false.into())])), Status::Completed);
    w.step().unwrap();
    w.step().unwrap();
    assert_eq!(w.tick(), due_tick);
    assert_eq!(wood(&w), (10, 10), "the hold is released; no cost is paid");
    assert_eq!(w.state().entities["site:a"].attrs["retry"], Value::Bool(true), "the failure effects");
    assert_eq!(w.state().entities["site:a"].attrs["built"], Value::Bool(false));
    let r = record(&w);
    assert_eq!((r.get("status").cloned(), r.get("code").cloned()), (Some(s("failed")), Some(s("PRECONDITION_FAILED"))));
    assert!(w.events().iter().any(|e| e.event_type == "action.failed" && e.tick == due_tick));
    w.check_invariants().unwrap();

    // Cancellation by command before the due tick: cancellation effects, release; a second one is refused.
    let mut w = started(false);
    let id = record(&w).get("id").cloned().unwrap();
    assert_eq!(run(&mut w, "cancel", "core:cancel_scheduled_action", Value::map([("id", id.clone())])), Status::Completed);
    assert_eq!(wood(&w), (10, 10));
    assert_eq!(w.state().entities["site:a"].attrs["cancelled"], Value::Bool(true));
    assert_eq!(record(&w).get("status"), Some(&s("cancelled")));
    assert!(w.events().iter().any(|e| e.event_type == "action.cancelled"));
    assert_eq!(run(&mut w, "again", "core:cancel_scheduled_action", Value::map([("id", id.clone())])), Status::Failed);
    assert_eq!(w.command_status("again").unwrap().code, Some(ErrorCode::InvalidTransition));
    assert_eq!(run(&mut w, "missing", "core:cancel_scheduled_action", Value::map([("id", s("scheduled:999"))])), Status::Failed);
    w.check_invariants().unwrap();

    // A checkpoint while the action runs restores to the same completion, and the log replays to it.
    let mut w = started(false);
    w.step().unwrap();
    let cp = w.export_checkpoint();
    let log = w.command_log().to_vec();
    let mut restored = World::restore(WorldConfig::new("lifecycle", 5), w.content().clone(), &cp).unwrap();
    assert_eq!(restored.state_hash(), w.state_hash());
    for _ in 0..2 {
        w.step().unwrap();
        restored.step().unwrap();
    }
    assert_eq!((w.tick(), restored.tick()), (due_tick, due_tick));
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()), "the restored world completes the action as the uninterrupted one did");
    let replayed = World::replay(WorldConfig::new("lifecycle", 5), w.content().clone(), &log, due_tick).unwrap();
    assert_eq!(replayed.state_hash(), w.state_hash(), "the accepted commands reproduce the run");
}

/// ED-R03.T4 (ED-A019, spec 14.3 step 3): legal actions are enumerated as the observer may read them. Two worlds
/// that differ only in a concealed fact give a scoped observer the same enumeration; an action whose precondition
/// depends on that fact is unknown, never true or false, for that observer; a refusal receipt says the same
/// whether a precondition is false or unknown.
#[test]
fn ed_r03_t4_legal_actions_are_enumerated_as_the_observer_may_read_them() {
    let actions = r#"[{"id":"example:enter","command":"core:emit","goal_contribution":500,"required_capabilities":["builder"],
      "precondition":{"op":"eq","args":[{"record":{"collection":"facts","id":{"lit":"fact:gate_open"},"field":"value"}},{"lit":true}]},
      "effects":[{"type":"core:set_attr","args":{"entity":{"lit":"site:a"},"key":"entered","value":{"lit":true}}}]},
      {"id":"example:rest","command":"core:emit","goal_contribution":300,"required_capabilities":["builder"],"precondition":{"op":"eq","args":[{"lit":1},{"lit":1}]},"effects":[]},
      {"id":"example:fly","command":"core:emit","goal_contribution":900,"required_capabilities":["wings"],"effects":[]},
      {"id":"example:wait","command":"core:emit","execution_mode":"scheduled","duration_ticks":2,"goal_contribution":100,"effects":[]}]"#;
    let build = |gate_open: bool| {
        let mut w = world(actions, Some(Hook { by_tick: vec![], seen: Rc::new(RefCell::new(Vec::new())) }), false);
        run(&mut w, "def", "core:define_fact", Value::map([("predicate", s("example:gate")), ("visibility", s("policy:secret"))]));
        run(&mut w, "fact", "core:assert_fact", Value::map([("id", s("fact:gate_open")), ("subject", s("site:a")), ("predicate", s("example:gate")), ("value", gate_open.into()), ("visibility", s("policy:secret"))]));
        w
    };
    let worker = Observer::scoped("person:worker", &[]);
    let host = Observer::unrestricted("host:test");
    let (open, shut) = (build(true), build(false));
    assert_ne!(open.state_hash(), shut.state_hash(), "the two worlds differ in the concealed fact");
    let as_worker = |w: &World| w.enumerate_operations("person:worker", &worker).unwrap();
    assert_eq!(as_worker(&open), as_worker(&shut), "concealed state alone changes nothing a scoped observer can enumerate");
    let eligibility = |w: &World, observer: &Observer, action: &str| w.enumerate_operations("person:worker", observer).unwrap().into_iter().find(|c| c.get("action") == Some(&s(action))).map(|c| c.get("eligible").cloned()).flatten();
    assert_eq!(eligibility(&open, &worker, "example:enter"), Some(Value::Null), "unknown to the worker");
    assert_eq!(eligibility(&open, &host, "example:enter"), Some(Value::Bool(true)));
    assert_eq!(eligibility(&shut, &host, "example:enter"), Some(Value::Bool(false)));
    assert_eq!(eligibility(&open, &worker, "example:rest"), Some(Value::Bool(true)));
    assert_eq!(eligibility(&open, &worker, "example:fly"), Some(Value::Bool(false)), "a missing capability is the actor's own to know");
    assert_eq!(as_worker(&open).len(), 4, "every action is listed, so the count reveals nothing either");
    // Through the provider contract, and through the C ABI's request shape.
    let q = Value::map([("kind", s("operations")), ("actor", s("person:worker"))]);
    assert_eq!(Provider::query_at(&open, None, &q, &worker).unwrap().items, as_worker(&open));
    assert_eq!(Provider::query_at(&shut, None, &q, &worker).unwrap().items, as_worker(&open));
    // A refusal says the same whether the concealed condition is false or unknown.
    let mut absent = build(false);
    assert_eq!(run(&mut absent, "retract", "core:update_fact", Value::map([("fact", s("fact:gate_open")), ("value", Value::Null)])), Status::Completed);
    let refusal = |w: &World| {
        let mut w = w.clone();
        let mut i = cmd("e", "example:enter", Value::map([]));
        i.actor_ref = Some("person:worker".into());
        w.submit_command(&i).unwrap();
        w.step().unwrap();
        let r = w.command_status("e").unwrap();
        (r.status, r.code, r.message)
    };
    assert_eq!(refusal(&open).0, Status::Completed, "the authoritative resolver commits what in fact holds");
    assert_eq!(refusal(&shut), refusal(&absent), "a false and an unknown precondition refuse alike");
    // Another observer may not enumerate the worker's actions.
    let other = Observer::scoped("person:other", &[]);
    assert_eq!(open.enumerate_operations("person:worker", &other).unwrap_err().code, ErrorCode::NotAuthorised);
}


/// ED-R03.T2 (spec 14.2 external mode, 19.1 step 6): an external action is a task the host carries out, holding
/// the action's reservations; its result names the outcome (or the action's rule chooses it), and that outcome's
/// effects and the action's costs apply as the task completes; a result the rule did not choose is refused and
/// the task stays open.
#[test]
fn ed_r03_t2_external_actions_are_tasks_whose_result_applies_the_chosen_outcome() {
    let actions = r#"[{"id":"example:deliver","command":"core:emit","execution_mode":"external","goal_contribution":500,"required_capabilities":["builder"],
      "parameter_types":{"target":"string"},
      "costs":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":2}}],
      "reservations":[{"account":{"lit":"acct:worker"},"resource":"example:wood","quantity":{"lit":3}}],
      "outcomes":[{"name":"delivered","when":{"attr":{"entity":{"event_field":"target"},"key":"ready"}},"effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"delivered","value":{"lit":true}}}]},
                 {"name":"refused","effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"refused","value":{"lit":true}}}]}]}]"#;
    let mut w = world(actions, None, false);
    let wood = |w: &World| (w.state().accounts["acct:worker"].balance("example:wood"), w.state().accounts["acct:worker"].available("example:wood"));
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("d:1", "example:deliver", Value::map([("target", s("site:a"))])) }).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("d:1").unwrap().status, Status::Completed, "{}", w.command_status("d:1").unwrap().message);
    let (task, record) = w.state().recs("external_tasks").map(|(id, t)| (id.clone(), t.clone())).next().expect("the action became a task");
    assert_eq!((record.get("kind").cloned(), record.get("action_id").cloned(), record.get("subject").cloned(), record.get("participants").cloned(), record.get("status").cloned()), (Some(s("example:deliver")), Some(s("example:deliver")), Some(s("person:worker")), Some(Value::List(vec![s("person:worker")])), Some(s("pending"))));
    assert_eq!(wood(&w), (10, 7), "the task holds the action's reservations; no cost is paid yet");
    assert!(w.state().entities["site:a"].attrs.get("delivered").is_none());
    assert_eq!(run(&mut w, "r:bad", "core:resolve_external_task", Value::map([("task", s(&task)), ("idempotency_key", s("k:bad")), ("result", Value::map([("outcome", s("refused"))]))])), Status::Failed);
    assert_eq!(w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("pending")));
    assert_eq!(wood(&w), (10, 7));
    assert_eq!(run(&mut w, "r:ok", "core:resolve_external_task", Value::map([("task", s(&task)), ("idempotency_key", s("k:ok")), ("result", Value::map([("outcome", s("delivered"))]))])), Status::Completed, "{}", w.command_status("r:ok").unwrap().message);
    assert_eq!(w.state().entities["site:a"].attrs["delivered"], Value::Bool(true));
    assert!(w.state().entities["site:a"].attrs.get("refused").is_none());
    assert_eq!(wood(&w), (8, 8), "two wood consumed, the task's hold released");
    assert_eq!(w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("completed")));
    w.submit_command(&Intent { actor_ref: Some("person:worker".into()), ..cmd("d:2", "example:deliver", Value::map([("target", s("site:b"))])) }).unwrap();
    w.step().unwrap();
    assert_eq!(run(&mut w, "unready", "core:set_attr", Value::map([("entity", s("site:b")), ("key", s("ready")), ("value", false.into())])), Status::Completed);
    let (task2, _) = w.state().recs("external_tasks").map(|(id, t)| (id.clone(), t.clone())).find(|(_, t)| t.get("status") == Some(&s("pending"))).expect("the second task");
    assert_eq!(run(&mut w, "r:refused", "core:resolve_external_task", Value::map([("task", s(&task2)), ("idempotency_key", s("k:2")), ("result", Value::map([("outcome", s("refused"))]))])), Status::Completed);
    assert_eq!(w.state().entities["site:b"].attrs["refused"], Value::Bool(true));
    assert!(w.state().entities["site:b"].attrs.get("delivered").is_none());
    assert_eq!(wood(&w), (6, 6));
    w.check_invariants().unwrap();
}

/// ED-R03.T2 (spec 15.3): when an earlier intent removes the conditions of a later one, the later intent is
/// rejected or deferred by its action's definition; a deferred intent is resolved again at the next tick.
#[test]
fn ed_r03_t2_a_rival_intent_is_rejected_or_deferred_by_its_action() {
    let actions = r#"[{"id":"example:claim","command":"core:emit","goal_contribution":900,"required_capabilities":["builder"],
      "parameter_types":{"target":"string"},
      "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"free"}},{"lit":true}]},
      "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"free","value":{"lit":false}}},{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"claimed_by","value":{"event_field":"actor_id"}}}]},
     {"id":"example:use","command":"core:emit","goal_contribution":500,"required_capabilities":["builder"],
      "parameter_types":{"target":"string"},
      "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"free"}},{"lit":true}]},
      "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"used","value":{"lit":true}}}]},
     {"id":"example:use_later","command":"core:emit","goal_contribution":400,"required_capabilities":["builder"],"on_rival":"defer",
      "parameter_types":{"target":"string"},
      "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"free"}},{"lit":true}]},
      "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"used_later","value":{"lit":true}}}]}]"#;
    let intents = |use_later: bool| {
        let mut v = vec![intent("i:claim", "example:claim", vec![("target", s("site:a"))]), intent("i:use", "example:use", vec![("target", s("site:a"))])];
        if use_later {
            v.push(intent("i:later", "example:use_later", vec![("target", s("site:a"))]));
        }
        v
    };
    let setup = |use_later: bool| {
        let mut w = world(actions, Some(Hook { by_tick: vec![(7, intents(use_later))], seen: Rc::new(RefCell::new(Vec::new())) }), false);
        run(&mut w, "free", "core:set_attr", Value::map([("entity", s("site:a")), ("key", s("free")), ("value", true.into())]));
        w
    };
    // Rejected by the default policy: the rival's condition was removed, the later intent fails for good.
    let mut w = setup(false);
    w.step().unwrap();
    assert_eq!(w.command_status("i:claim").unwrap().status, Status::Completed, "the higher score resolves first");
    assert_eq!(w.state().entities["site:a"].attrs["free"], Value::Bool(false));
    let later = w.command_status("i:use").unwrap();
    assert_eq!((later.status.clone(), later.code), (Status::Failed, Some(ErrorCode::PreconditionFailed)), "rejected");
    assert!(w.state().entities["site:a"].attrs.get("used").is_none());
    w.step().unwrap();
    assert!(w.state().entities["site:a"].attrs.get("used").is_none(), "a rejected intent is not retried");
    // Deferred by its action: the later intent waits, and resolves when the condition holds again.
    let mut w = setup(true);
    w.step().unwrap();
    assert_eq!(w.state().entities["site:a"].attrs["free"], Value::Bool(false));
    assert_eq!(w.command_status("i:later").unwrap_err().code, ErrorCode::UnknownReference, "a deferred intent leaves no receipt yet");
    assert_eq!(w.state().recs("deferred_intents").count(), 1, "it is queued for the next tick");
    w.step().unwrap();
    assert!(w.state().entities["site:a"].attrs.get("used_later").is_none(), "the condition still does not hold: still deferred");
    assert_eq!(w.state().recs("deferred_intents").count(), 1);
    assert_eq!(run(&mut w, "again", "core:set_attr", Value::map([("entity", s("site:a")), ("key", s("free")), ("value", true.into())])), Status::Completed);
    assert_eq!(w.state().entities["site:a"].attrs["used_later"], Value::Bool(true), "resolved at the tick after the condition returned");
    assert_eq!(w.command_status("i:later").unwrap().status, Status::Completed);
    assert_eq!(w.state().recs("deferred_intents").count(), 0);
    w.check_invariants().unwrap();
}
