//! Phase 6 through the contract (NEXUS §11 B1/B2, I-07 with EDICT's own tick; EDICT §14; ED-A020 in part): the
//! decision module reads the committed world as a read-only Provider through an observer, returns intents, and the
//! resolver commits them in the same tick. A module cannot write through the view, and sees only what its observer
//! may read.

use edict::{AutonomousIntent, Content, DecisionHook, World, WorldConfig};
use nexus::{ErrorCode, Intent, Observer, Provider, Result, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn q(pairs: &[(&str, &str)]) -> Value {
    Value::Map(pairs.iter().map(|(k, v)| (k.to_string(), Value::from(*v))).collect())
}

fn consume(id: &str) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "hook".into(),
        actor_ref: None,
        action_type: "core:consume".into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: eat_params(),
    }
}

fn eat_params() -> Value {
    Value::map([("account", "acct:1".into()), ("resource", "example:food".into()), ("quantity", 2.into())])
}

/// Eats when the observer lets it see two units of food; records what it saw and whether it could write.
#[derive(Clone)]
struct EatIfFood {
    seen: Rc<RefCell<Vec<Value>>>,
    write_attempt: Rc<RefCell<Option<ErrorCode>>>,
}

impl EatIfFood {
    fn new() -> (Self, Rc<RefCell<Vec<Value>>>, Rc<RefCell<Option<ErrorCode>>>) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let write_attempt = Rc::new(RefCell::new(None));
        (EatIfFood { seen: seen.clone(), write_attempt: write_attempt.clone() }, seen, write_attempt)
    }
}

impl DecisionHook for EatIfFood {
    fn collect(&mut self, view: &dyn Provider, observer: &Observer, tick: i64, _budget: usize) -> Result<Vec<AutonomousIntent>> {
        let balance = view.query_at(None, &q(&[("kind", "balance"), ("account", "acct:1"), ("resource", "example:food")]), observer)?;
        let entity = view.query_at(None, &q(&[("kind", "entity"), ("id", "person:1")]), observer)?;
        self.seen.borrow_mut().push(balance.items[0].clone());
        self.seen.borrow_mut().push(entity.items[0].clone());
        // The view is read-only at the type level (submit needs &mut); validate is refused too.
        *self.write_attempt.borrow_mut() = view.validate(&consume("hook:write")).err().map(|e| e.code);
        let available = balance.items[0].get("available").and_then(Value::as_int).unwrap_or(0);
        if tick != 2 || available < 2 {
            return Ok(vec![]);
        }
        Ok(vec![AutonomousIntent {
            intent_id: "hook:eat:1".into(),
            actor_id: "person:1".into(),
            action_id: "core:consume".into(),
            parameters: eat_params(),
            priority: 100,
            due_tick: tick,
        }])
    }

    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

fn world() -> World {
    let mut content = Content::new();
    content.add_resource("example:food").unwrap();
    let mut w = World::create(WorldConfig::new("phase6", 1), content).unwrap();
    let cmd = |id: &str, ty: &str, p: Value| Intent {
        operation_id: id.into(),
        issuer_id: "host".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: p,
    };
    let s = |x: &str| Value::from(x);
    w.submit_command(&cmd("s1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("Ada"))]))).unwrap();
    w.submit_command(&cmd("s2", "core:create_account", Value::map([("id", s("acct:1")), ("owner", s("person:1"))]))).unwrap();
    w.submit_command(&cmd("s3", "core:produce", Value::map([("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 5.into())]))).unwrap();
    w.submit_command(&cmd("s4", "core:set_attr", Value::map([("entity", s("person:1")), ("key", s("private.secret")), ("value", s("hidden"))]))).unwrap();
    w.step().unwrap();
    w
}

#[test]
fn i07_a_module_reading_through_the_contract_has_its_intent_committed_in_the_same_tick() {
    let mut w = world();
    assert_eq!(w.tick(), 1);
    let (hook, seen, write) = EatIfFood::new();
    w.set_decision_hook(Box::new(hook));
    w.step().unwrap();
    assert_eq!(w.tick(), 2);
    assert_eq!(w.command_status("hook:eat:1").unwrap().status, nexus::Status::Completed, "{:?}", w.command_status("hook:eat:1"));
    assert_eq!(w.state().accounts["acct:1"].balance("example:food"), 3, "the hook's intent resolved in the tick it was collected");
    assert!(w.events().iter().any(|e| e.event_type == "resource.consumed" && e.tick == 2), "committed at tick 2, the tick of the decision");
    assert_eq!(*write.borrow(), Some(ErrorCode::Unsupported), "a phase view refuses writes (and submit cannot even be called on it)");
    let seen = seen.borrow();
    let unrestricted = seen[1].get("attrs").and_then(Value::as_map).map_or(false, |m| m.contains_key("private.secret"));
    assert!(unrestricted, "the default decision observer is unrestricted and sees the private attribute: {:?}", seen[1]);
}

#[test]
fn a_scoped_decision_observer_sees_only_what_it_may_read() {
    let mut w = world();
    let (hook, seen, _) = EatIfFood::new();
    w.set_decision_observer(Observer::scoped("decision:hook", &[]));
    w.set_decision_hook(Box::new(hook));
    w.step().unwrap();
    let seen = seen.borrow();
    assert_eq!(seen[0].get("available").and_then(Value::as_int), Some(5), "the balance is readable through the contract");
    assert!(seen[1].get("attrs").and_then(Value::as_map).map_or(true, |m| !m.contains_key("private.secret")), "a scoped observer does not see a private attribute: {:?}", seen[1]);
    assert_eq!(w.state().accounts["acct:1"].balance("example:food"), 3, "and the module still acted on what it could see");
}
