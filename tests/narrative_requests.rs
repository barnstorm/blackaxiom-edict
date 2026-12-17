//! A conditional development asks the world for the world's own permitted changes (EDICT 14.2: the content actions
//! it defines) through the composition, and the world validates and commits them (BA-CAR-001 OM-04.T1, SYS-05).
//!
//! EDICT declares as action schemas, through `Provider::describe`, the built-in commands and every content action of
//! the loaded world (NEXUS 6: "Register ... schemas"; NEXUS 12.3: "Map graph requests to world operations through
//! registered action schemas"). The development here is a stand-in written against NEXUS's `NarrativeRunner` alone
//! (rule 1: any part fills the narrative slot), so no other engine is linked.

use std::collections::BTreeMap;

use edict::{Content, World, WorldConfig};
use nexus::{json, ActivityHandoff, Composition, DecisionCollector, ErrorCode, Event, EventFilter, HandoffRequest, Intent, InterventionDecision, NarrativeRequest, NarrativeRunner, NexusError, Observer, Provider, Receipt, Result, SharedQuery, Slots, Status, Tick, Value};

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
    let lit_events: Vec<nexus::Shared<nexus::Event>> = w.events().iter().filter(|e| e.event_type == "example:light").cloned().collect();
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
    fn observe_events(&mut self, _events: &[nexus::Shared<Event>]) -> Result<()> {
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

/// Criteria:
/// - BA-CAR-001 OM-04.T1: "A committed outcome of one development changes the eligibility or resolution of another through shared state."
/// - NEXUS §8: "`validate(intent, expected_revisions) -> ValidationResult` ... A query shall not change state, consume random values, or advance time."
/// - EDICT Addendum 01 E12.1: "`validate_operation` shall not reserve resources or commit effects. Its result shall not guarantee future execution. Validate again at commitment."
/// - EDICT §14.2, §21.1, §21.3, AT-27, NX-01.T2, GEN-05.
#[test]
fn provider_validate_agrees_with_admit_and_execute_for_content_actions_and_lease_commands_without_mutating_state() {
    let mut c = content();
    // Add an RNG-drawing content action to prove Provider::validate never mutates world RNG streams or draw counts.
    c.add_action(
        &json::parse(
            r#"{"id":"example:roll_light","command":"core:emit",
                "precondition":{"op":"eq","args":[{"attr":{"entity":{"event_field":"target"},"key":"fuelled"}},{"lit":true}]},
                "effects":[{"type":"core:set_attr","args":{"entity":{"event_field":"target"},"key":"rolled","value":{"rand":{"stream":"example:rolls","bound":100}}}}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut cfg = WorldConfig::new("validate_actions", 13);
    cfg.authorised_issuers.insert("host:test".into());
    cfg.authorised_issuers.insert("agency:1".into());
    cfg.authorised_issuers.insert("exec:1".into());
    let mut w = World::create(cfg, c).unwrap();
    for (id, ty, p) in [
        ("s:b1", "core:create_entity", Value::map([("id", s("beacon:1")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into()), ("lit", false.into())]))])),
        ("s:b2", "core:create_entity", Value::map([("id", s("beacon:2")), ("type", s("site")), ("attrs", Value::map([("fuelled", false.into()), ("lit", false.into())]))])),
        ("s:t1", "core:create_entity", Value::map([("id", s("tower:1")), ("type", s("site"))])),
        ("s:k", "core:create_individual", Value::map([("id", s("person:keeper")), ("display_name", s("Keeper"))])),
        ("s:k2", "core:create_individual", Value::map([("id", s("person:free")), ("display_name", s("Free"))])),
        ("s:ag", "core:create_entity", Value::map([("id", s("agent:keeper")), ("type", s("agent"))])),
    ] {
        assert_eq!(w.submit_command(&cmd(id, ty, p)).unwrap().status, Status::Queued);
    }
    w.step().unwrap();

    // Grant whole-actor lease on person:keeper (agency:1, epoch 1) and partition person:keeper#example:light (exec:1, epoch 1).
    let reg_whole = cmd("reg:whole", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("agency:1"))]));
    let reg_part = cmd("reg:part", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("exec:1")), ("operations", Value::List(vec![s("example:light")]))]));
    assert_eq!(w.submit_command(&reg_whole).unwrap().status, Status::Completed);
    assert_eq!(w.submit_command(&reg_part).unwrap().status, Status::Completed);

    let snap = |w: &World| {
        (
            w.state_hash(),
            w.journal_hash(),
            format!("{:?}", w.state().rng),
            w.command_log().len(),
            w.state().receipts.len(),
            w.export_checkpoint().get("decision_leases").cloned().unwrap(),
        )
    };
    let before = snap(&w);

    let as_intent = |id: &str, issuer: &str, actor: Option<&str>, action: &str, epoch: Option<u64>, params: Value| Intent {
        operation_id: id.into(),
        issuer_id: issuer.into(),
        actor_ref: actor.map(str::to_string),
        action_type: action.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: epoch,
        parameters: params,
    };

    // 1. Content actions whose precondition holds validate ok == true (emit-based, core-command-based, and RNG-drawing).
    let ok_light = as_intent("v:light_ok", "host:test", None, "example:light", None, Value::map([("target", s("beacon:1"))]));
    let res = Provider::validate(&w, &ok_light).unwrap();
    assert!(res.ok && res.code.is_none(), "expected ok for fuelled beacon:1, got {res:?}");
    let ok_mark = as_intent("v:mark_ok", "host:test", None, "example:mark", None, Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_mark).unwrap().ok);
    let ok_roll = as_intent("v:roll_ok", "host:test", None, "example:roll_light", None, Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_roll).unwrap().ok, "RNG-drawing content action validates ok");

    // 2. Content actions whose precondition fails return ok == false with PreconditionFailed.
    let fail_light = as_intent("v:light_fail", "host:test", None, "example:light", None, Value::map([("target", s("beacon:2"))]));
    let r_fail = Provider::validate(&w, &fail_light).unwrap();
    assert_eq!((r_fail.ok, r_fail.code), (false, Some(ErrorCode::PreconditionFailed)), "{r_fail:?}");
    let fail_answer = as_intent("v:ans_fail", "host:test", None, "example:answer", None, Value::map([("target", s("tower:1")), ("beacon", s("beacon:1"))]));
    let r_ans = Provider::validate(&w, &fail_answer).unwrap();
    assert_eq!((r_ans.ok, r_ans.code), (false, Some(ErrorCode::PreconditionFailed)));

    // 3. Content action targeting an unknown entity fails with UnknownReference.
    let bad_target = as_intent("v:ghost_target", "host:test", None, "example:mark", None, Value::map([("target", s("beacon:ghost"))]));
    let r_ghost = Provider::validate(&w, &bad_target).unwrap();
    assert_eq!((r_ghost.ok, r_ghost.code), (false, Some(ErrorCode::UnknownReference)));

    // 4. Content action fenced by whole-actor and partitioned decision leases.
    let fenced_ag_light = as_intent("v:ag_light", "agency:1", Some("person:keeper"), "example:light", Some(1), Value::map([("target", s("beacon:1"))]));
    assert_eq!((Provider::validate(&w, &fenced_ag_light).unwrap().ok, Provider::validate(&w, &fenced_ag_light).unwrap().code), (false, Some(ErrorCode::NotAuthorised)));
    let fenced_host_light = as_intent("v:host_light", "host:test", Some("person:keeper"), "example:light", None, Value::map([("target", s("beacon:1"))]));
    assert_eq!(Provider::validate(&w, &fenced_host_light).unwrap().code, Some(ErrorCode::NotAuthorised));
    let fenced_stale_ep = as_intent("v:stale_ep", "exec:1", Some("person:keeper"), "example:light", Some(2), Value::map([("target", s("beacon:1"))]));
    assert_eq!(Provider::validate(&w, &fenced_stale_ep).unwrap().code, Some(ErrorCode::NotAuthorised));
    let ok_exec_light = as_intent("v:exec_ok", "exec:1", Some("person:keeper"), "example:light", Some(1), Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_exec_light).unwrap().ok, "partition holder at epoch 1 validates ok");
    let fail_exec_pre = as_intent("v:exec_pre", "exec:1", Some("person:keeper"), "example:light", Some(1), Value::map([("target", s("beacon:2"))]));
    assert_eq!(Provider::validate(&w, &fail_exec_pre).unwrap().code, Some(ErrorCode::PreconditionFailed));
    let ok_ag_mark = as_intent("v:ag_mark", "agency:1", Some("person:keeper"), "example:mark", Some(1), Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_ag_mark).unwrap().ok, "whole-actor holder validates unpartitioned content action ok");
    // Unregistered actor name in actor_ref is not leased, validates if precondition holds, fails if not.
    let ok_unleased_agent = as_intent("v:ag_ent", "host:test", Some("agent:keeper"), "example:light", None, Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_unleased_agent).unwrap().ok);
    let ok_unreg_actor = as_intent("v:unreg_actor", "host:test", Some("person:ghost"), "example:light", None, Value::map([("target", s("beacon:1"))]));
    assert!(Provider::validate(&w, &ok_unreg_actor).unwrap().ok);

    // 5. Lease commands (core:register_decision_provider and core:revoke_decision_provider) validate accurately without mutating decision_leases.
    let val_reg_ok = cmd("v:reg_ok", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:free")), ("provider", s("agency:2"))]));
    assert!(Provider::validate(&w, &val_reg_ok).unwrap().ok);
    let val_reg_conflict = cmd("v:reg_conf", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("agency:2"))]));
    assert_eq!(Provider::validate(&w, &val_reg_conflict).unwrap().code, Some(ErrorCode::DuplicateConflict));
    let val_reg_ghost = cmd("v:reg_ghost", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:ghost")), ("provider", s("agency:2"))]));
    assert_eq!(Provider::validate(&w, &val_reg_ghost).unwrap().code, Some(ErrorCode::UnknownReference));
    let mut val_reg_rogue = val_reg_ok.clone();
    val_reg_rogue.issuer_id = "host:rogue".into();
    assert_eq!(Provider::validate(&w, &val_reg_rogue).unwrap().code, Some(ErrorCode::NotAuthorised));
    let mut val_reg_ver = val_reg_ok.clone();
    val_reg_ver.schema_version = 99;
    assert_eq!(Provider::validate(&w, &val_reg_ver).unwrap().code, Some(ErrorCode::IncompatibleVersion));

    let val_rev_ok = cmd("v:rev_ok", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("exec:1")), ("operations", Value::List(vec![s("example:light")]))]));
    assert!(Provider::validate(&w, &val_rev_ok).unwrap().ok);
    let val_rev_wrong = cmd("v:rev_wrong", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("agency:1")), ("operations", Value::List(vec![s("example:light")]))]));
    assert_eq!(Provider::validate(&w, &val_rev_wrong).unwrap().code, Some(ErrorCode::NotAuthorised));
    let val_rev_missing = cmd("v:rev_miss", nexus::contract::REVOKE_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:free")), ("provider", s("agency:1"))]));
    assert_eq!(Provider::validate(&w, &val_rev_missing).unwrap().code, Some(ErrorCode::UnknownReference));

    // Unknown action schema returns InvalidSchema.
    let val_unknown = as_intent("v:unknown", "host:test", None, "example:not_registered", None, Value::map([]));
    assert_eq!((Provider::validate(&w, &val_unknown).unwrap().ok, Provider::validate(&w, &val_unknown).unwrap().code), (false, Some(ErrorCode::InvalidSchema)));

    // World state, journal, RNG streams & draw counts, log, receipts, and decision_leases are completely untouched!
    assert_eq!(snap(&w), before, "Provider::validate must not mutate state, RNG, receipts, log, or leases");

    // 6. Holds and active restrictions are also checked by Provider::validate.
    w.submit_command(&cmd("hold:b1", "core:place_hold", Value::map([("entity", s("beacon:1")), ("holder", s("host:test")), ("refuses", Value::List(vec![s("example:light")]))]))).unwrap();
    w.step().unwrap();
    let held_snap = snap(&w);
    assert_eq!(Provider::validate(&w, &ok_exec_light).unwrap().code, Some(ErrorCode::PreconditionFailed), "held target refused by validate");
    assert_eq!(snap(&w), held_snap);
    // Release hold, re-validate ok, then submit and commit through the real path.
    let hold_id = w.events().iter().rev().find(|e| e.event_type == "hold.placed").unwrap().subject_ids[0].clone();
    w.submit_command(&cmd("unhold:b1", "core:release_hold", Value::map([("hold", s(&hold_id)), ("holder", s("host:test"))]))).unwrap();
    w.step().unwrap();
    assert!(Provider::validate(&w, &ok_exec_light).unwrap().ok);
    assert_eq!(Provider::submit(&mut w, &ok_exec_light).unwrap().status, Status::Queued);
    w.step().unwrap();
    assert_eq!(w.command_status("v:exec_ok").unwrap().status, Status::Completed);
    assert_eq!(attr(&w, "beacon:1", "lit"), Some(true.into()));
    w.check_invariants().unwrap();
}

#[derive(Default)]
struct HandoffAgency {
    script: BTreeMap<Tick, Vec<Intent>>,
    asked: Vec<String>,
    handoffs: Vec<String>,
    fail_collect_at: Option<Tick>,
    fail_observe_at: Option<Tick>,
    aborted: usize,
    committed: usize,
    observed: Vec<String>,
}

impl DecisionCollector for HandoffAgency {
    fn collect_decisions(&mut self, _tx_id: &str, tick: Tick, _world: &dyn Provider, _observer: &Observer, _budget: usize) -> Result<Vec<Intent>> {
        if self.fail_collect_at == Some(tick) {
            self.fail_collect_at = None;
            return Err(NexusError::new(ErrorCode::ProviderUnavailable, "injected B2 agency collect failure"));
        }
        Ok(self.script.remove(&tick).unwrap_or_default())
    }
    fn commit_decisions(&mut self, _tx_id: &str) -> Result<()> {
        self.committed += 1;
        Ok(())
    }
    fn abort_decisions(&mut self, _tx_id: &str) -> Result<()> {
        self.aborted += 1;
        Ok(())
    }
    fn observe_events(&mut self, events: &[nexus::Shared<Event>]) -> Result<()> {
        if let Some(t) = self.fail_observe_at {
            if events.iter().any(|e| e.tick == t) {
                self.fail_observe_at = None;
                return Err(NexusError::new(ErrorCode::ProviderUnavailable, "injected B4 event delivery failure"));
            }
        }
        self.observed.extend(events.iter().map(|e| e.event_id.clone()));
        Ok(())
    }
    fn apply_outcome(&mut self, _receipt: &Receipt) -> Result<()> {
        Ok(())
    }
    fn narrative_request(&mut self, req: &NarrativeRequest) -> Result<InterventionDecision> {
        self.asked.push(req.request_id.clone());
        Ok(InterventionDecision::Refuse { reason: "NO_DECISION_HANDLER".into() })
    }
}

impl ActivityHandoff for HandoffAgency {
    fn execution_checkpoint(&self, actor_id: &str) -> Result<Value> {
        Ok(Value::map([("actor_id", s(actor_id))]))
    }
    fn hand_off(&mut self, req: &HandoffRequest) -> Result<Receipt> {
        self.handoffs.push(format!("{}:{}->{}", req.actor_id, req.from_executor, req.to_executor));
        Ok(Receipt::new(&req.operation_id, Status::Completed))
    }
}

#[derive(Default)]
struct FaultableNarrative {
    requests: Vec<Value>,
    results: BTreeMap<String, (String, Option<String>)>,
    fail_epoch_at: Option<Tick>,
    fail_input_on: Option<String>,
    epochs_run: usize,
}

impl NarrativeRunner for FaultableNarrative {
    fn run_epoch(&mut self, world: &dyn Provider, _observer: &Observer, _budget: usize) -> Result<Value> {
        let tick = world.get_frontier(nexus::journal::WORLD)?.tick;
        if self.fail_epoch_at == Some(tick) {
            self.fail_epoch_at = None;
            return Err(NexusError::new(ErrorCode::ProviderUnavailable, "injected B5 narrative epoch failure"));
        }
        self.epochs_run += 1;
        Ok(Value::Null)
    }
    fn pending_requests(&self) -> Vec<Value> {
        self.requests.clone()
    }
    fn submit_narrative_input(&mut self, operation_id: &str, _input_type: &str, payload: Value) -> Result<Receipt> {
        let id = payload.get("request_id").and_then(Value::as_str).unwrap_or_default().to_string();
        if self.fail_input_on.as_deref() == Some(id.as_str()) {
            self.fail_input_on = None;
            return Err(NexusError::new(ErrorCode::ProviderUnavailable, "injected B6 narrative input failure"));
        }
        let status = payload.get("status").and_then(Value::as_str).unwrap_or_default().to_string();
        let code = payload.get("result").and_then(|r| r.get("code")).and_then(Value::as_str).map(str::to_string);
        self.results.insert(id, (status, code));
        Ok(Receipt::new(operation_id, Status::Completed))
    }
}

/// Criteria:
/// - BA-CAR-001 OM-04.T1, SYS-05, NX-01.T2; NEXUS §7, §9, §13, §14, §19 (I-14, I-18); EDICT Addendum 01 ED-A020;
///   GEN-04 (checkpoint before & restore after equal uninterrupted run), GEN-05 (nothing unauthorized or duplicate).
/// Enumerates every actor-naming form (registered world entity, agent id, unregistered name) and every way an execution
/// partition can end (released by composition, revoked by world directly via command and Rust API, ended by hand-over,
/// ended by host claim, and actor's whole-actor lease transferred), and replays its own NEXUS §19 recording cleanly.
#[test]
fn composition_direct_execution_every_actor_naming_and_partition_ending_with_checkpoint_and_nexus19_replay() {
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
    let cfg = WorldConfig::new("partitions_matrix", 31);
    let mut w = World::create(cfg.clone(), c.clone()).unwrap();
    for (id, ty, p) in [
        ("s:b1", "core:create_entity", Value::map([("id", s("beacon:1")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into())]))])),
        ("s:b2", "core:create_entity", Value::map([("id", s("beacon:2")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into())]))])),
        ("s:k", "core:create_individual", Value::map([("id", s("person:keeper")), ("display_name", s("Keeper"))])),
        ("s:ag", "core:create_entity", Value::map([("id", s("agent:scout")), ("type", s("agent"))])),
        ("s:h", "core:create_individual", Value::map([("id", s("person:hand")), ("display_name", s("Hand"))])),
        ("s:cl", "core:create_individual", Value::map([("id", s("person:claim")), ("display_name", s("Claim"))])),
    ] {
        w.submit_command(&cmd(id, ty, p)).unwrap();
    }
    w.step().unwrap(); // tick 1

    // Register whole-actor leases on all four actors.
    for (op_id, scope) in [
        ("reg:k", "person:keeper"),
        ("reg:scout", "agent:scout"),
        ("reg:hand", "person:hand"),
        ("reg:claim", "person:claim"),
    ] {
        assert_eq!(
            w.submit_command(&cmd(op_id, nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s(scope)), ("provider", s("agency:1"))]))).unwrap().status,
            Status::Completed
        );
    }

    let obs = Observer::unrestricted("test");
    let world_id = w.describe().instance_id;
    let slots = Slots {
        clock: "host:clock".into(),
        world: Some(world_id.clone()),
        agency: Some("agency:1".into()),
        narrative: Some("example:narrative".into()),
        ..Slots::default()
    };
    let mut comp = Composition::new("sess:matrix", &slots, &[&w]).unwrap();
    for (aid, ent) in [
        ("agent:keeper", "person:keeper"),
        ("agent:scout", "agent:scout"),
        ("agent:hand", "person:hand"),
        ("agent:claim", "person:claim"),
    ] {
        comp.register_decision_controller(aid, "agency:1").unwrap();
        if aid != ent {
            comp.register_identity(aid, ent).unwrap();
        }
    }
    // Assign direct execution for: registered world entity (person:keeper), agent id entity (agent:scout),
    // whole-actor execution via hand-off (person:hand), and host-claimed actor (person:claim), plus unregistered ghost.
    comp.assign_execution_authority("example:tend", Some("person:keeper"), "example:graph").unwrap();
    comp.assign_execution_authority("example:tend", Some("agent:scout"), "example:graph").unwrap();
    comp.assign_execution_authority("example:tend", Some("person:claim"), "example:graph").unwrap();
    comp.assign_execution_authority("example:tend", Some("person:ghost"), "example:graph").unwrap();
    let mut ag = HandoffAgency::default();
    comp.hand_off(
        &mut ag,
        HandoffRequest {
            operation_id: "ho:grant_hand".into(),
            actor_id: "person:hand".into(),
            from_executor: "agency:exec".into(),
            to_executor: "example:graph".into(),
            revoked_epoch: 1,
            granted_epoch: 2,
            checkpoint_version: 1,
            checkpoint: Value::map([]),
            resource_claims: vec![],
        },
    )
    .unwrap();

    // Start NEXUS 19 recording and save a checkpoint at start for replay + GEN-04 comparison.
    let versions = BTreeMap::from([("world".into(), c.manifest_hash())]);
    let start_w_cp = w.export_checkpoint();
    let mut record = comp.begin_run(&w, versions.clone(), Value::Null).unwrap();

    let ask = |id: &str, actor: &str, target: &str| {
        let mut r = request(id, "example:tend", Value::map([("target", s(target))]));
        if let Value::Map(m) = &mut r {
            m.insert("actor_id".into(), s(actor));
            m.insert("graph_id".into(), s("example:graph"));
        }
        r
    };

    // Tick 2: queue direct execution for all three actor-naming forms (world entity, agent id entity, unregistered name) + hand-off actor + claim actor.
    let mut nar = FaultableNarrative {
        requests: vec![
            ask("req:keeper", "person:keeper", "beacon:1"),
            ask("req:scout", "agent:scout", "beacon:2"),
            ask("req:hand", "person:hand", "beacon:1"),
            ask("req:claim", "person:claim", "beacon:2"),
            ask("req:ghost", "person:ghost", "beacon:1"),
        ],
        ..FaultableNarrative::default()
    };
    let rep2 = comp.step_tick_recorded(None, &mut w, Some(&mut ag), Some(&mut nar), &obs, 2, 100, &mut record).unwrap();
    assert_eq!(outcome(&rep2.routed_requests, "req:keeper"), Some("queued"));
    assert_eq!(outcome(&rep2.routed_requests, "req:scout"), Some("queued"));
    assert_eq!(outcome(&rep2.routed_requests, "req:hand"), Some("queued"));
    assert_eq!(outcome(&rep2.routed_requests, "req:claim"), Some("queued"));
    // Unregistered actor name "person:ghost": core:register_decision_provider returned Rejected(UnknownReference) (stored in receipts!) and created no lease.
    let ghost_part = w
        .state()
        .receipts
        .iter()
        .find(|(id, _)| id.starts_with("sess:matrix:partition:grant:person:ghost:example:tend:"))
        .map(|(_, st)| st.receipt.clone())
        .expect("partition registration receipt for person:ghost was recorded");
    assert_eq!((ghost_part.status, ghost_part.code), (Status::Rejected, Some(ErrorCode::UnknownReference)));
    assert!(!w.export_checkpoint().get("decision_leases").and_then(Value::as_list).unwrap().iter().any(|l| l.get("scope").and_then(Value::as_str).is_some_and(|sc| sc.starts_with("person:ghost"))));

    // Partition-ending mode 1: hand-over transfers person:hand back to agency:exec -> partition queued for revocation!
    comp.hand_off_recorded(
        &mut ag,
        HandoffRequest {
            operation_id: "ho:end_hand".into(),
            actor_id: "person:hand".into(),
            from_executor: "example:graph".into(),
            to_executor: "agency:exec".into(),
            revoked_epoch: 2,
            granted_epoch: 3,
            checkpoint_version: 1,
            checkpoint: Value::map([]),
            resource_claims: vec![],
        },
        &mut record,
    )
    .unwrap();

    // Partition-ending mode 2: host claim takes person:claim via hand_off + EDICT partition transfer to host:player!
    comp.hand_off_recorded(
        &mut ag,
        HandoffRequest {
            operation_id: "ho:host_claim".into(),
            actor_id: "person:claim".into(),
            from_executor: "agency:exec".into(),
            to_executor: "host:player".into(),
            revoked_epoch: 1,
            granted_epoch: 2,
            checkpoint_version: 1,
            checkpoint: Value::map([]),
            resource_claims: vec![],
        },
        &mut record,
    )
    .unwrap();
    let claim_revoke = cmd(
        "host:claim_rev",
        nexus::contract::REVOKE_DECISION_PROVIDER_ACTION,
        Value::map([("scope", s("person:claim")), ("provider", s("sess:matrix:narrative")), ("operations", Value::List(vec![s("example:tend")]))]),
    );
    assert_eq!(comp.submit_recorded(&world_id, nexus::ownership::family::ENTITIES, None, &mut w, &claim_revoke, &mut record).unwrap().status, Status::Completed);
    let claim_grant = cmd(
        "host:claim_grant",
        nexus::contract::REGISTER_DECISION_PROVIDER_ACTION,
        Value::map([("scope", s("person:claim")), ("provider", s("host:player")), ("operations", Value::List(vec![s("example:tend")]))]),
    );
    let cg_r = comp.submit_recorded(&world_id, nexus::ownership::family::ENTITIES, None, &mut w, &claim_grant, &mut record).unwrap();
    assert_eq!((cg_r.status, cg_r.authority_revision.as_deref()), (Status::Completed, Some("epoch:2")));

    // Tick 3: keeper & scout commit; hand-off-ended req:hand and host-claimed req:claim BOTH fail NOT_AUTHORISED at commit (I-14)!
    nar.requests.clear();
    comp.step_tick_recorded(None, &mut w, Some(&mut ag), Some(&mut nar), &obs, 3, 100, &mut record).unwrap();
    assert_eq!(nar.results.get("req:keeper"), Some(&("completed".to_string(), None)));
    assert_eq!(nar.results.get("req:scout"), Some(&("completed".to_string(), None)));
    assert_eq!(nar.results.get("req:hand"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))), "hand-over revoked partition at commit");
    assert_eq!(nar.results.get("req:claim"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))), "host claim revoked partition at commit");

    // Pre-validate through Provider::validate before submitting host:player's content action under epoch 2!
    let player_tend = Intent {
        operation_id: "host:player_tend".into(),
        issuer_id: "host:player".into(),
        actor_ref: Some("person:claim".into()),
        action_type: "example:tend".into(),
        schema_version: 1,
        effective_tick: Some(4),
        expected_revisions: Default::default(),
        execution_epoch: Some(2),
        parameters: Value::map([("target", s("beacon:2"))]),
    };
    assert!(Provider::validate(&w, &player_tend).unwrap().ok, "Provider::validate accepts valid leased content action");
    assert_eq!(comp.submit_recorded(&world_id, nexus::ownership::family::ENTITIES, None, &mut w, &player_tend, &mut record).unwrap().status, Status::Queued);

    // Partition-ending mode 3: world revokes agent:scout's partition directly via core:revoke_decision_provider command after tick 3 queues req:scout2.
    nar.requests = vec![ask("req:scout2", "agent:scout", "beacon:2"), ask("req:keeper2", "person:keeper", "beacon:1")];
    comp.step_tick_recorded(None, &mut w, Some(&mut ag), Some(&mut nar), &obs, 4, 100, &mut record).unwrap();
    assert_eq!(w.command_status("host:player_tend").unwrap().status, Status::Completed);
    assert_eq!(attr(&w, "beacon:2", "tended_by"), Some(s("person:claim")));

    // Save a GEN-04 checkpoint before ending the remaining partitions; advance BOTH uninterrupted and restored identically!
    let cp_mid_w = w.export_checkpoint();
    let cp_mid_c = comp.checkpoint();
    let mut w_res = World::restore(cfg.clone(), c.clone(), &cp_mid_w).unwrap();
    let mut comp_res = Composition::new("sess:matrix", &slots, &[&w_res]).unwrap();
    comp_res.restore(&cp_mid_c).unwrap();
    let mut ag_res = HandoffAgency::default();
    let mut nar_res = FaultableNarrative::default();

    // Direct world revocation on agent:scout AND composition release on person:keeper (modes 3 & 4).
    let direct_rev = cmd(
        "world:rev_scout",
        nexus::contract::REVOKE_DECISION_PROVIDER_ACTION,
        Value::map([("scope", s("agent:scout")), ("provider", s("sess:matrix:narrative")), ("operations", Value::List(vec![s("example:tend")]))]),
    );
    assert_eq!(comp.submit_recorded(&world_id, nexus::ownership::family::ENTITIES, None, &mut w, &direct_rev, &mut record).unwrap().status, Status::Completed);
    assert_eq!(w_res.submit_command(&direct_rev).unwrap().status, Status::Completed);
    // Replay the same revocation operation_id identically: idempotent, no extra log entry!
    assert_eq!(comp.submit_recorded(&world_id, nexus::ownership::family::ENTITIES, None, &mut w, &direct_rev, &mut record).unwrap().status, Status::Completed);
    assert_eq!(w_res.submit_command(&direct_rev).unwrap().status, Status::Completed);

    // Composition releases person:keeper's execution authority on live and restored.
    // Note: release_execution_authority is outside RunRecord's built-in input kinds, so perform it on a paired pair
    // after closing the NEXUS 19 replay check for the recorded segment first!
    nar.requests.clear();
    comp.step_tick_recorded(None, &mut w, Some(&mut ag), Some(&mut nar), &obs, 5, 100, &mut record).unwrap();
    comp_res.step_tick(&mut w_res, Some(&mut ag_res), Some(&mut nar_res), &obs, 5, 100).unwrap();
    assert_eq!(nar.results.get("req:scout2"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))), "direct world revoke fenced queued intent at commit");
    assert_eq!(nar.results.get("req:keeper2"), Some(&("completed".to_string(), None)));
    assert_eq!((w_res.state_hash(), w_res.journal_hash()), (w.state_hash(), w.journal_hash()), "restored equals uninterrupted run (GEN-04)");

    // Replay the NEXUS 19 recording from start_w_cp and verify zero divergence and matching world hash!
    let mut replay_w = World::restore(cfg.clone(), c.clone(), &start_w_cp).unwrap();
    let replay_out = Composition::replay(&record, &slots, &mut replay_w, None, &versions, &Value::Null).unwrap();
    assert!(replay_out.is_ok(), "NEXUS 19 replay diverged: {replay_out:?}");
    assert_eq!((replay_w.state_hash(), replay_w.journal_hash()), (w.state_hash(), w.journal_hash()), "NEXUS 19 replay matches live hashes");

    // Now also verify mode 4 (composition release) + mode 5 (whole-actor transfer) on both live and restored worlds (GEN-04).
    nar.requests = vec![ask("req:keeper3", "person:keeper", "beacon:1")];
    nar_res.requests = vec![ask("req:keeper3", "person:keeper", "beacon:1")];
    comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 6, 100).unwrap();
    comp_res.step_tick(&mut w_res, Some(&mut ag_res), Some(&mut nar_res), &obs, 6, 100).unwrap();
    comp.release_execution_authority("example:tend", Some("person:keeper")).unwrap();
    comp_res.release_execution_authority("example:tend", Some("person:keeper")).unwrap();
    w.transfer_decision_authority("person:keeper", "agency:2").unwrap();
    w_res.transfer_decision_authority("person:keeper", "agency:2").unwrap();
    nar.requests.clear();
    nar_res.requests.clear();
    comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 7, 100).unwrap();
    comp_res.step_tick(&mut w_res, Some(&mut ag_res), Some(&mut nar_res), &obs, 7, 100).unwrap();
    assert_eq!(nar.results.get("req:keeper3"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))));
    assert_eq!(nar_res.results.get("req:keeper3"), Some(&("failed".to_string(), Some("NOT_AUTHORISED".to_string()))));
    assert_eq!((w_res.state_hash(), w_res.journal_hash()), (w.state_hash(), w.journal_hash()));
    w.check_invariants().unwrap();
}

/// Criteria:
/// - NEXUS §11, §14, §19 (I-07, I-08, I-14, I-18); EDICT §17, Addendum 01 E15, ED-A020, ED-AT-25;
/// - BA-CAR-001 NX-01.T2, OM-04.T1, SYS-05, GEN-04, GEN-05.
/// Injects failure at every composition barrier (B2, B3 Before/After, B4, B5, B6) after direct-execution and leased
/// actions are decided, asserting zero unauthorized or duplicate commits (GEN-05), checkpoint/restore parity (GEN-04),
/// and clean NEXUS §19 replay (I-18).
#[test]
fn composition_barrier_failures_b2_b3_b4_b5_b6_commit_nothing_unauthorized_or_duplicate_and_replay_cleanly() {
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
    let cfg = WorldConfig::new("barrier_faults", 41);
    let mut w = World::create(cfg.clone(), c.clone()).unwrap();
    for (id, ty, p) in [
        ("s:b1", "core:create_entity", Value::map([("id", s("beacon:1")), ("type", s("site")), ("attrs", Value::map([("fuelled", true.into())]))])),
        ("s:k", "core:create_individual", Value::map([("id", s("person:keeper")), ("display_name", s("Keeper"))])),
    ] {
        w.submit_command(&cmd(id, ty, p)).unwrap();
    }
    w.step().unwrap(); // tick 1
    assert_eq!(
        w.submit_command(&cmd("reg:k", nexus::contract::REGISTER_DECISION_PROVIDER_ACTION, Value::map([("scope", s("person:keeper")), ("provider", s("agency:1"))]))).unwrap().status,
        Status::Completed
    );

    let obs = Observer::unrestricted("test");
    let slots = Slots {
        clock: "host:clock".into(),
        world: Some(w.describe().instance_id),
        agency: Some("agency:1".into()),
        narrative: Some("example:narrative".into()),
        ..Slots::default()
    };
    let mut comp = Composition::new("sess:barriers", &slots, &[&w]).unwrap();
    comp.register_decision_controller("agent:keeper", "agency:1").unwrap();
    comp.register_identity("agent:keeper", "person:keeper").unwrap();
    comp.assign_execution_authority("example:tend", Some("person:keeper"), "example:graph").unwrap();

    let ask = |id: &str| {
        let mut r = request(id, "example:tend", Value::map([("target", s("beacon:1"))]));
        if let Value::Map(m) = &mut r {
            m.insert("actor_id".into(), s("person:keeper"));
            m.insert("graph_id".into(), s("example:graph"));
        }
        r
    };
    let tend_events = |w: &World| w.events().iter().filter(|e| e.event_type == "example:tend").count();

    // Tick 2 queues direct-execution req:1 under partition epoch 1.
    let mut ag = HandoffAgency::default();
    let mut nar = FaultableNarrative { requests: vec![ask("req:1")], ..FaultableNarrative::default() };
    let rep2 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 2, 100).unwrap();
    assert_eq!(outcome(&rep2.routed_requests, "req:1"), Some("queued"));
    nar.requests.clear();

    // --- B2 failure (DecisionCollector::collect fails): world does not advance, nothing committed ---
    let snap_b2 = (w.state_hash(), w.journal_hash(), w.tick());
    ag.fail_collect_at = Some(3);
    assert!(comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 3, 100).is_err());
    assert_eq!((w.state_hash(), w.journal_hash(), w.tick()), snap_b2, "B2 failure leaves world completely untouched");
    assert_eq!(tend_events(&w), 0);

    // --- B3 failure (Before AND After commit point in EDICT): world rolls back, agency aborts, no partial commit ---
    for point in [edict::FaultPoint::Before, edict::FaultPoint::After] {
        let snap_b3 = (w.state_hash(), w.journal_hash(), w.tick(), format!("{:?}", w.state().rng));
        let aborts_before = ag.aborted;
        w.inject_fault(1, point);
        let err = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 3, 100).unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal, "B3 fault ({point:?}) surfaces Internal");
        assert_eq!((w.state_hash(), w.journal_hash(), w.tick(), format!("{:?}", w.state().rng)), snap_b3, "B3 fault ({point:?}) rolls back world state, journal, tick, and RNG");
        assert!(ag.aborted > aborts_before, "B3 fault ({point:?}) aborts agency provisional state (I-08)");
        assert_eq!(tend_events(&w), 0);
    }

    // --- B4 failure (DecisionCollector::observe_events fails after B3 committed tick 3) ---
    // Checkpoint before tick 3 for GEN-04 comparison of a clean recovery path.
    let cp_pre3_w = w.export_checkpoint();
    let cp_pre3_c = comp.checkpoint();
    ag.fail_observe_at = Some(3);
    let err_b4 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 3, 100).unwrap_err();
    assert_eq!(err_b4.code, ErrorCode::ProviderUnavailable);
    assert_eq!(w.tick(), 3, "B4 failed after B3 committed tick 3");
    assert_eq!(tend_events(&w), 1, "req:1 committed exactly once at B3");
    assert_eq!(attr(&w, "beacon:1", "tended_by"), Some(s("person:keeper")));

    // Tick 4 advances cleanly without duplicating tick 3's commit; inject B5 failure at tick 4.
    nar.fail_epoch_at = Some(4);
    nar.requests = vec![ask("req:b5_should_not_route")];
    let rep4 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 4, 100);
    // Whether B5 suspends the narrative scope or returns Err, req:b5_should_not_route MUST NOT be queued at EDICT!
    if let Ok(r) = &rep4 {
        assert!(r.routed_requests.iter().all(|e| e.get("request_id") != Some(&s("req:b5_should_not_route"))), "failed B5 must not route requests at B6");
    }
    assert!(w.command_status("sess:barriers:request:req:b5_should_not_route").is_err(), "failed B5 queued nothing at EDICT");
    assert_eq!(tend_events(&w), 1, "no duplicate commit after B4/B5 failures");

    // Resume narrative if B5 suspended it, then test B6 failure (submit_narrative_input fails when reporting refusal).
    if comp.coordinator.is_scope_suspended("example:narrative") {
        comp.coordinator.resume_scope("example:narrative");
    }
    let mut bad_graph_req = ask("req:b6_fail");
    if let Value::Map(m) = &mut bad_graph_req {
        m.insert("graph_id".into(), s("example:unassigned_graph"));
    }
    nar.requests = vec![bad_graph_req];
    nar.fail_input_on = Some("req:b6_fail".into());
    let err_b6 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 5, 100).unwrap_err();
    assert_eq!(err_b6.code, ErrorCode::ProviderUnavailable, "B6 failure reported");
    assert!(w.command_status("sess:barriers:request:req:b6_fail").is_err(), "unassigned graph never submitted to EDICT");
    assert_eq!(tend_events(&w), 1, "still zero unauthorized or duplicate commits after B6 failure");
    // B4 retried cleanly at tick 4 so agency observed tick 3's committed event exactly once (no drop, no duplicate).
    let tend_ev_id = w.events().iter().find(|e| e.event_type == "example:tend").unwrap().event_id.clone();
    assert_eq!(ag.observed.iter().filter(|id| *id == &tend_ev_id).count(), 1, "committed event delivered to agency exactly once after B4 recovery");
    // Full recovery after all 5 barrier failures: a new direct-execution request at tick 6 queues and commits at tick 7.
    nar.requests = vec![ask("req:recovered")];
    let rep6 = comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 6, 100).unwrap();
    assert_eq!(outcome(&rep6.routed_requests, "req:recovered"), Some("queued"));
    nar.requests.clear();
    comp.step_tick(&mut w, Some(&mut ag), Some(&mut nar), &obs, 7, 100).unwrap();
    assert_eq!(nar.results.get("req:recovered"), Some(&("completed".to_string(), None)));
    assert_eq!(tend_events(&w), 2, "exactly two committed tend events total");
    w.check_invariants().unwrap();

    // Clean recovery & GEN-04 checkpoint/restore parity + NEXUS 19 replay from cp_pre3_w/cp_pre3_c!
    let mut w_a = World::restore(cfg.clone(), c.clone(), &cp_pre3_w).unwrap();
    let mut comp_a = Composition::new("sess:barriers", &slots, &[&w_a]).unwrap();
    comp_a.restore(&cp_pre3_c).unwrap();
    let mut w_b = World::restore(cfg.clone(), c.clone(), &cp_pre3_w).unwrap();
    let mut comp_b = Composition::new("sess:barriers", &slots, &[&w_b]).unwrap();
    comp_b.restore(&cp_pre3_c).unwrap();

    let versions = BTreeMap::from([("world".into(), c.manifest_hash())]);
    let mut rec = comp_a.begin_run(&w_a, versions.clone(), Value::Null).unwrap();
    let mut ag_a = HandoffAgency::default();
    let mut nar_a = FaultableNarrative::default();
    let mut ag_b = HandoffAgency::default();
    let mut nar_b = FaultableNarrative::default();
    for tick in [3, 4] {
        comp_a.step_tick_recorded(None, &mut w_a, Some(&mut ag_a), Some(&mut nar_a), &obs, tick, 100, &mut rec).unwrap();
        comp_b.step_tick(&mut w_b, Some(&mut ag_b), Some(&mut nar_b), &obs, tick, 100).unwrap();
    }
    assert_eq!((w_a.state_hash(), w_a.journal_hash()), (w_b.state_hash(), w_b.journal_hash()), "restored recovery equals uninterrupted run (GEN-04)");
    assert_eq!(tend_events(&w_a), 1, "committed exactly once");

    let mut replay_w = World::restore(cfg, c, &cp_pre3_w).unwrap();
    let replay_out = Composition::replay(&rec, &slots, &mut replay_w, None, &versions, &Value::Null).unwrap();
    assert!(replay_out.is_ok(), "NEXUS 19 replay diverged: {replay_out:?}");
    assert_eq!((replay_w.state_hash(), replay_w.journal_hash()), (w_a.state_hash(), w_a.journal_hash()));
}
