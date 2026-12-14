//! Autonomous intents resolved at phase 7 leave a receipt, success or rejection (base spec 15.2), so the decision
//! provider that proposed them can learn the outcome.

use edict::*;
use nexus::{Status, Tick, Value};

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

fn intent(id: &str, action: &str, params: Value) -> AutonomousIntent {
    AutonomousIntent { intent_id: id.into(), actor_id: "actor:a".into(), action_id: action.into(), parameters: params, priority: 0, due_tick: 0 }
}

#[test]
fn every_resolved_intent_has_a_receipt_and_an_id_is_used_once() {
    let mut w = World::create(WorldConfig::new("receipts", 5), Content::new()).unwrap();
    let ok = intent("intent:1", "core:emit", Value::map([("event_type", "example:waved".into())]));
    let refused = intent("intent:2", "core:set_attr", Value::map([("entity", "entity:missing".into()), ("key", "k".into()), ("value", 1.into())]));
    let reused = intent("intent:1", "core:emit", Value::map([("event_type", "example:waved_again".into())]));
    w.set_decision_hook(Box::new(Hook { by_tick: vec![(1, vec![ok, refused]), (2, vec![reused])] }));
    w.step().unwrap();
    let r1 = w.command_status("intent:1").unwrap();
    assert_eq!(r1.status, Status::Completed);
    assert!(!r1.event_refs.is_empty(), "a completed intent names its committed events");
    let r2 = w.command_status("intent:2").unwrap();
    assert_eq!(r2.status, Status::Failed);
    assert!(r2.code.is_some(), "a refusal carries its code");
    w.step().unwrap();
    assert_eq!(w.command_status("intent:1").unwrap().event_refs, r1.event_refs, "a reused id does not replace the receipt");
    assert!(!w.events().iter().any(|e| e.event_type == "example:waved_again"), "a reused id is not executed");
}
