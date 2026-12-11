//! A conditional development asks the world for the world's own permitted changes (EDICT 14.2: the content actions
//! it defines) through the composition, and the world validates and commits them (BA-CAR-001 OM-04.T1, SYS-05).
//!
//! EDICT declares as action schemas, through `Provider::describe`, the built-in commands and every content action of
//! the loaded world (NEXUS 6: "Register ... schemas"; NEXUS 12.3: "Map graph requests to world operations through
//! registered action schemas"). The development here is a stand-in written against NEXUS's `NarrativeRunner` alone
//! (rule 1: any part fills the narrative slot), so no other engine is linked.

use std::collections::BTreeMap;

use edict::{Content, World, WorldConfig};
use nexus::{json, Composition, ErrorCode, EventFilter, Intent, NarrativeRunner, Observer, Provider, Receipt, Result, SharedQuery, Slots, Status, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

/// Three content actions: lighting a beacon (only a fuelled one), answering a lit beacon from a tower, and one built
/// on a core command rather than `core:emit`.
fn content() -> Content {
    let mut c = Content::new();
    for action in [
        r#"{"id":"example:light","command":"core:emit",
            "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"fuelled"}},{"lit":true}]},
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"lit","value":{"lit":true}}}]}"#,
        r#"{"id":"example:answer","command":"core:emit",
            "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"beacon"},"key":"lit"}},{"lit":true}]},
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"answered","value":{"event_field":"beacon"}}}]}"#,
        r#"{"id":"example:mark","command":"core:set_attr",
            "parameters":{"entity":{"event_field":"target"},"key":{"lit":"marked"},"value":{"lit":true}}}"#,
    ] {
        c.add_action(&json::parse(action).unwrap()).unwrap();
    }
    c
}

fn world() -> World {
    let mut w = World::create(WorldConfig::new("beacons", 5), content()).unwrap();
    for (i, (id, attrs)) in [
        ("beacon:1", Value::map([("fuelled", true.into()), ("lit", false.into())])),
        ("beacon:2", Value::map([("fuelled", false.into()), ("lit", false.into())])),
        ("tower:1", Value::map([])),
    ]
    .into_iter()
    .enumerate()
    {
        w.submit_command(&cmd(&format!("setup:{i}"), "core:create_entity", Value::map([("id", s(id)), ("type", s("site")), ("attrs", attrs)]))).unwrap();
    }
    w.step().unwrap();
    w
}

fn attr(w: &World, entity: &str, key: &str) -> Option<Value> {
    w.state().entities[entity].attrs.get(key).cloned()
}

#[test]
fn the_world_registers_every_content_action_as_an_action_schema_beside_its_commands() {
    let w = world();
    let schemas = Provider::describe(&w).schemas;
    for action in ["example:light", "example:answer", "example:mark"] {
        assert!(schemas.iter().any(|s| s == action), "content action {action} is a registered schema: {schemas:?}");
    }
    for command in edict::ops::COMMAND_TYPES.iter().chain([&edict::ops::EMIT]) {
        assert!(schemas.iter().any(|s| s == command), "built-in command {command} is still registered");
    }
    assert_eq!(schemas.iter().filter(|s| *s == "example:light").count(), 1, "one schema per action");
    assert_eq!(schemas.len(), edict::ops::COMMAND_TYPES.len() + 1 + 3);
    // A world with no content actions registers only its commands.
    let bare = World::create(WorldConfig::new("bare", 5), Content::new()).unwrap();
    assert_eq!(Provider::describe(&bare).schemas.len(), edict::ops::COMMAND_TYPES.len() + 1);
}

/// Two independent developments in one narrative. A asks the world to light beacon:1 (fuelled) and beacon:2 (not
/// fuelled), and asks for an action the world does not define. B waits until the world has committed a lit beacon and
/// then asks the world to answer it from the tower, naming the committed event as its cause.
#[derive(Default)]
struct Developments {
    requests: Vec<Value>,
    /// The results the composition delivered: request id to (status, code).
    results: BTreeMap<String, (String, Option<String>)>,
    /// Ticks at which B looked, and whether it found a lit beacon each time.
    b_looked: Vec<(nexus::Tick, bool)>,
    b_cause: Option<String>,
}

fn request(id: &str, action: &str, params: Value) -> Value {
    Value::map([("request_id", s(id)), ("target_adapter", s("world")), ("action_type", s(action)), ("parameters", params), ("graph_id", s("example:development"))])
}

impl NarrativeRunner for Developments {
    fn run_epoch(&mut self, world: &dyn Provider, observer: &Observer, _budget: usize) -> Result<Value> {
        let tick = world.get_frontier("")?.tick;
        if tick == 1 {
            // Development A.
            self.requests.push(request("a:light-1", "example:light", Value::map([("target", s("beacon:1"))])));
            self.requests.push(request("a:light-2", "example:light", Value::map([("target", s("beacon:2"))])));
            self.requests.push(request("a:unknown", "example:no_such_action", Value::map([("target", s("beacon:1"))])));
        }
        // Development B is eligible on a committed `example:light` of beacon:1 and nothing else: it reads the world's
        // journal and its state through the contract, never A.
        if self.b_cause.is_none() {
            let page = world.read_events(nexus::journal::WORLD, 0, None, &EventFilter::of_type("example:light"), observer, 100)?;
            let lit_event = page.events.iter().find(|e| e.payload.get("target") == Some(&s("beacon:1")));
            let lit_attr = world.query_at(None, &SharedQuery::EntityAttr { entity_id: "beacon:1".into(), key: "lit".into() }.to_value(), observer)?;
            let lit = lit_attr.items.first().and_then(|v| v.get("value")).and_then(Value::as_bool) == Some(true);
            assert_eq!(lit_event.is_some(), lit, "the committed event and the committed state agree");
            self.b_looked.push((tick, lit));
            if let Some(e) = lit_event {
                self.b_cause = Some(e.event_id.clone());
                self.requests.push(request(
                    "b:answer",
                    "example:answer",
                    Value::map([("target", s("tower:1")), ("beacon", s("beacon:1")), ("cause_event_id", s(&e.event_id))]),
                ));
            }
        }
        Ok(Value::Null)
    }

    fn pending_requests(&self) -> Vec<Value> {
        self.requests.clone()
    }

    fn submit_narrative_input(&mut self, operation_id: &str, _input_type: &str, payload: Value) -> Result<Receipt> {
        let id = payload.get("request_id").and_then(Value::as_str).unwrap_or_default().to_string();
        let status = payload.get("status").and_then(Value::as_str).unwrap_or_default().to_string();
        let code = payload.get("result").and_then(|r| r.get("code")).and_then(Value::as_str).map(str::to_string);
        // A request told how it ended is no longer listed (NEXUS 12.3).
        self.requests.retain(|r| r.get("request_id").and_then(Value::as_str) != Some(id.as_str()));
        self.results.insert(id, (status, code));
        Ok(Receipt::new(operation_id, Status::Completed))
    }
}

fn outcome<'a>(routed: &'a [Value], request_id: &str) -> Option<&'a str> {
    routed.iter().find(|r| r.get("request_id").and_then(Value::as_str) == Some(request_id) && r.get("outcome").is_some()).and_then(|r| r.get("outcome")).and_then(Value::as_str)
}

#[test]
fn a_development_requests_the_world_s_content_actions_through_the_composition_and_another_resolves_on_the_committed_outcome() {
    let mut w = world();
    let obs = Observer::unrestricted("test");
    let slots = Slots { clock: "host:clock".into(), world: Some(w.describe().instance_id), narrative: Some("example:narrative".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:beacons", &slots, &[&w]).unwrap();
    let mut dev = Developments::default();

    // Tick 1: A asks. The world takes both lighting requests under its registered schema; the undefined action is
    // refused before the world sees it.
    let rep = comp.step_tick(&mut w, None, Some(&mut dev), &obs, 1, 100).unwrap();
    assert_eq!(outcome(&rep.routed_requests, "a:light-1"), Some("queued"), "{:?}", rep.routed_requests);
    assert_eq!(outcome(&rep.routed_requests, "a:light-2"), Some("queued"), "{:?}", rep.routed_requests);
    assert_eq!(outcome(&rep.routed_requests, "a:unknown"), Some("UNKNOWN_REFERENCE"), "{:?}", rep.routed_requests);
    assert_eq!(dev.results.get("a:unknown"), Some(&("failed".to_string(), Some("UNKNOWN_REFERENCE".to_string()))));
    assert_eq!(attr(&w, "beacon:1", "lit"), Some(false.into()), "nothing changes at the epoch: the world commits at its next tick");
    assert_eq!(dev.b_looked, vec![(1, false)], "B is not eligible before the commit");
    assert!(!dev.requests.iter().any(|r| r.get("request_id").and_then(Value::as_str) == Some("b:answer")));

    // Tick 2: the world commits the lighting of beacon:1 under the request's operation, with the action's own
    // effect, and refuses beacon:2 by its precondition, committing nothing for it. B, at its epoch, finds the
    // committed event and asks.
    let rep = comp.step_tick(&mut w, None, Some(&mut dev), &obs, 2, 100).unwrap();
    assert_eq!(attr(&w, "beacon:1", "lit"), Some(true.into()), "the content action's effect is committed");
    assert_eq!(attr(&w, "beacon:2", "lit"), Some(false.into()), "the refused action commits nothing");
    let light_op = "sess:beacons:request:a:light-1";
    let r1 = w.command_status(light_op).unwrap();
    assert_eq!(r1.status, Status::Completed);
    let lit_events: Vec<nexus::Event> = w.events().iter().filter(|e| e.event_type == "example:light").cloned().collect();
    assert_eq!(lit_events.len(), 1, "one event, for beacon:1 only");
    assert_eq!(lit_events[0].tick, 2);
    assert_eq!(lit_events[0].payload.get("target"), Some(&s("beacon:1")));
    assert!(r1.event_refs.contains(&lit_events[0].event_id), "the receipt names the committed action event: {:?}", r1.event_refs);
    for id in &r1.event_refs {
        let e = w.events().iter().find(|e| &e.event_id == id).expect("a committed event");
        assert_eq!(e.tick, 2, "the action and its effect are one transaction at tick 2: {e:?}");
    }
    let r2 = w.command_status("sess:beacons:request:a:light-2").unwrap();
    assert_eq!((r2.status, r2.code), (Status::Failed, Some(ErrorCode::PreconditionFailed)));
    assert_eq!(dev.results.get("a:light-1"), Some(&("completed".to_string(), None)));
    assert_eq!(dev.results.get("a:light-2"), Some(&("failed".to_string(), Some("PRECONDITION_FAILED".to_string()))));
    assert_eq!(dev.b_looked, vec![(1, false), (2, true)], "B becomes eligible at the epoch after the commit");
    assert_eq!(dev.b_cause.as_deref(), Some(lit_events[0].event_id.as_str()));
    assert_eq!(outcome(&rep.routed_requests, "b:answer"), Some("queued"), "{:?}", rep.routed_requests);
    assert_eq!(attr(&w, "tower:1", "answered"), None);

    // Tick 3: the world commits B's answer, caused by A's committed event.
    comp.step_tick(&mut w, None, Some(&mut dev), &obs, 3, 100).unwrap();
    assert_eq!(attr(&w, "tower:1", "answered"), Some(s("beacon:1")), "B's content action is committed");
    let answer = w.events().iter().find(|e| e.event_type == "example:answer").expect("B's event");
    assert_eq!(answer.tick, 3);
    assert_eq!(answer.cause_event_ids, vec![lit_events[0].event_id.clone()], "caused by A's committed outcome");
    assert_eq!(dev.results.get("b:answer"), Some(&("completed".to_string(), None)));
    assert!(dev.requests.is_empty(), "every request was answered");
    assert!(w.check_invariants().is_ok());
}

/// A narrative whose requests are fixed, recording what it is told.
#[derive(Default)]
struct Asking {
    requests: Vec<Value>,
    results: BTreeMap<String, (String, Option<String>)>,
}

impl NarrativeRunner for Asking {
    fn run_epoch(&mut self, _world: &dyn Provider, _observer: &Observer, _budget: usize) -> Result<Value> {
        Ok(Value::Null)
    }
    fn pending_requests(&self) -> Vec<Value> {
        self.requests.clone()
    }
    fn submit_narrative_input(&mut self, operation_id: &str, _input_type: &str, payload: Value) -> Result<Receipt> {
        let id = payload.get("request_id").and_then(Value::as_str).unwrap_or_default().to_string();
        let status = payload.get("status").and_then(Value::as_str).unwrap_or_default().to_string();
        let code = payload.get("result").and_then(|r| r.get("code")).and_then(Value::as_str).map(str::to_string);
        self.requests.retain(|r| r.get("request_id").and_then(Value::as_str) != Some(id.as_str()));
        self.results.insert(id, (status, code));
        Ok(Receipt::new(operation_id, Status::Completed))
    }
}

/// A development that must have an actor do one of the world's content actions: without an execution assignment the
/// request is the actor's to decide (NEXUS 14), and with no one deciding for it nothing reaches the world; once the
/// graph holds the execution authority over that operation for that actor, the world commits the content action as
/// the actor's, its precondition checked and its effects applied.
#[test]
fn a_development_holding_execution_authority_has_the_world_commit_a_content_action_as_the_named_actor_s() {
    let mut c = content();
    c.add_action(
        &json::parse(
            r#"{"id":"example:tend","command":"core:emit",
                "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"fuelled"}},{"lit":true}]},
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"tended_by","value":{"event_field":"actor_id"}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut w = World::create(WorldConfig::new("tending", 5), c).unwrap();
    w.submit_command(&cmd("setup:0", "core:create_individual", Value::map([("id", s("person:keeper")), ("display_name", s("Keeper"))]))).unwrap();
    w.submit_command(&cmd("setup:1", "core:create_entity", Value::map([("id", s("beacon:1")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into())]))]))).unwrap();
    w.submit_command(&cmd("setup:2", "core:create_entity", Value::map([("id", s("beacon:2")), ("type", s("site")), ("attrs", Value::map([("fuelled", false.into())]))]))).unwrap();
    w.step().unwrap();
    assert!(Provider::describe(&w).schemas.iter().any(|s| s == "example:tend"));

    let obs = Observer::unrestricted("test");
    let slots = Slots { clock: "host:clock".into(), world: Some(w.describe().instance_id), narrative: Some("example:narrative".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:tending", &slots, &[&w]).unwrap();
    let ask = |id: &str, target: &str| {
        let mut r = request(id, "example:tend", Value::map([("target", s(target))]));
        if let Value::Map(m) = &mut r {
            m.insert("actor_id".into(), s("person:keeper"));
            m.insert("graph_id".into(), s("example:keeper_graph"));
        }
        r
    };

    // No assignment, no agency: the actor's decision authority is asked, there is none, and the world sees nothing.
    let mut nar = Asking { requests: vec![ask("t:0", "beacon:1")], ..Asking::default() };
    let rep = comp.step_tick(&mut w, None, Some(&mut nar), &obs, 2, 100).unwrap();
    assert_eq!(outcome(&rep.routed_requests, "t:0"), Some("refused:NO_DECISION_HANDLER"), "{:?}", rep.routed_requests);
    comp.step_tick(&mut w, None, Some(&mut nar), &obs, 3, 100).unwrap();
    assert_eq!(attr(&w, "beacon:1", "tended_by"), None);
    assert!(w.command_status("sess:tending:request:t:0").is_err(), "the world never saw it");

    // The graph holds the execution authority over example:tend for the keeper.
    comp.assign_execution_authority("example:tend", Some("person:keeper"), "example:keeper_graph").unwrap();
    let mut nar = Asking { requests: vec![ask("t:1", "beacon:1"), ask("t:2", "beacon:2")], ..Asking::default() };
    let rep = comp.step_tick(&mut w, None, Some(&mut nar), &obs, 4, 100).unwrap();
    assert_eq!(outcome(&rep.routed_requests, "t:1"), Some("queued"), "{:?}", rep.routed_requests);
    assert_eq!(outcome(&rep.routed_requests, "t:2"), Some("queued"), "{:?}", rep.routed_requests);
    comp.step_tick(&mut w, None, Some(&mut nar), &obs, 5, 100).unwrap();
    assert_eq!(attr(&w, "beacon:1", "tended_by"), Some(s("person:keeper")), "committed as the keeper's action");
    let tended = w.events().iter().find(|e| e.event_type == "example:tend").expect("the action's event");
    assert_eq!((tended.tick, tended.actor_id.as_deref()), (5, Some("person:keeper")));
    assert_eq!(attr(&w, "beacon:2", "tended_by"), None, "the precondition refused beacon:2");
    assert_eq!(w.events().iter().filter(|e| e.event_type == "example:tend").count(), 1);
    assert_eq!(nar.results.get("t:1"), Some(&("completed".to_string(), None)));
    assert_eq!(nar.results.get("t:2"), Some(&("failed".to_string(), Some("PRECONDITION_FAILED".to_string()))));
}
