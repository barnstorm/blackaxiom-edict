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
        expected_revisions: Default::default(),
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
        expected_revisions: Default::default(),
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
/// ED-A020: one decision authority per actor, registered; when another holds an actor's scope, EDICT's reference module
/// stands down for that actor only and the registered authority decides through the hook.
#[derive(Clone)]
struct DecideFor {
    actors: Vec<String>,
    event: String,
}

impl DecisionHook for DecideFor {
    fn collect(&mut self, _view: &dyn Provider, _observer: &Observer, tick: i64, _budget: usize) -> Result<Vec<AutonomousIntent>> {
        Ok(self
            .actors
            .iter()
            .map(|a| AutonomousIntent {
                intent_id: format!("host:{tick}:{a}"),
                actor_id: a.clone(),
                action_id: "core:emit".into(),
                parameters: Value::map([("event_type", self.event.clone().into())]),
                priority: 0,
                due_tick: tick,
            })
            .collect())
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

fn foraging_world() -> World {
    let mut c = Content::new();
    c.add_resource("example:food").unwrap();
    c.add_action(&nexus::json::parse(
        r#"{"id":"example:forage_action","command":"core:emit","required_capabilities":["forager"],
            "goal_contribution":500,"expected_benefit":200,"resource_cost":100,
            "parameters":{"event_type":"example:foraged"}}"#,
    ).unwrap()).unwrap();
    let mut w = World::create(WorldConfig::new("ed_a020", 1), c).unwrap();
    let cmd = |id: &str, ty: &str, p: Value| Intent {
        operation_id: id.into(), issuer_id: "host".into(), actor_ref: None, action_type: ty.into(), schema_version: 1,
        effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p,
    };
    for who in ["person:1", "person:2"] {
        w.submit_command(&cmd(&format!("i:{who}"), "core:create_individual", Value::map([("id", who.into()), ("display_name", who.into()), ("capabilities", Value::List(vec![Value::from("forager")]))]))).unwrap();
        w.submit_command(&cmd(&format!("g:{who}"), "core:set_goal", Value::map([("individual", who.into()), ("name", "gather".into()), ("deadline_tick", 9.into())]))).unwrap();
    }
    w.step().unwrap();
    w
}

#[test]
fn ed_a020_the_reference_module_stands_down_for_an_actor_whose_scope_another_authority_holds() {
    // Nobody registered: the reference module decides for everyone.
    let mut w = foraging_world();
    w.step().unwrap();
    let tick = w.tick();
    let mut foraged: Vec<String> = w.events().iter().filter(|e| e.event_type == "example:foraged" && e.tick == tick).map(|e| e.actor_id.clone().unwrap_or_default()).collect();
    foraged.sort();
    assert_eq!(foraged, vec!["person:1", "person:2"], "one forage per actor, by the reference module");

    // ANIMUS holds person:1's scope: the reference module skips person:1 only, and decides for person:2.
    let mut w = foraging_world();
    let lease = w.register_decision_provider("person:1", "animus:1").unwrap();
    assert_eq!(lease.holder, "animus:1");
    assert_eq!(w.register_decision_provider("person:1", "host:other").unwrap_err().code, nexus::ErrorCode::DuplicateConflict, "one active authority per actor");
    w.set_decision_hook(Box::new(DecideFor { actors: vec!["person:1".into()], event: "example:host_decided".into() }));
    w.step().unwrap();
    let tick = w.tick();
    let foraged: Vec<String> = w.events().iter().filter(|e| e.event_type == "example:foraged" && e.tick == tick).map(|e| e.actor_id.clone().unwrap_or_default()).collect();
    assert_eq!(foraged, vec!["person:2"], "the reference module stood down for person:1 and only for person:1");
    assert!(w.events().iter().any(|e| e.event_type == "example:host_decided" && e.tick == tick && e.actor_id.as_deref() == Some("person:1")), "the registered authority decided for person:1");

    // Transfer at a safe boundary: the old authority's epoch is refused.
    let moved = w.transfer_decision_authority("person:1", "host:other").unwrap();
    assert!(moved.epoch > lease.epoch);
    assert_eq!(w.validate_decision_epoch("person:1", "animus:1", lease.epoch).unwrap_err().code, nexus::ErrorCode::NotAuthorised);
}

/// Who decides for an actor is registered through the contract (ED-A020): the command is answered at once, the same
/// authority may register again, another is refused, and the reference module stands down for that actor only.
#[test]
fn a_decision_provider_registered_through_the_contract_stands_the_reference_module_down() {
    let cmd = |id: &str, ty: &str, p: Value| Intent {
        operation_id: id.into(), issuer_id: "host".into(), actor_ref: None, action_type: ty.into(), schema_version: 1,
        effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p,
    };
    let registration = |id: &str, scope: &str, provider: &str| cmd(id, "core:register_decision_provider", Value::map([("scope", scope.into()), ("provider", provider.into())]));
    let mut w = foraging_world();
    let r = Provider::submit(&mut w, &registration("reg:1", "person:1", "animus:1")).unwrap();
    assert_eq!(r.status, nexus::Status::Completed, "answered at once, not queued");
    assert_eq!(r.authority_revision.as_deref(), Some("epoch:1"));
    let again = Provider::submit(&mut w, &registration("reg:again", "person:1", "animus:1")).unwrap();
    assert_eq!(again.status, nexus::Status::Completed, "the same authority registers again with no change");
    let r2 = Provider::submit(&mut w, &registration("reg:2", "person:1", "host:other")).unwrap();
    assert_eq!((r2.status, r2.code), (nexus::Status::Rejected, Some(nexus::ErrorCode::DuplicateConflict)), "one active authority per actor");
    let r3 = Provider::submit(&mut w, &registration("reg:3", "person:nobody", "animus:1")).unwrap();
    assert_eq!((r3.status, r3.code), (nexus::Status::Rejected, Some(nexus::ErrorCode::UnknownReference)), "the scope is an individual of this world");
    w.set_decision_hook(Box::new(DecideFor { actors: vec!["person:1".into()], event: "example:host_decided".into() }));
    w.step().unwrap();
    let tick = w.tick();
    let foraged: Vec<String> = w.events().iter().filter(|e| e.event_type == "example:foraged" && e.tick == tick).map(|e| e.actor_id.clone().unwrap_or_default()).collect();
    assert_eq!(foraged, vec!["person:2"], "the reference module stood down for person:1 and only for person:1");
    assert!(w.events().iter().any(|e| e.event_type == "example:host_decided" && e.tick == tick && e.actor_id.as_deref() == Some("person:1")), "the registered authority decided for person:1");
}

#[test]
fn reservations_go_to_the_authoritative_owner_and_release_is_fenced() {
    use nexus::ReservationProvider;
    let mut w = world();
    let available = |w: &World| w.query_at(None, &q(&[("kind", "balance"), ("account", "acct:1"), ("resource", "example:food")]), &Observer::unrestricted("t")).unwrap().items[0].get("available").and_then(Value::as_int).unwrap();
    let req = nexus::Reservation { reservation_id: "resv:1".into(), intent_id: "intent.x".into(), owner: "acct:1".into(), resource: "example:food".into(), quantity: 2, expiry_tick: None, lease_epoch: 3 };
    let r = w.acquire_reservation(req).unwrap();
    assert_eq!(r.status, nexus::Status::Queued);
    w.step().unwrap();
    assert_eq!(available(&w), 3, "two of five held");
    assert_eq!(w.release_reservation("resv:1", 2).unwrap_err().code, ErrorCode::NotAuthorised, "a release from another lease epoch is refused");
    assert_eq!(available(&w), 3, "and the hold stands");
    assert_eq!(w.release_reservation("resv:1", 3).unwrap().status, nexus::Status::Queued);
    w.step().unwrap();
    assert_eq!(available(&w), 5, "released by the epoch that acquired it");
    assert_eq!(w.release_reservation("resv:1", 3).unwrap_err().code, ErrorCode::UnknownReference, "a reservation is released once");
}

