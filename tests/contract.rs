//! EDICT speaking the NEXUS Phase 2 contract: SharedQuery, Advance, Checkpoint, family scopes, and Composition.

use edict::ext::DomainProfile;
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
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: params,
    }
}

/// A world advertises the belief and goal families only where its profile runs their commands (NEXUS 7): an agency
/// that sees them asks the world to record what its actors believe and pursue, so a world that would refuse must
/// not declare them.
#[test]
fn a_world_declares_the_belief_and_goal_families_only_where_their_commands_run() {
    let mut cfg = WorldConfig::new("minimal", 1);
    cfg.profile = DomainProfile::Minimal;
    let minimal = World::create(cfg, Content::new()).unwrap();
    let scopes = Provider::describe(&minimal).authority_scopes;
    assert!(!scopes.iter().any(|s| s == nexus::ownership::family::BELIEFS || s == nexus::ownership::family::GOALS), "the minimal profile refuses the society commands, so it declares neither: {scopes:?}");
    assert!(scopes.iter().any(|s| s == nexus::ownership::family::FACTS), "the facts are still the world's");
    let full = World::create(WorldConfig::new("full", 1), Content::new()).unwrap();
    let scopes = Provider::describe(&full).authority_scopes;
    assert!(scopes.iter().any(|s| s == nexus::ownership::family::BELIEFS) && scopes.iter().any(|s| s == nexus::ownership::family::GOALS), "the full profile declares both: {scopes:?}");
}

#[test]
fn edict_answers_shared_queries_declares_family_scopes_and_runs_in_composition() {
    let mut w = World::create(WorldConfig::new("w1", 7), Content::default()).unwrap();
    let desc = w.describe();
    assert!(desc.authority_scopes.contains(&family::ENTITIES.to_string()));
    assert!(desc.authority_scopes.contains(&family::FACTS.to_string()));
    assert!(desc.authority_scopes.contains(&family::BELIEFS.to_string()), "the world owns persistent beliefs in the integrated profile (NEXUS 7) and says so through the contract");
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

    // What a holder believes, as the world keeps it (an agency's projection reads this beside `belief.updated`):
    // the holder's own observer reads it, another holder's does not, an unrestricted one does.
    w.submit_command(&cmd("c8b", "core:set_belief", Value::map([("holder", "ind:alice".into()), ("proposition", Value::map([("subject", "shelf:1".into()), ("predicate", "stock".into()), ("value", "low".into())])), ("confidence", 700.into())]))).unwrap();
    Advance::advance_to(&mut w, 2, 100).unwrap();
    let beliefs = |obs: &Observer| w.query_at(None, &SharedQuery::Beliefs { holder: "ind:alice".into(), subject: None }.to_value(), obs).unwrap().items;
    let own = beliefs(&Observer::scoped("ind:alice", &["belief:ind:alice"]));
    assert_eq!(own.len(), 2, "the fact belief and the proposition belief");
    let stock = own.iter().find(|b| b.get("predicate").and_then(Value::as_str) == Some("stock")).expect("the proposition belief");
    assert_eq!(stock.get("holder").and_then(Value::as_str), Some("ind:alice"));
    assert_eq!(stock.get("subject").and_then(Value::as_str), Some("shelf:1"));
    assert_eq!(stock.get("value").and_then(Value::as_str), Some("low"));
    assert_eq!(stock.get("confidence").and_then(Value::as_int), Some(700));
    assert!(beliefs(&Observer::scoped("ind:bob", &["belief:ind:bob"])).is_empty(), "another holder's observer reads nothing");
    assert_eq!(beliefs(&Observer::unrestricted("t")).len(), 2);
    let one = w.query_at(None, &SharedQuery::Beliefs { holder: "ind:alice".into(), subject: Some("shelf:1".into()) }.to_value(), &obs).unwrap();
    assert_eq!(one.items.len(), 1, "filtered by subject");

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

/// An advance the budget stops short answers, through the contract, the frontier it reached, before the target:
/// what `AdvanceResult::complete == false` says natively. A world asked again with budget enough reaches the target.
#[test]
fn an_advance_the_budget_stops_short_answers_the_frontier_it_reached() {
    for sparse in [false, true] {
        let mut cfg = WorldConfig::new("short", 1);
        cfg.sparse_advancement = sparse;
        let mut w = World::create(cfg, Content::new()).unwrap();
        let native = w.clone().advance_to(10, Some(3)).unwrap();
        assert_eq!((native.tick, native.complete), (3, false));
        let f = Advance::advance_to(&mut w, 10, 3).unwrap();
        assert_eq!(f.tick, 3, "sparse {sparse}");
        assert_eq!(f, w.frontier());
        assert!(f.tick < 10);
        let f = Advance::advance_to(&mut w, 10, 100).unwrap();
        assert_eq!(f.tick, 10);
    }
}
