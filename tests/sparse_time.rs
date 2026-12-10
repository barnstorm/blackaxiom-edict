//! Sparse time advancement (BA-CAR-001 ED-02; EDICT 26: "Apply periodic changes only when due"). `advance_to`
//! computes the next tick at which work is due and, when no work is due in an interval, moves the clock across it;
//! otherwise it advances tick by tick, the reference path (`WorldConfig::sparse_advancement = false`).

use edict::{Content, World, WorldConfig};
use nexus::{json, Intent, Status, Value};
use std::time::Instant;

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn at(mut i: Intent, tick: i64) -> Intent {
    i.effective_tick = Some(tick);
    i
}

fn cfg(sparse: bool) -> WorldConfig {
    let mut c = WorldConfig::new("sparse", 5);
    c.sparse_advancement = sparse;
    c
}

fn account_world(sparse: bool, content: Content) -> World {
    let mut w = World::create(cfg(sparse), content).unwrap();
    assert_eq!(w.submit_command(&cmd("c:e", "core:create_entity", Value::map([("id", "store:a".into()), ("type", "store".into())]))).unwrap().status, Status::Queued);
    assert_eq!(w.submit_command(&cmd("c:a", "core:create_account", Value::map([("id", "account:a".into()), ("owner", "store:a".into())]))).unwrap().status, Status::Queued);
    w.submit_command(&cmd("c:p", "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", 5.into())]))).unwrap();
    w
}

fn produce(id: &str, tick: i64, q: i64) -> Intent {
    at(cmd(id, "core:produce", Value::map([("account", "account:a".into()), ("resource", "example:food".into()), ("quantity", q.into())])), tick)
}

fn order(w: &World) -> Vec<(i64, String, String)> {
    w.events().iter().map(|e| (e.tick, e.event_type.clone(), e.event_id.clone())).collect()
}

/// Scheduled work at ticks 5, 50 and 120 and an interval rule every 7 ticks: the sparse path and the reference
/// path commit the same events in the same order, and the sparse path executes only the boundary ticks and, after
/// each tick that committed something, the tick that reads what it changed.
#[test]
fn sparse_and_reference_advancement_agree() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:weekly","trigger":"scheduled","interval":7,
            "effects":[{"type":"core:produce","args":{"account":"account:a","resource":"example:food","quantity":1}}]}"#,
    ).unwrap()).unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:stock_notice","trigger":"resource.produced",
            "condition":{"op":"ge","args":[{"event_field":"balance"},6]},
            "effects":[{"type":"core:emit","args":{"event_type":"example:stock_high","payload":{"map":{"account":{"event_field":"account"}}}}}]}"#,
    ).unwrap()).unwrap();
    let run = |sparse: bool| {
        let mut w = account_world(sparse, c.clone());
        for t in [5, 50, 120] {
            assert_eq!(w.submit_command(&produce(&format!("p:{t}"), t, 2)).unwrap().status, Status::Queued);
        }
        w.step().unwrap();
        let r = w.advance_to(200, None).unwrap();
        assert!(r.complete);
        (r, w)
    };
    let (rs, sparse) = run(true);
    let (rr, reference) = run(false);
    assert_eq!(sparse.state_hash(), reference.state_hash());
    assert_eq!(sparse.journal_hash(), reference.journal_hash());
    assert_eq!(order(&sparse), order(&reference));
    assert_eq!(sparse.command_log().len(), reference.command_log().len());
    sparse.check_invariants().unwrap();
    // The reference path ran every tick. The sparse path ran the 31 boundaries (7, 14, ..., 196: 28 interval ticks;
    // 5, 50 and 120) and the tick after each tick that committed something: 2 (after the setup tick) and one after
    // every boundary but 49 and 119, whose next tick (50, 120) is a boundary itself. 31 + 1 + 29 = 61.
    assert_eq!((rr.steps, rr.executed), (199, 199));
    assert_eq!((rs.steps, rs.tick), (199, 200));
    assert_eq!(rs.executed, 61, "31 boundaries and 30 ticks that follow a tick that committed");
    assert_eq!(sparse.events().iter().filter(|e| e.event_type == "resource.produced").count(), 3 + 28 + 1);
}

/// ED-02.T2: advancement stops at the next boundary. A command at tick 7 and the rule that fires when the stock
/// reaches its threshold both land exactly there, as in the reference path.
#[test]
fn advancement_stops_at_the_next_boundary() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:low_stock","trigger":"scheduled","interval":3,
            "condition":{"op":"lt","args":[{"balance":{"account":"account:a","resource":"example:food"}},8]},
            "effects":[{"type":"core:emit","args":{"event_type":"example:stock_low","payload":{"map":{"balance":{"balance":{"account":"account:a","resource":"example:food"}}}}}}]}"#,
    ).unwrap()).unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:stock_high","trigger":"resource.produced",
            "condition":{"op":"ge","args":[{"event_field":"balance"},8]},
            "effects":[{"type":"core:emit","args":{"event_type":"example:stock_high"}}]}"#,
    ).unwrap()).unwrap();
    let run = |sparse: bool| {
        let mut w = account_world(sparse, c.clone());
        w.submit_command(&produce("p:7", 7, 3)).unwrap();
        w.step().unwrap();
        let r = w.advance_to(15, None).unwrap();
        (r, w)
    };
    let (rs, sparse) = run(true);
    let (rr, reference) = run(false);
    let ticks_of = |w: &World, ty: &str| -> Vec<i64> { w.events().iter().filter(|e| e.event_type == ty).map(|e| e.tick).collect() };
    // The threshold crossing: the produce at 7 makes the balance 8; the interval rule (every 3) stops emitting
    // `stock_low` from tick 9 on, and the event rule emits `stock_high` at tick 7 itself.
    assert_eq!(ticks_of(&reference, "resource.produced"), vec![1, 7]);
    assert_eq!(ticks_of(&reference, "example:stock_low"), vec![3, 6]);
    assert_eq!(ticks_of(&reference, "example:stock_high"), vec![7]);
    assert_eq!(order(&sparse), order(&reference), "no scheduled event or threshold crossing is omitted or moved");
    assert_eq!(sparse.state_hash(), reference.state_hash());
    assert_eq!(rs.executed, 9, "3, 6, 7, 9, 12 and 15 are boundaries; 2, 4 and 8 follow a tick that committed (1, 3, 7); 5, 10, 11, 13 and 14 are crossed");
    assert_eq!((rs.steps, rs.tick), (14, 15));
    assert_eq!((rr.steps, rr.executed), (14, 14));
}

/// ED-02.T3: the runtime falls back to individual ticks when a component cannot guarantee sparse equivalence: a
/// module that wants every tick (the default), or an undeclared condition that reads the clock or draws.
#[test]
fn a_module_or_an_undeclared_rule_turns_sparse_off() {
    use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};

    /// Counts its decision phases in its persisted state.
    #[derive(Clone)]
    struct Counter {
        every_tick: bool,
        calls: i64,
    }
    impl Module for Counter {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest { id: "test:counter".into(), version: "1".into(), dependencies: vec![], operations: vec![], config_schema_version: 1, state_schema_version: 1, priority: 0 }
        }
        fn handle_phase(&mut self, _ctx: &ModuleContext, phase: &str) -> nexus::Result<Batch> {
            if phase == "decision" {
                self.calls += 1;
            }
            Ok(vec![])
        }
        fn needs_every_tick(&self) -> bool {
            self.every_tick
        }
        fn export_state(&self) -> Value {
            Value::map([("calls", self.calls.into())])
        }
        fn restore_state(&mut self, s: &Value) -> nexus::Result<()> {
            self.calls = s.get("calls").and_then(Value::as_int).unwrap_or(0);
            Ok(())
        }
        fn boxed_clone(&self) -> Box<dyn Module> {
            Box::new(self.clone())
        }
    }
    let calls = |w: &World| w.state().rec("module_state", "test:counter").and_then(|s| s.get("state")).and_then(|s| s.get("calls")).and_then(Value::as_int).unwrap();
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let with_module = |every_tick: bool| {
        let mut w = account_world(true, c.clone());
        w.attach_modules(ModuleRegistry::load(vec![(Box::new(Counter { every_tick, calls: 0 }), Value::Null)]).unwrap()).unwrap();
        w.submit_command(&produce("p:7", 7, 1)).unwrap();
        w
    };
    // A module that wants every tick (the default) forbids skipping: every tick runs and the module sees each.
    let mut w = with_module(true);
    w.step().unwrap();
    let r = w.advance_to(100, None).unwrap();
    assert_eq!((r.steps, r.executed, r.tick), (99, 99, 100));
    assert_eq!(calls(&w), 100, "the module's decision phase ran at every tick, the setup tick included");
    // A module that says it does not need every tick lets the clock skip idle ticks.
    let mut w = with_module(false);
    w.step().unwrap();
    let r = w.advance_to(100, None).unwrap();
    assert_eq!((r.steps, r.executed, r.tick), (99, 3, 100));
    assert_eq!(calls(&w), 4, "the setup tick, the boundary at 7, and the tick after each (2 and 8)");
    assert_eq!(w.events().iter().map(|e| e.tick).collect::<Vec<_>>(), vec![1, 1, 1, 7]);

    // An undeclared condition: an action whose precondition reads the clock, with an actor pursuing a goal, is due
    // every tick; the world runs tick by tick.
    let mut c2 = Content::new();
    c2.add_resource("example:food").unwrap();
    c2.add_action(&json::parse(
        r#"{"id":"example:tick_watch","command":"core:emit","precondition":{"op":"eq","args":[{"event_field":"tick"},7]},"parameters":{"event_type":"example:watched"}}"#,
    ).unwrap()).unwrap();
    let mut w = account_world(true, c2.clone());
    w.submit_command(&cmd("c:i", "core:create_individual", Value::map([("id", "person:a".into()), ("display_name", "A".into())]))).unwrap();
    w.step().unwrap();
    w.submit_command(&cmd("c:g", "core:set_goal", Value::map([("individual", "person:a".into()), ("name", "example:watch".into())]))).unwrap();
    w.step().unwrap();
    let r = w.advance_to(20, None).unwrap();
    assert_eq!((r.executed, r.tick), (18, 20), "a clock-reading precondition with an actor is due every tick");
    assert_eq!(w.events().iter().filter(|e| e.event_type == "example:watched").map(|e| e.tick).collect::<Vec<_>>(), vec![7]);
    // The same content with the goal ended: nothing reads the clock, and the clock skips.
    w.submit_command(&cmd("c:g2", "core:set_goal", Value::map([("individual", "person:a".into()), ("name", "example:watch".into()), ("status", "cancelled".into())]))).unwrap();
    w.step().unwrap();
    let r = w.advance_to(40, None).unwrap();
    assert_eq!((r.executed, r.tick), (1, 40), "the tick after the cancellation runs; the rest are crossed");
}

/// ED-02.T4: a sparse workload meets its budget and shows a measured reduction in work. Two boundaries in a
/// thousand ticks: four ticks executed against 999 (2, after the setup tick; the boundary at 500 and the tick
/// after it; the boundary at 1000), in no more time than the reference path's.
#[test]
fn a_sparse_advance_executes_four_ticks_for_a_thousand() {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    let run = |sparse: bool| {
        let mut w = account_world(sparse, c.clone());
        w.submit_command(&produce("p:500", 500, 1)).unwrap();
        w.submit_command(&produce("p:1000", 1000, 1)).unwrap();
        w.step().unwrap();
        let t = Instant::now();
        let r = w.advance_to(1000, None).unwrap();
        (r, t.elapsed(), w)
    };
    let (rs, ts, sparse) = run(true);
    let (rr, tr, reference) = run(false);
    assert_eq!((rs.executed, rr.executed), (4, 999));
    assert_eq!((rs.steps, rs.tick, rs.complete), (999, 1000, true));
    assert_eq!((sparse.state_hash(), sparse.journal_hash()), (reference.state_hash(), reference.journal_hash()));
    assert_eq!(order(&sparse), order(&reference));
    // Budget (BUDGETS.md, ED-02.T4): at most four executed ticks, and at most a tenth of the reference path's time
    // in the same process (the measured ratio is between a fiftieth and a hundredth).
    assert!(ts * 10 <= tr, "sparse {:?} exceeds a tenth of the reference {:?}", ts, tr);
    eprintln!("sparse {:?} ({} ticks executed) against reference {:?} ({} ticks)", ts, rs.executed, tr, rr.executed);
}

/// ED-02.T2 and T3: a tick that committed something is not followed by a crossing. What a tick changes in its late
/// phases (resolution, reactions, projections) is read by the next tick's earlier phases, and that work has no due
/// tick: a goal whose condition a reaction made true is completed by the next decision phase, and a projection that
/// reads one defined after it takes the new value one tick later. Sparse advancement runs that next tick, as the
/// reference path does, and crosses only after a tick that committed nothing.
#[test]
fn a_change_late_in_a_tick_is_followed_by_the_tick_that_reads_it() {
    // A goal that is met when the stock reaches 8, and a rule that tops the stock up by 2 in the reaction phase (8)
    // of the tick a delivery of 1 lands. The decision phase (6) of that tick sees 5 + 1 = 6; the stock is 8 only
    // after it, so the goal is completed by the decision phase of the tick after.
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:top_up","trigger":"resource.produced",
            "condition":{"op":"eq","args":[{"event_field":"quantity"},1]},
            "effects":[{"type":"core:produce","args":{"account":"account:a","resource":"example:food","quantity":2}}]}"#,
    ).unwrap()).unwrap();
    let run = |sparse: bool| {
        let mut w = account_world(sparse, c.clone());
        w.submit_command(&cmd("c:i", "core:create_individual", Value::map([("id", "person:a".into()), ("display_name", "A".into())]))).unwrap();
        w.submit_command(&cmd("c:g", "core:set_goal", Value::map([
            ("individual", "person:a".into()),
            ("name", "example:stocked".into()),
            ("condition", json::parse(r#"{"op":"ge","args":[{"balance":{"account":"account:a","resource":"example:food"}},8]}"#).unwrap()),
        ]))).unwrap();
        w.submit_command(&produce("p:7", 7, 1)).unwrap();
        w.step().unwrap();
        let r = w.advance_to(40, None).unwrap();
        (r, w)
    };
    let (rs, sparse) = run(true);
    let (_, reference) = run(false);
    let ticks_of = |w: &World, ty: &str| -> Vec<i64> { w.events().iter().filter(|e| e.event_type == ty).map(|e| e.tick).collect() };
    assert_eq!(ticks_of(&reference, "resource.produced"), vec![1, 7, 7], "the delivery of 1 and the rule's 2 at tick 7: 5 + 1 + 2 = 8");
    assert_eq!(ticks_of(&reference, "goal.completed"), vec![8], "the reference path completes the goal at the tick after the reaction");
    assert_eq!(ticks_of(&sparse, "goal.completed"), vec![8], "the sparse path does not cross the tick that reads the reaction's change");
    assert_eq!(order(&sparse), order(&reference));
    assert_eq!((sparse.state_hash(), sparse.journal_hash()), (reference.state_hash(), reference.journal_hash()));
    assert!(rs.executed < 10, "the idle ticks are still crossed: {} executed of 39", rs.executed);

    // A projection that reads one defined after it: `seen` takes `stock`'s value of the tick before.
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_projection(&json::parse(r#"{"id":"example:seen","expr":{"projection":"example:stock"}}"#).unwrap()).unwrap();
    c.add_projection(&json::parse(r#"{"id":"example:stock","expr":{"balance":{"account":"account:a","resource":"example:food"}}}"#).unwrap()).unwrap();
    let run = |sparse: bool| {
        let mut w = account_world(sparse, c.clone());
        w.submit_command(&produce("p:7", 7, 1)).unwrap();
        w.step().unwrap();
        let r = w.advance_to(40, None).unwrap();
        (r, w)
    };
    let (rs, sparse) = run(true);
    let (_, reference) = run(false);
    assert_eq!(reference.projection("example:seen"), Value::Int(6));
    assert_eq!(reference.state().rec("projections", "example:seen").and_then(|p| p.get("tick")), Some(&Value::Int(8)), "the reference path settles it at tick 8");
    assert_eq!(sparse.projection("example:seen"), Value::Int(6), "the sparse path settles it too");
    assert_eq!(sparse.state_hash(), reference.state_hash());
    assert!(rs.executed < 10, "the idle ticks are still crossed: {} executed of 39", rs.executed);
}
