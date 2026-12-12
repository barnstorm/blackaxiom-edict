//! A conditional development asks the world for the world's own permitted changes (EDICT 14.2: the content actions
//! it defines) through the composition, and the world validates and commits them (BA-CAR-001 OM-04.T1, SYS-05).
//!
//! EDICT declares as action schemas, through `Provider::describe`, the built-in commands and every content action of
//! the loaded world (NEXUS 6: "Register ... schemas"; NEXUS 12.3: "Map graph requests to world operations through
//! registered action schemas"). The development here is a stand-in written against NEXUS's `NarrativeRunner` alone
//! (rule 1: any part fills the narrative slot), so no other engine is linked.

use std::collections::BTreeMap;

use edict::{Content, World, WorldConfig};
use nexus::{json, Composition, DecisionCollector, ErrorCode, Event, EventFilter, Intent, InterventionDecision, NarrativeRequest, NarrativeRunner, Observer, Provider, Receipt, Result, SharedQuery, Slots, Status, Tick, Value};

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

#[derive(Default)]
struct ScriptedAgency {
    script: BTreeMap<Tick, Vec<Intent>>,
    outcomes: Vec<Receipt>,
    asked: Vec<String>,
}

impl DecisionCollector for ScriptedAgency {
    fn collect_decisions(&mut self, _tx_id: &str, tick: Tick, _world: &dyn Provider, _observer: &Observer, _budget: usize) -> Result<Vec<Intent>> {
        Ok(self.script.remove(&tick).unwrap_or_default())
    }
    fn commit_decisions(&mut self, _tx_id: &str) -> Result<()> {
        Ok(())
    }
    fn abort_decisions(&mut self, _tx_id: &str) -> Result<()> {
        Ok(())
    }
    fn observe_events(&mut self, _events: &[Event]) -> Result<()> {
        Ok(())
    }
    fn apply_outcome(&mut self, receipt: &Receipt) -> Result<()> {
        self.outcomes.push(receipt.clone());
        Ok(())
    }
    fn narrative_request(&mut self, req: &NarrativeRequest) -> Result<InterventionDecision> {
        self.asked.push(req.request_id.clone());
        Ok(InterventionDecision::Refuse { reason: "NO_DECISION_HANDLER".into() })
    }
}

/// BA-CAR-001 OM-04.T1, SYS-05, NX-01.T2 (the Corvasse weekly-gallows path): when an actor's whole-actor decision
/// lease is held by an agency, NEXUS registers a disjoint operation partition at EDICT (`core:register_decision_provider`
/// with `operations`) for a graph holding execution authority over one operation and attaches the partition's fencing
/// epoch to B6's direct-execution intent. EDICT's lease fence admits and commits the graph's content action under that
/// epoch, keeps fencing the agency's own intent of that operation while admitting the agency's other actions, preserves
/// the partition across checkpoint and restore, and refuses a queued epoch-1 intent at commit once the assignment is
/// released and revoked (`core:revoke_decision_provider`, I-14).
#[test]
fn a_development_holding_execution_authority_commits_for_a_leased_actor_and_revocation_fences_it() {
    let mut c = content();
    for action in [
        r#"{"id":"example:tend","command":"core:emit",
            "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"fuelled"}},{"lit":true}]},
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"tended_by","value":{"event_field":"actor_id"}}}]}"#,
        r#"{"id":"example:inspect","command":"core:emit",
            "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"inspected_by","value":{"event_field":"actor_id"}}}]}"#,
    ] {
        c.add_action(&json::parse(action).unwrap()).unwrap();
    }
    let mut w = World::create(WorldConfig::new("leased_tending", 5), c).unwrap();
    w.submit_command(&cmd("setup:0", "core:create_individual", Value::map([("id", s("person:keeper")), ("display_name", s("Keeper"))]))).unwrap();
    w.submit_command(&cmd("setup:1", "core:create_entity", Value::map([("id", s("beacon:1")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into())]))]))).unwrap();
    w.submit_command(&cmd("setup:2", "core:create_entity", Value::map([("id", s("beacon:2")), ("type", s("site")), ("attrs", Value::map([("fuelled", false.into())]))]))).unwrap();
    w.step().unwrap();

    // Host registers the agency as whole-actor decision provider at EDICT through the contract (ED-A020).
    let reg = cmd(
        "host:reg:keeper",
        nexus::contract::REGISTER_DECISION_PROVIDER_ACTION,
        Value::map([("scope", s("person:keeper")), ("provider", s("agency:1"))]),
    );
    let r_reg = Provider::submit(&mut w, &reg).unwrap();
    assert_eq!((r_reg.status, r_reg.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));
    let r_reg2 = Provider::submit(&mut w, &cmd("host:reg:keeper:2", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, reg.parameters.clone())).unwrap();
    assert_eq!((r_reg2.status, r_reg2.authority_revision.as_deref()), (Status::Completed, Some("epoch:1")));

    let obs = Observer::unrestricted("test");
    let slots = Slots {
        clock: "host:clock".into(),
        world: Some(w.describe().instance_id),
        agency: Some("agency:1".into()),
        narrative: Some("example:narrative".into()),
        ..Slots::default()
    };
    let mut comp = Composition::new("sess:leased", &slots, &[&w]).unwrap();
    comp.register_decision_controller("agent:keeper", "agency:1").unwrap();
    comp.register_identity("agent:keeper", "person:keeper").unwrap();
    comp.assign_execution_authority("example:tend", Some("person:keeper"), "example:keeper_graph").unwrap();

    let ask = |id: &str, graph: &str, action: &str, target: &str| {
        let mut r = request(id, action, Value::map([("target", s(target))]));
        if let Value::Map(m) = &mut r {
            m.insert("actor_id".into(), s("person:keeper"));
            m.insert("graph_id".into(), s(graph));
        }
        r
    };
    let ag_intent = |id: &str, action: &str, target: &str, epoch: u64| Intent {
        operation_id: id.into(),
        issuer_id: "agency:1".into(),
        actor_ref: Some("person:keeper".into()),
        action_type: action.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: Some(epoch),
        parameters: Value::map([("target", s(target))]),
    };

    // Tick 2: B3 refuses agency's own `example:tend` while committing agency's `example:inspect`;
    // B6 registers the disjoint partition at EDICT and queues the assigned graph's `example:tend` under its epoch,
    // while routing unassigned graph / unassigned action to the agency (refused).
    let mut ag = ScriptedAgency::default();
    ag.script.insert(2, vec![ag_intent("ag:tend:2", "example:tend", "beacon:1", 1), ag_intent("ag:inspect:2", "example:inspect", "beacon:1", 1)]);
    let mut nar = Asking {
        requests: vec![
            ask("t:1", "example:keeper_graph", "example:tend", "beacon:1"),
            ask("t:2", "example:keeper_graph", "example:tend", "beacon:2"),
            ask("t:3", "example:other_graph", "example:tend", "beacon:1"),
            ask("t:4", "example:keeper_graph", "example:inspect", "beacon:1"),
        ],
        ..Asking::default()
    };
    let rep2 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 2, 100).unwrap();
    let b3: BTreeMap<&str, (Status, Option<ErrorCode>)> = rep2.submitted_receipts.iter().map(|r| (r.operation_id.as_str(), (r.status, r.code))).collect();
    assert_eq!(b3["ag:tend:2"], (Status::Rejected, Some(ErrorCode::NotAuthorised)));
    assert_eq!(b3["ag:inspect:2"], (Status::Queued, None));
    assert_eq!(attr(&w, "beacon:1", "inspected_by"), Some(s("person:keeper")), "agency's other action committed under whole-actor lease");
    assert_eq!(outcome(&rep2.routed_requests, "t:1"), Some("queued"), "direct execution passed EDICT's lease fence: {:?}", rep2.routed_requests);
    assert_eq!(outcome(&rep2.routed_requests, "t:2"), Some("queued"));
    assert_eq!(outcome(&rep2.routed_requests, "t:3"), Some("refused:NO_DECISION_HANDLER"));
    assert_eq!(outcome(&rep2.routed_requests, "t:4"), Some("refused:NO_DECISION_HANDLER"));
    assert_eq!(ag.asked, vec!["t:3".to_string(), "t:4".to_string()]);

    // Tick 3: EDICT commits t:1 under the partition epoch and fails t:2 on its precondition.
    nar.requests.clear();
    comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 3, 100).unwrap();
    assert_eq!(attr(&w, "beacon:1", "tended_by"), Some(s("person:keeper")));
    assert_eq!(attr(&w, "beacon:2", "tended_by"), None);
    assert_eq!(nar.results.get("t:1"), Some(&("completed".to_string(), None)));
    assert_eq!(nar.results.get("t:2"), Some(&("failed".to_string(), Some("PRECONDITION_FAILED".to_string()))));
    assert!(w.check_invariants().is_ok());

    // Checkpoint and restore both world and composition: partition stays active at epoch 1 and commits.
    let saved_w = w.export_checkpoint();
    let saved_c = comp.checkpoint();
    let leases = saved_w.get("decision_leases").and_then(Value::as_list).unwrap();
    assert!(leases.iter().any(|l| l.get("scope") == Some(&s("person:keeper")) && l.get("holder") == Some(&s("agency:1"))));
    assert!(leases.iter().any(|l| l.get("scope") == Some(&s("person:keeper#example:tend")) && l.get("holder") == Some(&s("sess:leased:narrative")) && l.get("epoch") == Some(&1.into())));
    let mut w_r = World::restore(w.config().clone(), w.content().clone(), &saved_w).unwrap();
    let mut comp_r = Composition::new("sess:leased", &slots, &[&w_r]).unwrap();
    comp_r.restore(&saved_c).unwrap();
    let mut ag_r = ScriptedAgency::default();
    let mut nar_r = Asking { requests: vec![ask("t:restored", "example:keeper_graph", "example:tend", "beacon:1")], ..Asking::default() };
    let rep4 = comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 4, 100).unwrap();
    assert_eq!(outcome(&rep4.routed_requests, "t:restored"), Some("queued"));
    nar_r.requests.clear();
    comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 5, 100).unwrap();
    assert_eq!(nar_r.results.get("t:restored"), Some(&("completed".to_string(), None)));

    // Release execution authority while a direct-execution intent is already queued: NEXUS revokes the partition at
    // EDICT before tick 7 commits, so the queued epoch-1 intent fails NOT_AUTHORISED at commit (I-14), and the agency
    // reclaims `example:tend` under its whole-actor lease.
    nar_r.requests = vec![ask("t:revoked_in_flight", "example:keeper_graph", "example:tend", "beacon:1")];
    let rep6 = comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 6, 100).unwrap();
    assert_eq!(outcome(&rep6.routed_requests, "t:revoked_in_flight"), Some("queued"));
    comp_r.release_execution_authority("example:tend", Some("person:keeper")).unwrap();
    nar_r.requests.clear();
    ag_r.script.insert(7, vec![ag_intent("ag:reclaimed:7", "example:tend", "beacon:1", 1)]);
    comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 7, 100).unwrap();
    let in_flight = w_r.command_status("sess:leased:request:t:revoked_in_flight").unwrap();
    assert_eq!((in_flight.status, in_flight.code), (Status::Failed, Some(ErrorCode::NotAuthorised)), "revoked partition refused at commit boundary");
    assert_eq!(nar_r.results.get("t:revoked_in_flight"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))));
    assert_eq!(w_r.command_status("ag:reclaimed:7").unwrap().status, Status::Completed, "agency reclaimed example:tend once partition was revoked");

    // Re-assigning after revocation grants strictly higher epoch 2 and commits.
    comp_r.assign_execution_authority("example:tend", Some("person:keeper"), "example:keeper_graph").unwrap();
    nar_r.requests = vec![ask("t:regranted", "example:keeper_graph", "example:tend", "beacon:1")];
    let rep8 = comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 8, 100).unwrap();
    assert_eq!(outcome(&rep8.routed_requests, "t:regranted"), Some("queued"));
    nar_r.requests.clear();
    comp_r.step_tick(&mut w_r, Some(&mut ag_r), Some(&mut nar_r), &obs, 9, 100).unwrap();
    assert_eq!(nar_r.results.get("t:regranted"), Some(&("completed".to_string(), None)));
    let cp_after = w_r.export_checkpoint();
    let leases_after = cp_after.get("decision_leases").and_then(Value::as_list).unwrap();
    assert!(leases_after.iter().any(|l| l.get("scope") == Some(&s("person:keeper#example:tend")) && l.get("epoch") == Some(&2.into()) && l.get("active") == Some(&true.into())));
}
