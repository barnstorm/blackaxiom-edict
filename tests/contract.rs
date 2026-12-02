//! EDICT speaking the NEXUS Phase 2 contract: SharedQuery, Advance, Checkpoint, family scopes, and Composition.

use edict::{Content, World, WorldConfig};
use nexus::ownership::family;
use nexus::{Advance, Checkpoint, Composition, Intent, Observer, Provider, SharedQuery, Slots, Value};

fn cmd(id: &str, ty: &str, params: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: params,
    }
}

#[test]
fn edict_answers_shared_queries_declares_family_scopes_and_runs_in_composition() {
    let mut w = World::create(WorldConfig::new("w1", 7), Content::default()).unwrap();
    let desc = w.describe();
    assert!(desc.authority_scopes.contains(&family::ENTITIES.to_string()));
    assert!(desc.authority_scopes.contains(&family::FACTS.to_string()));
    assert!(desc.authority_scopes.iter().all(|s| !s.starts_with("edict:")), "scopes must be shared family names");

    w.submit_command(&cmd("c1", "core:create_individual", Value::map([("id", "ind:alice".into()), ("display_name", "Alice".into())]))).unwrap();
    w.submit_command(&cmd("c2", "core:create_individual", Value::map([("id", "ind:bob".into()), ("display_name", "Bob".into())]))).unwrap();
    w.submit_command(&cmd("c3", "core:set_attr", Value::map([("entity", "ind:alice".into()), ("key", "role".into()), ("value", "clerk".into())]))).unwrap();
    w.submit_command(&cmd("c4", "core:define_dimension", Value::map([("name", "trust".into()), ("min", 0.into()), ("max", 10.into()), ("initial", 2.into())]))).unwrap();
    w.submit_command(&cmd("c5", "core:set_dimension", Value::map([("from", "ind:alice".into()), ("to", "ind:bob".into()), ("dimension", "trust".into()), ("value", 8.into())]))).unwrap();
    w.submit_command(&cmd("c6", "core:define_fact", Value::map([("predicate", "open".into()), ("kind", "current".into())]))).unwrap();
    w.submit_command(&cmd("c7", "core:assert_fact", Value::map([("id", "fact:open".into()), ("subject", "market:1".into()), ("predicate", "open".into()), ("value", true.into())]))).unwrap();
    w.submit_command(&cmd("c8", "core:set_belief", Value::map([("holder", "ind:alice".into()), ("fact", "fact:open".into()), ("confidence", 1000.into())]))).unwrap();

    // Advance via nexus::Advance
    let f = Advance::advance_to(&mut w, 1, 100).unwrap();
    assert_eq!(f.tick, 1);

    let obs = Observer::unrestricted("test");
    let ents = w.query_at(None, &SharedQuery::EntitiesOfType { entity_type: "individual".into() }.to_value(), &obs).unwrap();
    assert_eq!(ents.items.len(), 2);

    let avail = w.query_at(None, &SharedQuery::EntityAvailable { entity_id: "ind:alice".into() }.to_value(), &obs).unwrap();
    assert_eq!(avail.items[0].get("available").and_then(Value::as_bool), Some(true));

    let attr = w.query_at(None, &SharedQuery::EntityAttr { entity_id: "ind:alice".into(), key: "role".into() }.to_value(), &obs).unwrap();
    assert_eq!(attr.items[0].get("value").and_then(Value::as_str), Some("clerk"));

    let rel = w.query_at(None, &SharedQuery::Relationship { from: "ind:alice".into(), to: "ind:bob".into(), dimension: "trust".into() }.to_value(), &obs).unwrap();
    assert_eq!(rel.items[0].get("value").and_then(Value::as_int), Some(8));

    let knows = w.query_at(None, &SharedQuery::ObserverKnows { observer_id: "ind:alice".into(), predicate: "fact:open".into() }.to_value(), &obs).unwrap();
    assert_eq!(knows.items[0].get("knows").and_then(Value::as_bool), Some(true));

    let wf = w.query_at(None, &SharedQuery::WorldFact { predicate: "open".into(), subject: Some("market:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(wf.items[0].get("value").and_then(Value::as_bool), Some(true));

    let facts = w.query_at(None, &SharedQuery::Facts { subject: Some("market:1".into()), predicate: Some("open".into()) }.to_value(), &obs).unwrap();
    assert_eq!(facts.items.len(), 1);

    // Checkpoint trait round-trip
    let h1 = Checkpoint::state_hash(&w);
    let cp = Checkpoint::export_checkpoint(&w).unwrap();
    Advance::advance_to(&mut w, 3, 100).unwrap();
    Checkpoint::restore_checkpoint(&mut w, &cp).unwrap();
    assert_eq!(Checkpoint::state_hash(&w), h1);

    // Runs inside nexus::Composition with no link crate
    let slots = Slots { clock: "host:clock".into(), world: Some(w.describe().instance_id), ..Slots::default() };
    let mut comp = Composition::new("sess:edict", &slots, &[&w]).unwrap();
    let rep = comp.step_tick(&mut w, None, None, &obs, 2, 100).unwrap();
    assert_eq!(rep.tick, 2);
}
