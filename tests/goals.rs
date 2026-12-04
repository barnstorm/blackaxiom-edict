//! Goals as the world keeps them (spec 14.1; NEXUS 7: persistent goals are the world's, with authorised updates
//! from agency). An actor's goal is set through the contract, may be cancelled by the same authority, is completed
//! or expired by the world's own evaluation, and is read back through the shared query.

use edict::*;
use nexus::{Intent, Observer, Provider, SharedQuery, Status, Value};

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

fn setup() -> World {
    let mut w = World::create(WorldConfig::new("goals", 3), Content::new()).unwrap();
    w.submit_command(&cmd("p", "core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A"))]))).unwrap();
    w.step().unwrap();
    w
}

#[test]
fn a_goal_is_set_read_and_cancelled_through_the_contract_and_its_events_say_whose_and_which() {
    let mut w = setup();
    assert_eq!(w.submit_command(&cmd("g1", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:find_report"))]))).unwrap().status, Status::Queued);
    w.step().unwrap();
    let set = w.events().iter().find(|e| e.event_type == "goal.set").expect("goal.set").clone();
    assert_eq!(set.payload.get("individual").and_then(Value::as_str), Some("person:a"));
    assert_eq!(set.payload.get("name").and_then(Value::as_str), Some("example:find_report"));
    assert_eq!(set.subject_ids, vec!["person:a".to_string()]);
    // Read back through the shared query: the holder's goals as the world keeps them.
    let obs = Observer::unrestricted("t");
    let all = w.query_at(None, &SharedQuery::Goals { holder: "person:a".into(), name: None }.to_value(), &obs).unwrap();
    assert_eq!(all.items.len(), 1);
    let g = &all.items[0];
    assert_eq!(g.get("holder").and_then(Value::as_str), Some("person:a"));
    assert_eq!(g.get("name").and_then(Value::as_str), Some("example:find_report"));
    assert_eq!(g.get("status").and_then(Value::as_str), Some("active"));
    assert_eq!(g.get("id").and_then(Value::as_str), Some("goal:person:a:example:find_report"));
    assert!(w.query_at(None, &SharedQuery::Goals { holder: "person:a".into(), name: Some("example:other".into()) }.to_value(), &obs).unwrap().items.is_empty());
    assert!(w.query_at(None, &SharedQuery::Goals { holder: "person:none".into(), name: None }.to_value(), &obs).unwrap().items.is_empty());
    // The authority that set it may cancel it (an authorised update from agency): the record says so and the event
    // names the goal; the world itself still completes or expires what stays active.
    assert_eq!(w.submit_command(&cmd("g2", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:find_report")), ("status", s("cancelled"))]))).unwrap().status, Status::Queued);
    w.step().unwrap();
    let cancelled = w.events().iter().find(|e| e.event_type == "goal.cancelled").expect("goal.cancelled").clone();
    for (k, v) in [("id", s("goal:person:a:example:find_report")), ("individual", s("person:a")), ("name", s("example:find_report"))] {
        assert_eq!(cancelled.payload.get(k), Some(&v), "{k}");
    }
    let all = w.query_at(None, &SharedQuery::Goals { holder: "person:a".into(), name: None }.to_value(), &obs).unwrap();
    assert_eq!(all.items[0].get("status").and_then(Value::as_str), Some("cancelled"));
    // Only active or cancelled may be written: completed and expired are the world's own verdicts.
    let r = w.submit_command(&cmd("g3", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:x")), ("status", s("completed"))]))).unwrap();
    assert_eq!((r.status, r.code), (Status::Rejected, Some(nexus::ErrorCode::InvalidSchema)));
    // The world owns the goal family in the integrated profile and says so through the contract.
    assert!(w.describe().authority_scopes.contains(&nexus::ownership::family::GOALS.to_string()));
}

#[test]
fn the_worlds_own_evaluation_ends_a_goal_and_its_event_says_whose() {
    let mut w = setup();
    w.submit_command(&cmd("g1", "core:set_goal", Value::map([("individual", s("person:a")), ("name", s("example:hurry")), ("deadline_tick", 1.into())]))).unwrap();
    w.step().unwrap();
    let expired = w.events().iter().find(|e| e.event_type == "goal.expired").expect("goal.expired").clone();
    assert_eq!((expired.payload.get("individual").and_then(Value::as_str), expired.payload.get("name").and_then(Value::as_str)), (Some("person:a"), Some("example:hurry")));
}
