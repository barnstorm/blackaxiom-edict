//! An autonomous intent may name a content action definition (base spec 14.2-14.3). Phase 7 checks the actor's
//! capabilities and the action's precondition against authoritative state, in order, so an intent whose conditions
//! an earlier intent removed is rejected; then it commits the action's command and its own effects together.
//! Content rules may still react to the action's event in phase 8.

use edict::*;
use nexus::{json, Intent, Status, Tick, Value};

#[derive(Clone)]
struct Hook {
    by_tick: Vec<(Tick, Vec<AutonomousIntent>)>,
}

impl DecisionHook for Hook {
    fn collect(&mut self, _view: &dyn nexus::Provider, _observer: &nexus::Observer, tick: Tick, _budget: usize) -> nexus::Result<Vec<AutonomousIntent>> {
        Ok(self.by_tick.iter().filter(|(t, _)| *t == tick).flat_map(|(_, v)| v.clone()).collect())
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn intent(id: &str, actor: &str, target: &str) -> AutonomousIntent {
    AutonomousIntent { intent_id: id.into(), actor_id: actor.into(), action_id: "example:seize".into(), parameters: Value::map([("target", s(target))]), priority: 0, due_tick: 0 }
}

/// Seizing a store: allowed while the store is unguarded. The action itself marks it guarded; a rule reacts by
/// recording who holds it.
fn world(hook: Hook) -> World {
    let mut c = Content::new();
    c.add_action(&json::parse(
        r#"{"id":"example:seize","command":"core:emit",
            "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"guarded"}},{"lit":false}]},
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"guarded","value":{"lit":true}}}]}"#,
    ).unwrap())
    .unwrap();
    c.add_rule(&json::parse(
        r#"{"id":"example:seized","trigger":"example:seize",
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"held_by","value":{"event_field":"actor_id"}}}]}"#,
    ).unwrap())
    .unwrap();
    let mut w = World::create(WorldConfig::new("seize", 3), c).unwrap();
    for (i, (ty, p)) in [
        ("core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))])),
        ("core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
        ("core:create_entity", Value::map([("id", s("store:1")), ("type", s("store")), ("attrs", Value::map([("guarded", false.into())]))])),
    ]
    .into_iter()
    .enumerate()
    {
        w.submit_command(&cmd(&format!("setup:{i}"), ty, p)).unwrap();
    }
    w.step().unwrap();
    w.set_decision_hook(Box::new(hook));
    w
}

#[test]
fn a_content_action_runs_when_its_precondition_holds_and_a_later_rival_is_refused() {
    let mut w = world(Hook { by_tick: vec![(2, vec![intent("intent:a", "person:a", "store:1"), intent("intent:b", "person:b", "store:1")])] });
    w.step().unwrap();
    assert_eq!(w.command_status("intent:a").unwrap().status, Status::Completed);
    assert_eq!(w.state().entities["store:1"].attrs["guarded"], Value::Bool(true), "the action's own effect");
    assert_eq!(w.state().entities["store:1"].attrs["held_by"], s("person:a"), "a content rule reacted to the action");
    let seized = w.events().iter().find(|e| e.event_type == "example:seize").expect("the action's event");
    assert_eq!(seized.payload.get("target"), Some(&s("store:1")));
    assert_eq!(seized.payload.get("actor_id"), Some(&s("person:a")));
    let b = w.command_status("intent:b").unwrap();
    assert_eq!(b.status, Status::Failed, "the first seizure removed the second's condition");
    assert_eq!(b.code, Some(nexus::ErrorCode::PreconditionFailed));
}

#[test]
fn a_precondition_about_something_that_does_not_exist_refuses_the_intent() {
    let mut w = world(Hook { by_tick: vec![(2, vec![intent("intent:a", "person:a", "store:missing")])] });
    w.step().unwrap();
    assert_eq!(w.command_status("intent:a").unwrap().status, Status::Failed);
    assert!(!w.events().iter().any(|e| e.event_type == "example:seize"));
}

#[test]
fn a_host_command_may_name_a_content_action() {
    // The host reports something through a game-defined action: precondition, command and effects in phase 2,
    // atomically; a second report the precondition no longer allows is refused with a receipt.
    let mut w = world(Hook { by_tick: vec![] });
    w.submit_command(&cmd("host:seize:1", "example:seize", Value::map([("target", s("store:1"))]))).unwrap();
    w.submit_command(&cmd("host:seize:2", "example:seize", Value::map([("target", s("store:1"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("host:seize:1").unwrap().status, Status::Completed);
    let second = w.command_status("host:seize:2").unwrap();
    assert_eq!(second.status, Status::Failed);
    assert_eq!(w.state().entities["store:1"].attrs.get("guarded"), Some(&Value::Bool(true)));
    assert_eq!(w.state().entities["store:1"].attrs.get("held_by"), Some(&s("host:test")), "the issuer acts; rules react as usual");
    let unknown = w.submit_command(&cmd("host:x", "example:nothing", Value::Map(Default::default())));
    assert!(unknown.map_or(true, |r| r.status == Status::Rejected), "unknown actions are still refused");
}

fn first_movers(rotating: bool) -> Vec<String> {
    // Two actors act every tick with equal priority; who resolves first, tick by tick.
    let mut c = Content::new();
    c.add_action(&json::parse(r#"{"id":"example:mark","command":"core:emit"}"#).unwrap()).unwrap();
    if rotating {
        c = Content::from_manifest(&{
            let mut m = c.manifest();
            if let Value::Map(x) = &mut m {
                x.insert("intent_order".into(), s("rotating"));
            }
            m
        })
        .unwrap();
    }
    let mut w = World::create(WorldConfig::new("order", 5), c).unwrap();
    for (i, who) in ["person:a", "person:b"].iter().enumerate() {
        w.submit_command(&cmd(&format!("setup:{i}"), "core:create_individual", Value::map([("id", s(who)), ("display_name", s(who))]))).unwrap();
    }
    w.step().unwrap();
    let by_tick: Vec<(Tick, Vec<AutonomousIntent>)> = (2..=21)
        .map(|t| {
            let i = |who: &str| AutonomousIntent { intent_id: format!("m:{t}:{who}"), actor_id: who.into(), action_id: "example:mark".into(), parameters: Value::map([]), priority: 0, due_tick: 0 };
            (t, vec![i("person:a"), i("person:b")])
        })
        .collect();
    w.set_decision_hook(Box::new(Hook { by_tick }));
    for _ in 0..20 {
        w.step().unwrap();
    }
    let marks: Vec<&nexus::Event> = w.events().iter().map(|e| &**e).filter(|e| e.event_type == "example:mark").collect();
    marks.chunks(2).map(|pair| pair[0].actor_id.clone().unwrap_or_default()).collect()
}

#[test]
fn a_rotating_order_does_not_always_favour_the_same_actor() {
    let stable = first_movers(false);
    assert!(stable.iter().all(|a| a == "person:a"), "stable: by actor id, every tick");
    let rotating = first_movers(true);
    let b_first = rotating.iter().filter(|a| *a == "person:b").count();
    assert!(b_first > 3 && b_first < 17, "rotating: each goes first some of the time ({b_first} of 20)");
    assert_eq!(rotating, first_movers(true), "and the same world gives the same order");
}
