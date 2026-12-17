//! Relationship changes record their cause and the change applied (spec 11.2, 11.1; ARCHITECTURE.md,
//! "specified and not built": "Relationship changes made by rules on committed events, recording the cause").
//!
//! Spec 11.2 step 6: "Record the cause and actual applied change." The cause has two parts: the event on whose
//! account the change was made (`cause_event_ids`, spec 20), named by a command or an intent in its
//! `cause_event_id` parameter (the intent field of spec 15.1) and by a rule's trigger; and what made the change
//! (the event's `reason`: command, intent, rule, decay). Reciprocal changes happen only through an explicit rule
//! (spec 11.2, AT-09), and decay is applied with an event.

use edict::*;
use nexus::{ErrorCode, Intent, Status, Tick, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

/// ED-R03.T6 (spec 11.1, 11.2; rule 2): EDICT keeps two relationship stores, and this is the boundary the
/// owner is asked about (OWNER ED-R03.T6). State.relationships is authoritative for the existence and kind of
/// a directed edge and its attributes; the records of collection relationship_dimensions are authoritative for
/// the values of defined dimensions between two individuals. No write reaches both: relating two individuals
/// writes no dimension, setting a dimension writes no edge, and each command changes only its own store.
#[test]
fn ed_r03_t6_two_relationship_stores_each_authoritative_for_its_own_records_and_no_write_reaches_both() {
    let mut t = T::empty();
    assert_eq!(t.run("core:define_dimension", Value::map([("name", s("duel:trust")), ("min", 0.into()), ("max", 10.into()), ("initial", 2.into())])), Status::Completed);
    for who in ["person:a", "person:b"] {
        assert_eq!(t.run("core:create_individual", Value::map([("id", s(who)), ("display_name", s(who))])), Status::Completed);
    }
    let stores = |t: &T| (t.w.state().relationships.len(), t.w.state().recs("relationship_dimensions").count());
    let diagnostics = |t: &T| {
        let d = edict::diagnostics::counters(&t.w);
        (d.get("relationships").and_then(Value::as_int), d.get("relationship_dimensions").and_then(Value::as_int))
    };
    assert_eq!((stores(&t), diagnostics(&t)), ((0, 0), (Some(0), Some(0))));
    // An edge: the edge store grows, the dimension store does not.
    assert_eq!(t.run("core:relate", Value::map([("id", s("rel:1")), ("kind", s("duel:ally")), ("from", s("person:a")), ("to", s("person:b"))])), Status::Completed);
    assert_eq!(stores(&t), (1, 0));
    assert_eq!(nexus::Provider::query_at(&t.w, None, &nexus::SharedQuery::Relationship { from: "person:a".into(), to: "person:b".into(), dimension: "duel:trust".into() }.to_value(), &nexus::Observer::unrestricted("t")).unwrap().items[0].get("value"), Some(&Value::Int(2)), "an absent dimension reads as its initial value");
    // A dimension: the dimension store grows, the edge store does not.
    assert_eq!(t.run("core:set_dimension", Value::map([("from", s("person:a")), ("to", s("person:b")), ("dimension", s("duel:trust")), ("value", 7.into())])), Status::Completed);
    assert_eq!((stores(&t), diagnostics(&t)), ((1, 1), (Some(1), Some(1))));
    assert_eq!(t.w.state().relationships.len(), 1, "setting a dimension writes no edge: the one edge is the related one");
    assert!(t.w.events().iter().any(|e| e.event_type == "relationship.dimension_changed" && e.subject_ids == vec!["person:a".to_string(), "person:b".to_string()]));
    // Removing the edge leaves the dimension values: they are the record of the pair (spec 11.2: an absent
    // edge reads as its initial value, so a stored value is a record in its own right).
    assert_eq!(t.run("core:unrelate", Value::map([("id", s("rel:1"))])), Status::Completed);
    assert_eq!(stores(&t), (0, 1));
    assert_eq!(t.run("core:relate", Value::map([("id", s("rel:2")), ("kind", s("duel:ally")), ("from", s("person:a")), ("to", s("person:b"))])), Status::Completed);
    // Archiving an individual removes its edges and keeps the dimension records, which are history.
    assert_eq!(t.run("core:deactivate_individual", Value::map([("individual", s("person:b"))])), Status::Completed);
    assert_eq!(t.run("core:archive_individual", Value::map([("individual", s("person:b"))])), Status::Completed);
    assert_eq!(stores(&t), (0, 1), "core:archive_individual removes the edges and keeps the dimension record as history");
    t.w.check_invariants().unwrap();
}

struct T {
    w: World,
    n: usize,
}

impl T {
    fn new(content: Content) -> T {
        T { w: World::create(WorldConfig::new("causes", 7), content).unwrap(), n: 0 }
    }

    fn empty() -> T {
        T::new(Content::new())
    }

    fn from_rules(rules: &[&str]) -> T {
        let mut c = Content::new();
        for r in rules {
            c.add_rule(&nexus::json::parse(r).unwrap()).unwrap();
        }
        T::new(c)
    }

    fn run(&mut self, ty: &str, p: Value) -> Status {
        self.n += 1;
        self.id_run(&format!("op{}", self.n), ty, p)
    }

    fn id_run(&mut self, id: &str, ty: &str, p: Value) -> Status {
        let r = self.w.submit_command(&cmd(id, ty, p)).unwrap();
        if r.status == Status::Rejected {
            return Status::Rejected;
        }
        self.w.step().unwrap();
        self.w.command_status(id).unwrap().status
    }

    fn emit(&mut self, ty: &str, payload: Value) -> Vec<String> {
        let id = format!("emit{}", payload.get("n").and_then(Value::as_int).unwrap_or(0));
        assert_eq!(self.id_run(&id, "core:emit", Value::map([("event_type", s(ty)), ("payload", payload)])), Status::Completed);
        self.w.command_status(&id).unwrap().event_refs.clone()
    }

    fn individual(&mut self, id: &str) -> String {
        assert_eq!(self.run("core:create_individual", Value::map([("id", s(id)), ("display_name", s(id))])), Status::Completed);
        self.last("individual.created", |p| p.get("id") == Some(&s(id))).unwrap().event_id.clone()
    }

    fn events_of(&self, ty: &str) -> Vec<&nexus::Event> {
        self.w.events().iter().filter(|e| e.event_type == ty).map(|e| &**e).collect()
    }

    fn last(&self, ty: &str, f: impl Fn(&Value) -> bool) -> Option<&nexus::Event> {
        self.events_of(ty).into_iter().rev().find(|e| f(&e.payload))
    }

    fn last_payload(&self, ty: &str) -> Value {
        self.events_of(ty).last().unwrap_or_else(|| panic!("no {ty} event")).payload.clone()
    }

    fn dim(&self, name: &str, from: &str, to: &str) -> Option<i64> {
        self.w.state().rec("relationship_dimensions", &format!("dim:{name}:{from}>{to}")).and_then(|r| r.get("value")).and_then(Value::as_int)
    }
}

fn define_trust(min: i64, max: i64, initial: i64, decay: i64) -> Value {
    Value::map([("name", s("trust")), ("min", min.into()), ("max", max.into()), ("initial", initial.into()), ("decay", decay.into())])
}

fn set(from: &str, to: &str, value: i64) -> Value {
    Value::map([("from", s(from)), ("to", s(to)), ("dimension", s("trust")), ("value", value.into())])
}

/// Spec 11.2 steps 5-6: the change is clamped, and the event says what it was before, what it is now, the change
/// actually applied and who made it.
#[test]
fn a_dimension_change_records_the_earlier_value_and_the_change_applied() {
    let mut t = T::empty();
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", define_trust(0, 1000, 100, 0)), Status::Completed);
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 600)), Status::Completed);
    let e = t.last_payload("relationship.dimension_changed");
    assert_eq!(e.get("from"), Some(&s("person:a")), "the event names the direction");
    assert_eq!(e.get("to"), Some(&s("person:b")));
    assert_eq!(e.get("dimension"), Some(&s("trust")));
    assert_eq!(e.get("previous"), Some(&Value::Int(100)), "an absent edge starts at the initial value");
    assert_eq!(e.get("value"), Some(&Value::Int(600)));
    assert_eq!(e.get("change"), Some(&Value::Int(500)));
    assert_eq!(e.get("reason"), Some(&s("command")), "a host command made the change");
    assert!(t.events_of("relationship.dimension_changed")[0].cause_event_ids.is_empty(), "a command that names no cause has none");
    // Clamped to the bound: the applied change is what was applied, not what was asked.
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 1500)), Status::Completed);
    let e = t.last_payload("relationship.dimension_changed");
    assert_eq!((e.get("previous"), e.get("value"), e.get("change")), (Some(&Value::Int(600)), Some(&Value::Int(1000)), Some(&Value::Int(400))));
    // Setting the value it already has applies no change, and says so.
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 1000)), Status::Completed);
    let e = t.last_payload("relationship.dimension_changed");
    assert_eq!(e.get("change"), Some(&Value::Int(0)));
    // The shared vocabulary says the same about the event as the engine commits.
    let v = edict::builtin_vocabulary();
    let fields: Vec<Value> = v.get(nexus::SymbolKind::Event, "relationship.dimension_changed").unwrap().definition.get("fields").and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").unwrap().clone()).collect();
    let declared: std::collections::BTreeSet<String> = fields.iter().map(|f| f.as_str().unwrap().to_string()).collect();
    let committed: std::collections::BTreeSet<String> = e.as_map().unwrap().keys().map(|k| k.to_string()).collect();
    assert_eq!(declared, committed);
    t.w.check_invariants().unwrap();
}

/// Spec 15.1 and 20: a command or an intent names the event that caused it in `cause_event_id`, and every event
/// it commits carries that cause. A cause that is not yet committed is refused, never guessed.
#[test]
fn a_command_or_an_intent_names_its_cause_and_an_uncommitted_cause_is_refused() {
    let mut c = Content::new();
    c.add_action(&snub_action()).unwrap();
    let mut t = T::new(c);
    let a = t.individual("person:a");
    let b = t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", define_trust(0, 1000, 0, 0)), Status::Completed);
    assert_eq!(t.id_run("caused", "core:set_dimension", caused("person:a", "person:b", 600, &b)), Status::Completed);
    let evs = t.events_of("relationship.dimension_changed");
    assert_eq!(evs.last().unwrap().cause_event_ids, vec![b.clone()], "the command's events name their cause");
    // A forward reference (no such event yet) is refused at submission.
    let r = t.w.submit_command(&cmd("forward", "core:set_dimension", caused("person:a", "person:b", 700, "event:9999"))).unwrap();
    assert_eq!(r.status, Status::Rejected);
    assert_eq!(r.code, Some(ErrorCode::UnknownReference), "{}", r.message);
    let r = t.w.submit_command(&cmd("malformed", "core:set_dimension", caused("person:a", "person:b", 700, "not-an-event"))).unwrap();
    assert_eq!((r.status, r.code), (Status::Rejected, Some(ErrorCode::InvalidSchema)));
    assert_eq!(t.dim("trust", "person:a", "person:b"), Some(600), "a refused command changes nothing");

    // An actor's intent through the phase-6 hook: the intent's cause and the intent's reason.
    t.w.set_decision_hook(Box::new(Snub { toward: "person:b".into(), cause: a.clone() }));
    let tick = t.w.tick() + 1;
    t.w.step().unwrap();
    let ev = t.last("relationship.dimension_changed", |p| p.get("reason") == Some(&s("intent"))).expect("an intent's change");
    assert_eq!(ev.cause_event_ids, vec![a.clone()]);
    assert_eq!(ev.actor_id.as_deref(), Some("person:a"));
    assert_eq!(ev.tick, tick);
    assert_eq!((ev.payload.get("previous"), ev.payload.get("change")), (Some(&Value::Int(600)), Some(&Value::Int(-50))));
    assert_eq!(t.dim("trust", "person:a", "person:b"), Some(550));
    t.w.check_invariants().unwrap();
}

/// `core:set_dimension` with a cause, as a host submits it.
fn caused(from: &str, to: &str, value: i64, cause: &str) -> Value {
    Value::map([("from", s(from)), ("to", s(to)), ("dimension", s("trust")), ("value", value.into()), ("cause_event_id", s(cause))])
}

/// A content action an autonomous intent can name: lowers the actor's trust in `toward` by 50.
fn snub_action() -> Value {
    nexus::json::parse(
        r#"{"id":"example:snub","command":"core:set_dimension",
            "parameters":{"from":{"event_field":"actor_id"},"to":{"event_field":"toward"},"dimension":"trust",
                          "value":{"op":"sub","args":[{"dimension":{"from":{"event_field":"actor_id"},"to":{"event_field":"toward"},"name":"trust"}},50]}}}"#,
    ).unwrap()
}

#[derive(Clone)]
struct Snub {
    toward: String,
    cause: String,
}

impl DecisionHook for Snub {
    fn collect(&mut self, _view: &dyn nexus::Provider, _observer: &nexus::Observer, tick: Tick, _budget: usize) -> nexus::Result<Vec<AutonomousIntent>> {
        Ok(vec![AutonomousIntent {
            intent_id: format!("snub:{tick}"),
            actor_id: "person:a".into(),
            action_id: "example:snub".into(),
            parameters: Value::map([("toward", s(&self.toward)), ("cause_event_id", s(&self.cause))]),
            priority: 0,
            due_tick: tick,
        }])
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

/// Spec 11.2 steps 1-2: a rule reacts to a committed event; its change names that event as its cause and says a
/// rule made it.
#[test]
fn a_rules_change_names_the_event_that_triggered_it() {
    let mut t = T::from_rules(&[r#"{"id":"example:slight","trigger":"example:slighted",
        "effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"by"},"to":{"event_field":"of"},"dimension":"trust",
            "value":{"op":"sub","args":[{"dimension":{"from":{"event_field":"by"},"to":{"event_field":"of"},"name":"trust"}},{"event_field":"amount"}]}}}]}"#]);
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", define_trust(0, 1000, 500, 0)), Status::Completed);
    let slighted = t.emit("example:slighted", Value::map([("by", s("person:a")), ("of", s("person:b")), ("amount", 80.into()), ("n", 1.into())]));
    let ev = t.last_payload("relationship.dimension_changed");
    assert_eq!(ev.get("reason"), Some(&s("rule")));
    let e = t.last("relationship.dimension_changed", |_| true).unwrap();
    assert_eq!(e.cause_event_ids, slighted, "the rule's event is caused by the event that triggered it");
    assert_eq!((ev.get("previous"), ev.get("value"), ev.get("change")), (Some(&Value::Int(500)), Some(&Value::Int(420)), Some(&Value::Int(-80))));
    t.w.check_invariants().unwrap();
}

/// Spec 11.2: "Apply decay at configured intervals." Decay is a change like any other: it is committed with an
/// event that says decay made it, from what, to what.
#[test]
fn decay_changes_a_dimension_with_an_event_that_says_so() {
    let mut t = T::empty();
    // All in one tick: two individuals, a dimension that decays by 10 a tick, one edge away from its initial
    // value and one edge at it. The decay of tick 1 runs in phase 4, after the commands of phase 2.
    for (i, (ty, p)) in [
        ("core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("a"))])),
        ("core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("b"))])),
        ("core:create_individual", Value::map([("id", s("person:c")), ("display_name", s("c"))])),
        ("core:define_dimension", define_trust(0, 1000, 0, 10)),
        ("core:set_dimension", set("person:a", "person:b", 100)),
        ("core:set_dimension", set("person:b", "person:c", 0)),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("setup:{i}");
        assert_eq!(t.w.submit_command(&cmd(&id, ty, p)).unwrap().status, Status::Queued);
    }
    t.w.step().unwrap();
    assert_eq!(t.w.tick(), 1);
    let decayed: Vec<&nexus::Event> = t.events_of("relationship.dimension_changed");
    assert_eq!(decayed.len(), 3, "two commands, then the decay of the one edge away from its initial value");
    let e = decayed.last().unwrap();
    assert_eq!(e.tick, 1, "decay runs in the tick's periodic phase");
    let p = &e.payload;
    assert_eq!(p.get("reason"), Some(&s("decay")));
    assert_eq!((p.get("from"), p.get("to")), (Some(&s("person:a")), Some(&s("person:b"))));
    assert_eq!((p.get("previous"), p.get("value"), p.get("change")), (Some(&Value::Int(100)), Some(&Value::Int(90)), Some(&Value::Int(-10))));
    assert!(e.cause_event_ids.is_empty(), "decay is caused by time, not an event");
    assert_eq!(t.dim("trust", "person:a", "person:b"), Some(90));
    t.w.step().unwrap();
    assert_eq!(t.dim("trust", "person:a", "person:b"), Some(80));
    let last = t.last_payload("relationship.dimension_changed");
    assert_eq!((last.get("previous"), last.get("value"), last.get("change"), last.get("reason")), (Some(&Value::Int(90)), Some(&Value::Int(80)), Some(&Value::Int(-10)), Some(&s("decay"))));
    // The other edge never decays and never gets an event.
    assert_eq!(t.events_of("relationship.dimension_changed").len(), 4);
    t.w.check_invariants().unwrap();
}

/// Spec 11.2: "Support reciprocal changes only through explicit rules." AT-09: B's relationship to A changes
/// only if an explicit rule applies. The rule is written with the operators that exist: it mirrors a change onto
/// the reverse edge, and it does not mirror its own (its own changes carry the reason `rule`).
#[test]
fn a_reciprocal_change_happens_only_through_an_explicit_rule() {
    // Without a rule: nothing reciprocal (AT-09).
    let mut t = T::empty();
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", define_trust(0, 1000, 0, 0)), Status::Completed);
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 600)), Status::Completed);
    assert_eq!(t.dim("trust", "person:a", "person:b"), Some(600));
    assert!(t.w.state().rec("relationship_dimensions", "dim:trust:person:b>person:a").is_none(), "no edge is created until a rule or input requires one");

    // With an explicit rule: the mirror is applied in the same tick, caused by the change it mirrors.
    let mirror = r#"{"id":"example:mirrored_trust","trigger":"relationship.dimension_changed",
        "condition":{"op":"and","args":[{"op":"eq","args":[{"event_field":"dimension"},"trust"]},
                                       {"op":"eq","args":[{"event_field":"reason"},"command"]}]},
        "effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"to"},"to":{"event_field":"from"},"dimension":"trust",
            "value":{"op":"add","args":[{"dimension":{"from":{"event_field":"to"},"to":{"event_field":"from"},"name":"trust"}},{"event_field":"change"}]}}}]}"#;
    let mut t = T::from_rules(&[mirror]);
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", define_trust(0, 1000, 0, 0)), Status::Completed);
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 600)), Status::Completed);
    assert_eq!(t.dim("trust", "person:b", "person:a"), Some(600), "the explicit rule mirrors the change");
    let evs = t.events_of("relationship.dimension_changed");
    assert_eq!(evs.len(), 2, "the change and its mirror: the rule does not mirror its own change");
    assert_eq!(evs[0].payload.get("reason"), Some(&s("command")));
    assert_eq!(evs[1].payload.get("reason"), Some(&s("rule")));
    assert_eq!(evs[1].cause_event_ids, vec![evs[0].event_id.clone()]);
    // A further change is mirrored by its change, not overwritten.
    assert_eq!(t.run("core:set_dimension", set("person:a", "person:b", 700)), Status::Completed);
    assert_eq!((t.dim("trust", "person:a", "person:b"), t.dim("trust", "person:b", "person:a")), (Some(700), Some(700)));
    // A change made by a rule is not mirrored again.
    assert_eq!(t.events_of("relationship.dimension_changed").len(), 4);
    // A change of another dimension is not mirrored.
    assert_eq!(t.run("core:define_dimension", Value::map([("name", s("fear")), ("min", 0.into()), ("max", 1000.into()), ("initial", 0.into())])), Status::Completed);
    assert_eq!(t.run("core:set_dimension", Value::map([("from", s("person:a")), ("to", s("person:b")), ("dimension", s("fear")), ("value", 50.into())])), Status::Completed);
    assert!(t.w.state().rec("relationship_dimensions", "dim:fear:person:b>person:a").is_none());
    t.w.check_invariants().unwrap();
}
