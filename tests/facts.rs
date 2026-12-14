//! Facts as base spec 13.1 defines them: a definition with cardinality and current-or-historical kind, a
//! validity interval and a source event. Historical facts never change; a correction is a new fact (spec 20).

use edict::*;
use nexus::{Intent, Observer, Provider, SharedQuery, Status, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

struct T {
    w: World,
    n: usize,
}

impl T {
    fn new() -> T {
        T { w: World::create(WorldConfig::new("facts", 3), Content::new()).unwrap(), n: 0 }
    }
    fn run(&mut self, ty: &str, p: &[(&'static str, Value)]) -> Status {
        self.n += 1;
        let id = format!("op{}", self.n);
        let r = self.w.submit_command(&cmd(&id, ty, Value::map(p.iter().cloned()))).unwrap();
        if r.status == Status::Rejected {
            return Status::Rejected;
        }
        self.w.step().unwrap();
        self.w.command_status(&id).unwrap().status
    }
    fn fact(&self, id: &str) -> Value {
        let page = self.w.query(&Value::map([("kind", s("records")), ("collection", s("facts")), ("id", s(id))]), &Observer::unrestricted("t")).unwrap();
        page.items.into_iter().find(|f| f.get("id") == Some(&s(id))).unwrap_or_else(|| panic!("no fact {id}"))
    }
}

#[test]
fn a_historical_fact_cannot_be_overwritten_only_corrected() {
    let mut t = T::new();
    assert_eq!(t.run("core:define_fact", &[("predicate", s("example:opened_by")), ("cardinality", s("one")), ("kind", s("historical"))]), Status::Completed);
    assert_eq!(
        t.run("core:assert_fact", &[("id", s("fact:gate")), ("subject", s("gate:north")), ("predicate", s("example:opened_by")), ("value", s("person:a")), ("valid_from", 0.into()), ("source_event", s("event:origin"))]),
        Status::Completed
    );
    let f = t.fact("fact:gate");
    assert_eq!(f.get("kind"), Some(&s("historical")), "the definition's kind applies");
    assert_eq!(f.get("source_event"), Some(&s("event:origin")));
    assert_eq!(t.run("core:update_fact", &[("fact", s("fact:gate")), ("value", s("person:b"))]), Status::Failed, "history does not change");
    assert_eq!(t.fact("fact:gate").get("value"), Some(&s("person:a")));
    // A correction is a new fact; the old one keeps its value and gains a link.
    assert_eq!(
        t.run("core:assert_fact", &[("id", s("fact:gate2")), ("subject", s("gate:north")), ("predicate", s("example:opened_by")), ("value", s("person:c")), ("corrects", s("fact:gate"))]),
        Status::Completed
    );
    let old = t.fact("fact:gate");
    assert_eq!(old.get("value"), Some(&s("person:a")));
    assert_eq!(old.get("superseded_by"), Some(&s("fact:gate2")));
    assert!(t.w.events().iter().any(|e| e.event_type == "fact.corrected"));
    // A correction must be about the same subject and predicate.
    assert_eq!(t.run("core:assert_fact", &[("subject", s("gate:south")), ("predicate", s("example:opened_by")), ("corrects", s("fact:gate2"))]), Status::Failed);
}

#[test]
fn a_kind_that_contradicts_the_definition_is_refused() {
    let mut t = T::new();
    t.run("core:define_fact", &[("predicate", s("example:opened_by")), ("kind", s("historical"))]);
    assert_eq!(t.run("core:assert_fact", &[("subject", s("gate:north")), ("predicate", s("example:opened_by")), ("kind", s("current"))]), Status::Failed);
}

#[test]
fn cardinality_one_keeps_one_live_current_fact_per_subject() {
    let mut t = T::new();
    t.run("core:define_fact", &[("predicate", s("example:status")), ("cardinality", s("one"))]);
    assert_eq!(t.run("core:assert_fact", &[("id", s("fact:s1")), ("subject", s("door:1")), ("predicate", s("example:status")), ("value", s("open"))]), Status::Completed);
    assert_eq!(t.run("core:assert_fact", &[("subject", s("door:1")), ("predicate", s("example:status")), ("value", s("shut"))]), Status::Failed, "a second live value is refused");
    assert_eq!(t.run("core:assert_fact", &[("subject", s("door:2")), ("predicate", s("example:status")), ("value", s("shut"))]), Status::Completed, "another subject is fine");
    assert_eq!(t.run("core:update_fact", &[("fact", s("fact:s1")), ("value", s("shut"))]), Status::Completed, "a current fact changes by update");
    // Undefined predicates keep the old behaviour: current, many.
    assert_eq!(t.run("core:assert_fact", &[("subject", s("x")), ("predicate", s("example:free"))]), Status::Completed);
    assert_eq!(t.run("core:assert_fact", &[("subject", s("x")), ("predicate", s("example:free"))]), Status::Completed);
}

#[test]
fn malformed_fact_commands_are_rejected() {
    let mut t = T::new();
    assert_eq!(t.run("core:define_fact", &[("predicate", s("p")), ("cardinality", s("several"))]), Status::Rejected);
    assert_eq!(t.run("core:assert_fact", &[("subject", s("x")), ("predicate", s("p")), ("valid_from", 5.into()), ("valid_until", 2.into())]), Status::Rejected);
    assert_eq!(t.run("core:define_fact", &[("predicate", s("q"))]), Status::Completed);
    assert_eq!(t.run("core:define_fact", &[("predicate", s("q"))]), Status::Failed, "a predicate is defined once");
}

#[test]
fn a_channel_s_reliability_grades_what_arrives() {
    let mut t = T::new();
    for (id, name) in [("individual:a", "A"), ("individual:b", "B")] {
        assert_eq!(t.run("core:create_individual", &[("id", s(id)), ("display_name", s(name))]), Status::Completed);
    }
    assert_eq!(t.run("core:assert_fact", &[("id", s("fact:r")), ("subject", s("thing:1")), ("predicate", s("seen"))]), Status::Completed);
    assert_eq!(t.run("core:create_channel", &[("id", s("channel:rumour")), ("delay", 0.into()), ("reliability", 400.into())]), Status::Completed);
    assert_eq!(
        t.run("core:transmit_information", &[("channel", s("channel:rumour")), ("sender", s("individual:a")), ("recipient", s("individual:b")), ("fact", s("fact:r")), ("confidence", 800.into())]),
        Status::Completed
    );
    t.w.step().unwrap();
    let page = t.w.query(&Value::map([("kind", s("records")), ("collection", s("beliefs")), ("id", s("belief:individual:b:fact:r"))]), &Observer::unrestricted("t")).unwrap();
    let b = page.items.into_iter().find(|x| x.get("id") == Some(&s("belief:individual:b:fact:r"))).expect("delivered");
    assert_eq!(b.get("confidence"), Some(&Value::Int(320)), "800 sent through a 400 channel");
}

#[test]
fn a_belief_can_be_revised_down_but_corroboration_never_lowers_it() {
    let mut t = T::new();
    assert_eq!(t.run("core:create_individual", &[("id", s("individual:a")), ("display_name", s("A"))]), Status::Completed);
    assert_eq!(t.run("core:assert_fact", &[("id", s("fact:r")), ("subject", s("thing:1")), ("predicate", s("seen"))]), Status::Completed);
    let conf = |t: &mut T| {
        let page = t.w.query(&Value::map([("kind", s("records")), ("collection", s("beliefs"))]), &Observer::unrestricted("t")).unwrap();
        page.items.into_iter().find(|x| x.get("id") == Some(&s("belief:individual:a:fact:r"))).and_then(|b| b.get("confidence").cloned())
    };
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("fact", s("fact:r")), ("confidence", 600.into())]), Status::Completed);
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("fact", s("fact:r")), ("confidence", 200.into())]), Status::Completed);
    assert_eq!(conf(&mut t), Some(Value::Int(600)), "the same source corroborating lower changes nothing");
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("fact", s("fact:r")), ("confidence", 200.into()), ("mode", s("revise"))]), Status::Completed);
    assert_eq!(conf(&mut t), Some(Value::Int(200)), "a revision sets it");
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("fact", s("fact:r")), ("confidence", 200.into()), ("mode", s("guess"))]), Status::Rejected);
}

#[test]
fn a_belief_may_be_about_a_proposition_the_world_holds_no_fact_for() {
    // Spec 13.2: a belief is an observer's assessment of a proposition, and it can differ from authoritative
    // state. An actor's belief that reaches the world through the contract (ANIMUS, NEXUS 7: persistent beliefs
    // are the world's, with authorised updates from agency) names what it is about: subject, predicate, value.
    // The world keeps it and asserts no fact for it; the committed event carries the proposition so that a
    // projection is written from the record (ANIMUS addendum A11).
    let mut t = T::new();
    assert_eq!(t.run("core:create_individual", &[("id", s("individual:a")), ("display_name", s("A"))]), Status::Completed);
    let id = "belief:individual:a:shelf:1:example:stock";
    let belief = |t: &mut T| {
        let page = t.w.query(&Value::map([("kind", s("records")), ("collection", s("beliefs"))]), &Observer::unrestricted("t")).unwrap();
        page.items.into_iter().find(|x| x.get("id") == Some(&s(id))).unwrap_or_else(|| panic!("no belief {id}"))
    };
    let prop = |value: &str| Value::map([("subject", s("shelf:1")), ("predicate", s("example:stock")), ("value", s(value))]);
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("proposition", prop("low")), ("confidence", 700.into()), ("source", s("perception:stock")), ("channel", s("direct"))]), Status::Completed);
    let b = belief(&mut t);
    assert_eq!(b.get("holder"), Some(&s("individual:a")));
    assert_eq!(b.get("subject"), Some(&s("shelf:1")));
    assert_eq!(b.get("predicate"), Some(&s("example:stock")));
    assert_eq!(b.get("value"), Some(&s("low")));
    assert_eq!(b.get("confidence"), Some(&Value::Int(700)));
    assert_eq!(b.get("fact"), None, "no world fact is asserted for it");
    let facts = t.w.query(&Value::map([("kind", s("records")), ("collection", s("facts"))]), &Observer::unrestricted("t")).unwrap();
    assert!(facts.items.is_empty(), "a belief is not a fact");
    let ev = t.w.events().iter().find(|e| e.event_type == "belief.updated").expect("belief.updated").clone();
    assert_eq!(ev.visibility, "belief:individual:a", "only the holder reads it");
    assert_eq!(ev.subject_ids, vec!["individual:a".to_string(), "shelf:1".to_string()]);
    for (k, v) in [("id", s(id)), ("holder", s("individual:a")), ("subject", s("shelf:1")), ("predicate", s("example:stock")), ("value", s("low")), ("confidence", Value::Int(700))] {
        assert_eq!(ev.payload.get(k), Some(&v), "{k}");
    }
    // The provenance travels with it (spec 13.2: a belief carries its provenance), so a projection keeps it.
    assert_eq!(ev.payload.get("sources"), Some(&Value::List(vec![s("perception:stock")])));
    // The same source again corroborates nothing; a second source does; a new value is what the holder now
    // believes, with the confidence the sources give it.
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("proposition", prop("low")), ("confidence", 500.into()), ("source", s("perception:stock"))]), Status::Completed);
    assert_eq!(belief(&mut t).get("confidence"), Some(&Value::Int(700)));
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("proposition", prop("empty")), ("confidence", 500.into()), ("source", s("rumour:b"))]), Status::Completed);
    let b = belief(&mut t);
    assert_eq!(b.get("value"), Some(&s("empty")));
    assert_eq!(b.get("confidence"), Some(&Value::Int(850)), "700 + (1000 - 700) * 500 / 1000");
    assert_eq!(b.get("sources"), Some(&Value::List(vec![s("perception:stock"), s("rumour:b")])));
    let last = t.w.events().iter().filter(|e| e.event_type == "belief.updated").last().unwrap();
    assert_eq!(last.payload.get("sources"), Some(&Value::List(vec![s("perception:stock"), s("rumour:b")])));
    assert_eq!(last.payload.get("confidence"), Some(&Value::Int(850)), "the committed confidence, not the request's");
    // The holder's observer is asked what it knows by the proposition's predicate.
    let q = SharedQuery::ObserverKnows { observer_id: "individual:a".into(), predicate: "example:stock".into() }.to_value();
    let page = t.w.query(&q, &Observer::scoped("individual:a", &["belief:individual:a"])).unwrap();
    assert_eq!(page.items[0].get("knows"), Some(&Value::Bool(true)));
    let page = t.w.query(&q, &Observer::scoped("individual:a", &[])).unwrap();
    assert!(page.items.is_empty(), "the holder's beliefs stay the holder's");
    // Exactly one of a fact or a proposition.
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("fact", s("fact:none")), ("proposition", prop("low")), ("confidence", 500.into())]), Status::Rejected);
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("confidence", 500.into())]), Status::Rejected);
    assert_eq!(t.run("core:set_belief", &[("holder", s("individual:a")), ("proposition", Value::map([("subject", s("shelf:1")), ("predicate", s("example:stock"))])), ("confidence", 500.into())]), Status::Rejected, "a proposition says its value");
}


#[test]
fn a_batch_of_beliefs_for_one_holder_is_one_command_and_one_event() {
    // NEXUS 16 (bulk, not a record at a time): an actor that forms several beliefs in a tick puts them to the world
    // as one command, and the world answers with one event; each belief is recorded exactly as the single command
    // records it, under the same id, with the same combination of sources.
    let mut w = World::create(WorldConfig::new("batch", 3), Content::new()).unwrap();
    w.submit_command(&cmd("p", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))]))).unwrap();
    w.step().unwrap();
    let prop = |subject: &str, predicate: &str, value: &str, confidence: i64, source: &str| {
        Value::map([("proposition", Value::map([("subject", s(subject)), ("predicate", s(predicate)), ("value", s(value))])), ("confidence", confidence.into()), ("source", s(source))])
    };
    let batch = |source: &str| Value::map([("holder", s("person:a")), ("beliefs", Value::List(vec![prop("shelf:1", "example:stock", "low", 700, source), prop("shelf:2", "example:stock", "empty", 500, source)]))]);
    assert_eq!(w.submit_command(&cmd("b1", "core:set_beliefs", batch("perception:stock"))).unwrap().status, Status::Queued);
    w.step().unwrap();
    let obs = Observer::unrestricted("t");
    let all = w.query_at(None, &SharedQuery::Beliefs { holder: "person:a".into(), subject: None }.to_value(), &obs).unwrap();
    assert_eq!(all.items.len(), 2, "each belief of the batch is a record");
    let stock = all.items.iter().find(|b| b.get("subject").and_then(Value::as_str) == Some("shelf:1")).unwrap();
    assert_eq!((stock.get("id").and_then(Value::as_str), stock.get("confidence").and_then(Value::as_int)), (Some("belief:person:a:shelf:1:example:stock"), Some(700)));
    assert_eq!(stock.get("sources"), Some(&Value::List(vec![s("perception:stock")])));
    let singles = w.events().iter().filter(|e| e.event_type == "belief.updated").count();
    let batches = w.events().iter().filter(|e| e.event_type == "beliefs.updated").cloned().collect::<Vec<_>>();
    assert_eq!((singles, batches.len()), (0, 1), "one event for the batch, none per belief");
    let ev = &batches[0];
    assert_eq!(ev.visibility, "belief:person:a", "only the holder reads it");
    assert_eq!(ev.subject_ids, vec!["person:a".to_string()]);
    let listed = ev.payload.get("beliefs").and_then(Value::as_list).unwrap();
    assert_eq!(listed.len(), 2);
    for (i, (subject, predicate, value, confidence)) in [("shelf:1", "example:stock", "low", 700), ("shelf:2", "example:stock", "empty", 500)].into_iter().enumerate() {
        for (k, v) in [("id", s(&format!("belief:person:a:{subject}:{predicate}"))), ("holder", s("person:a")), ("subject", s(subject)), ("predicate", s(predicate)), ("value", s(value)), ("confidence", Value::Int(confidence))] {
            assert_eq!(listed[i].get(k), Some(&v), "beliefs[{i}].{k}");
        }
    }
    // The same sources again corroborate nothing; a second source raises each as the single command would.
    assert_eq!(w.submit_command(&cmd("b2", "core:set_beliefs", batch("perception:stock"))).unwrap().status, Status::Queued);
    w.step().unwrap();
    let all = w.query_at(None, &SharedQuery::Beliefs { holder: "person:a".into(), subject: Some("shelf:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(all.items[0].get("confidence").and_then(Value::as_int), Some(700));
    assert_eq!(w.submit_command(&cmd("b3", "core:set_beliefs", batch("rumour:b"))).unwrap().status, Status::Queued);
    w.step().unwrap();
    let all = w.query_at(None, &SharedQuery::Beliefs { holder: "person:a".into(), subject: Some("shelf:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(all.items[0].get("confidence").and_then(Value::as_int), Some(910), "700 + (1000 - 700) * 700 / 1000: the entry's own confidence");
    assert_eq!(all.items[0].get("sources"), Some(&Value::List(vec![s("perception:stock"), s("rumour:b")])));
    // One bad entry refuses the whole batch, and nothing of it is recorded.
    let bad = Value::map([("holder", s("person:a")), ("beliefs", Value::List(vec![prop("shelf:3", "example:stock", "low", 700, "x"), Value::map([("proposition", Value::map([("subject", s("shelf:4")), ("predicate", s("example:stock"))])), ("confidence", 700.into())])]))]);
    let r = w.submit_command(&cmd("b4", "core:set_beliefs", bad)).unwrap();
    assert_eq!((r.status.clone(), r.code), (Status::Rejected, Some(nexus::ErrorCode::InvalidSchema)));
    w.step().unwrap();
    assert!(w.query_at(None, &SharedQuery::Beliefs { holder: "person:a".into(), subject: Some("shelf:3".into()) }.to_value(), &obs).unwrap().items.is_empty());
    // An empty batch is not a command.
    let r = w.submit_command(&cmd("b5", "core:set_beliefs", Value::map([("holder", s("person:a")), ("beliefs", Value::List(vec![]))]))).unwrap();
    assert_eq!((r.status, r.code), (Status::Rejected, Some(nexus::ErrorCode::InvalidSchema)));
}
