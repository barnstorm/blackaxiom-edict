//! Observer-scoped facts (Addendum 01 E8: "Keep authoritative facts, observer knowledge, and hypothetical beliefs
//! separate." and "Provide separate privileged and observer-scoped query surfaces."; ED-AT-22; BA-CAR-001 OR-04.T2:
//! hidden facts never leave through a restricted observer).
//!
//! A fact carries a visibility: an observer policy, its own or its definition's, `public` when neither names one.
//! Every read a restricted observer has is checked here against a fact it may not read: the shared fact queries a
//! hypothetical model is built from, at the current frontier and at a recorded one, the record query, the journal,
//! and the lineage of a historical query. The world comes from package JSON.

use edict::{World, WorldPackage};
use nexus::{json, EventFilter, Intent, Observer, Provider, SharedQuery, Status, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    }
}

const PACKAGE: &str = r#"{
  "format": "edict.world_package",
  "format_version": 1,
  "package_id": "example:secrets",
  "version": "0.1.0",
  "world": {"world_id": "secrets", "seed": 5, "profile": "persistent_society"},
  "content": {"resources": [], "rules": []},
  "initial_records": {
    "individuals": [
      {"id": "person:scout", "display_name": "Scout"},
      {"id": "person:ranger", "display_name": "Ranger"}
    ],
    "fact_definitions": [
      {"predicate": "example:cache_location", "cardinality": "one", "visibility": "example:rangers"},
      {"predicate": "example:weather"}
    ],
    "facts": [
      {"id": "fact:cache", "subject": "place:forest", "predicate": "example:cache_location", "value": "under the oak"},
      {"id": "fact:weather", "subject": "place:forest", "predicate": "example:weather", "value": "rain"},
      {"id": "fact:password", "subject": "place:gate", "predicate": "example:password", "value": "sesame", "visibility": "example:guards"}
    ]
  },
  "setup": []
}"#;

fn world() -> World {
    WorldPackage::from_value(&json::parse(PACKAGE).unwrap()).unwrap().instantiate(false).unwrap()
}

fn facts(w: &World, frontier: Option<&nexus::Frontier>, observer: &Observer) -> Vec<(String, String, Value)> {
    let q = SharedQuery::Facts { subject: None, predicate: None }.to_value();
    let page = Provider::query_at(w, frontier, &q, observer).unwrap();
    page.items.iter().map(|f| (f.get("subject").and_then(Value::as_str).unwrap().to_string(), f.get("predicate").and_then(Value::as_str).unwrap().to_string(), f.get("value").cloned().unwrap())).collect()
}

fn all(w: &World) -> String {
    json::encode(&Value::List(w.events().iter().map(|e| e.to_value()).collect()))
}

#[test]
fn a_concealed_fact_never_leaves_through_a_restricted_observer() {
    let mut w = world();
    let scout = Observer::scoped("person:scout", &[]);
    let ranger = Observer::scoped("person:ranger", &["example:rangers"]);
    let host = Observer::unrestricted("host:test");
    let weather = ("place:forest".to_string(), "example:weather".to_string(), s("rain"));
    let cache = ("place:forest".to_string(), "example:cache_location".to_string(), s("under the oak"));
    let password = ("place:gate".to_string(), "example:password".to_string(), s("sesame"));

    // The fact records keep their visibility: the definition's, or the fact's own.
    assert_eq!(w.state().rec("facts", "fact:cache").unwrap().get("visibility"), Some(&s("example:rangers")));
    assert_eq!(w.state().rec("facts", "fact:password").unwrap().get("visibility"), Some(&s("example:guards")));
    assert_eq!(w.state().rec("facts", "fact:weather").unwrap().get("visibility"), None, "a fact everyone reads says nothing: old state hashes keep");

    // The shared fact query (what a hypothetical model is built from, OR-04) at the current frontier.
    let f1 = w.frontier();
    assert_eq!(facts(&w, Some(&f1), &scout), vec![weather.clone()]);
    assert_eq!(facts(&w, Some(&f1), &ranger), vec![cache.clone(), weather.clone()]);
    assert_eq!(facts(&w, None, &host), vec![cache.clone(), password.clone(), weather.clone()]);

    // One fact by predicate and subject, and one field of a fact record by its id.
    let one = |o: &Observer, q: SharedQuery| Provider::query_at(&w, None, &q.to_value(), o).unwrap().items;
    let cache_q = || SharedQuery::WorldFact { predicate: "example:cache_location".into(), subject: Some("place:forest".into()) };
    assert!(one(&scout, cache_q()).is_empty());
    assert_eq!(one(&ranger, cache_q()), vec![Value::map([("value", s("under the oak"))])]);
    assert!(one(&scout, SharedQuery::WorldFact { predicate: "fact:cache".into(), subject: None }).is_empty());
    assert!(one(&scout, SharedQuery::WorldFact { predicate: "place:forest.example:cache_location".into(), subject: None }).is_empty());
    assert!(one(&scout, SharedQuery::EntityAttr { entity_id: "fact:cache".into(), key: "value".into() }).is_empty());
    assert_eq!(one(&ranger, SharedQuery::EntityAttr { entity_id: "fact:cache".into(), key: "value".into() }), vec![Value::map([("value", s("under the oak"))])]);
    assert_eq!(one(&scout, SharedQuery::EntityAttr { entity_id: "fact:weather".into(), key: "value".into() }), vec![Value::map([("value", s("rain"))])]);

    // The record query.
    let records = |o: &Observer| -> Vec<String> {
        let q = Value::map([("kind", s("records")), ("collection", s("facts"))]);
        w.query(&q, o).unwrap().items.iter().map(|r| r.get("id").and_then(Value::as_str).unwrap().to_string()).collect()
    };
    assert_eq!(records(&scout), ["fact:weather"]);
    assert_eq!(records(&ranger), ["fact:cache", "fact:weather"]);
    assert_eq!(records(&host), ["fact:cache", "fact:password", "fact:weather"]);

    // The journal: what was asserted, and a later change of the value, are events of the fact's policy.
    w.submit_command(&cmd("c:move", "core:update_fact", Value::map([("fact", s("fact:cache")), ("value", s("in the well"))]))).unwrap();
    w.submit_command(&cmd("c:fix", "core:assert_fact", Value::map([("id", s("fact:password2")), ("subject", s("place:gate")), ("predicate", s("example:password")), ("value", s("open")), ("corrects", s("fact:password")), ("visibility", s("example:guards"))]))).unwrap();
    w.step().unwrap();
    for id in ["c:move", "c:fix"] {
        assert_eq!(w.command_status(id).unwrap().status, Status::Completed, "{}", w.command_status(id).unwrap().message);
    }
    let seen = |o: &Observer| -> Vec<nexus::Shared<nexus::Event>> { w.read_events(nexus::journal::WORLD, 0, None, &EventFilter::any(), o, 10_000).unwrap().events };
    let text = |evs: &[nexus::Shared<nexus::Event>]| json::encode(&Value::List(evs.iter().map(|e| e.to_value()).collect()));
    let scout_sees = text(&seen(&scout));
    // (An assertion's event names the fact and not its value; a change of value carries the new value.)
    for hidden in ["fact:cache", "in the well", "fact:password", "fact:password2"] {
        assert!(all(&w).contains(hidden), "the journal holds {hidden}");
        assert!(!scout_sees.contains(hidden), "a restricted observer read {hidden} in the journal");
    }
    assert!(scout_sees.contains("fact:weather"));
    let ranger_sees = text(&seen(&ranger));
    assert!(ranger_sees.contains("fact:cache") && ranger_sees.contains("in the well"));
    assert!(!ranger_sees.contains("fact:password"));

    // A recorded frontier: the state at the first tick, for each observer, with its lineage.
    assert_eq!(facts(&w, Some(&f1), &scout), vec![weather.clone()]);
    assert_eq!(facts(&w, Some(&f1), &ranger), vec![cache.clone(), weather.clone()]);
    assert_eq!(facts(&w, None, &ranger), vec![("place:forest".to_string(), "example:cache_location".to_string(), s("in the well")), weather.clone()]);
    let q = Value::map([("kind", s("records")), ("collection", s("facts"))]);
    let past = w.query_at_frontier(1, &q, &scout).unwrap();
    assert_eq!(past.page.items.len(), 1);
    assert!(past.lineage.iter().all(|l| l.event_type != "fact.asserted" || l.event_id == w.events().iter().find(|e| e.subject_ids == ["fact:weather"]).unwrap().event_id));
}

/// A fact told to someone over a channel reaches that someone's beliefs and nobody else's reading of the journal.
#[test]
fn a_concealed_fact_told_over_a_channel_is_read_by_who_was_told() {
    let mut w = world();
    w.submit_command(&cmd("c:ch", "core:create_channel", Value::map([("id", s("channel:whisper")), ("delay", 1.into())]))).unwrap();
    w.step().unwrap();
    w.submit_command(&cmd("c:tell", "core:transmit_information", Value::map([("channel", s("channel:whisper")), ("sender", s("person:ranger")), ("recipient", s("person:scout")), ("fact", s("fact:cache")), ("confidence", 900.into())]))).unwrap();
    w.advance_to(5, None).unwrap();
    assert_eq!(w.command_status("c:tell").unwrap().status, Status::Completed);
    let bystander = Observer::scoped("person:other", &[]);
    let told = Observer::scoped("person:scout", &[&edict::domain::belief_policy("person:scout")]);
    let seen = |o: &Observer| json::encode(&Value::List(w.read_events(nexus::journal::WORLD, 0, None, &EventFilter::any(), o, 10_000).unwrap().events.iter().map(|e| e.to_value()).collect()));
    assert!(all(&w).contains("information.delivered") && all(&w).contains("under the oak"));
    assert!(!seen(&bystander).contains("under the oak") && !seen(&bystander).contains("fact:cache"));
    assert!(seen(&told).contains("under the oak"));
    // What the scout was told is the scout's belief; the fact itself stays the rangers'.
    let beliefs = Provider::query_at(&w, None, &SharedQuery::Beliefs { holder: "person:scout".into(), subject: None }.to_value(), &told).unwrap().items;
    assert_eq!(beliefs.len(), 1);
    assert_eq!(beliefs[0].get("value"), Some(&s("under the oak")));
    assert!(facts(&w, None, &told).iter().all(|(_, p, _)| p != "example:cache_location"));
}
