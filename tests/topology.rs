use edict::{Content, World, WorldConfig};
use nexus::conformance::{check_topology_contract, check_topology_substitution};
use nexus::provider::{EventPage, ProjectionPage};
use nexus::{
    cap, topology, Cursor, ErrorCode, EventFilter, Frontier, Intent, NexusError, Observer, Provider, Result,
    ServiceDescriptor, TopologyQuery, Value,
};
use std::collections::{BTreeMap, BTreeSet};

fn s(x: &str) -> Value { x.into() }

fn cmd(id: &str, ty: &str, parameters: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters,
    }
}

fn run(w: &mut World, id: &str, ty: &str, parameters: Value) {
    w.submit_command(&cmd(id, ty, parameters)).unwrap();
}

fn world() -> World {
    let mut c = Content::new();
    c.add_resource("example:iron").unwrap();
    let mut w = World::create(WorldConfig::new("topology", 8), c).unwrap();
    run(&mut w, "square", "core:create_place", Value::map([
        ("id", s("place:square")), ("name", s("Square")), ("capacity", 4.into()),
        ("policies", Value::map([("hazards", Value::List(vec![s("crowds")])), ("affordances", Value::List(vec![s("example:trade")]))])),
    ]));
    run(&mut w, "forge", "core:create_place", Value::map([
        ("id", s("place:forge")), ("name", s("Forge")), ("parent", s("place:square")),
        ("place_type", s("workshop")), ("tags", Value::List(vec![s("indoor")])),
        ("policies", Value::map([("access", Value::map([("deny", Value::List(vec![s("person:bob")]))]))])),
    ]));
    run(&mut w, "archive", "core:create_place", Value::map([("id", s("place:archive")), ("name", s("Archive"))]));
    run(&mut w, "secret", "core:create_place", Value::map([("id", s("place:secret")), ("name", s("Secret")), ("visibility", s("policy:secret"))]));
    run(&mut w, "l1", "core:link_places", Value::map([
        ("from", s("place:square")), ("to", s("place:forge")), ("cost", 2.into()),
        ("access", Value::map([("required_capabilities", Value::List(vec![s("travel")]))])),
    ]));
    run(&mut w, "l2", "core:link_places", Value::map([("from", s("place:forge")), ("to", s("place:archive")), ("cost", 3.into())]));
    run(&mut w, "l3", "core:link_places", Value::map([("from", s("place:square")), ("to", s("place:archive")), ("cost", 10.into())]));
    run(&mut w, "l4", "core:link_places", Value::map([
        ("from", s("place:square")), ("to", s("place:secret")), ("cost", 1.into()), ("visibility", s("policy:secret")),
    ]));
    for (id, who, caps) in [("alice", "person:alice", true), ("bob", "person:bob", false)] {
        run(&mut w, id, "core:create_individual", Value::map([
            ("id", s(who)), ("display_name", s(who)), ("place", s("place:forge")),
            ("capabilities", Value::List(if caps { vec![s("travel")] } else { vec![] })),
        ]));
    }
    run(&mut w, "acct", "core:create_account", Value::map([("id", s("acct:alice")), ("owner", s("person:alice"))]));
    run(&mut w, "stock", "core:produce", Value::map([("account", s("acct:alice")), ("resource", s("example:iron")), ("quantity", 6.into())]));
    run(&mut w, "offer", "core:offer_work", Value::map([
        ("id", s("offer:anvil")), ("place", s("place:forge")), ("action", s("example:smith")), ("capacity", 2.into()),
    ]));
    run(&mut w, "secret-offer", "core:offer_work", Value::map([
        ("id", s("offer:secret")), ("place", s("place:secret")), ("action", s("example:secret")), ("visibility", s("policy:secret")),
    ]));
    w.step().unwrap();
    w
}

fn probes() -> Vec<TopologyQuery> {
    vec![
        TopologyQuery::Location { location: Some("place:square".into()), within: None },
        TopologyQuery::Connectivity { from: Some("place:square".into()), to: None, who: Some("person:alice".into()) },
        TopologyQuery::Route { from: "place:square".into(), to: "place:archive".into(), who: Some("person:alice".into()) },
        TopologyQuery::Proximity { origin: "place:square".into(), max_distance: Some(10), limit: Some(5), who: Some("person:alice".into()) },
        TopologyQuery::Conditions { location: "place:forge".into(), activity: Some("example:smith".into()), who: Some("person:alice".into()) },
        TopologyQuery::Opportunities { location: Some("place:forge".into()), action: None, resource: None, who: Some("person:alice".into()) },
    ]
}

fn ask(w: &World, q: &TopologyQuery, observer: &Observer) -> Vec<Value> {
    w.query_at(None, &q.to_value(), observer).unwrap().items
}

#[test]
fn ed_r01_t1_t5_every_topology_capability_is_advertised_served_and_unimplemented_kinds_are_unsupported() {
    let w = world();
    let desc = w.describe();
    for capability in topology::ALL {
        assert!(desc.capabilities.contains(capability), "missing {capability}");
    }
    check_topology_contract(&w, nexus::journal::WORLD, &probes(), &Observer::unrestricted("test")).unwrap();
    let unknown = Value::map([("kind", s("example:not_a_query"))]);
    assert_eq!(w.query(&unknown, &Observer::unrestricted("test")).unwrap_err().code, ErrorCode::Unsupported);

    let mut cfg = WorldConfig::new("minimal", 1);
    cfg.profile = edict::DomainProfile::Minimal;
    let minimal = World::create(cfg, Content::new()).unwrap();
    for capability in topology::ALL {
        assert!(!minimal.describe().capabilities.contains(capability));
    }
    let route = TopologyQuery::Route { from: "a".into(), to: "b".into(), who: None };
    assert_eq!(minimal.query_at(None, &route.to_value(), &Observer::unrestricted("test")).unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn ed_r01_t2_link_place_and_resource_changes_invalidate_routes_access_and_opportunities() {
    let mut w = world();
    let obs = Observer::unrestricted("test");
    let route = probes()[2].clone();
    let first = ask(&w, &route, &obs);
    assert_eq!(first[0].get("cost"), Some(&Value::Int(5)));
    assert_eq!(first[0].get("path"), Some(&Value::List(vec![s("place:square"), s("place:forge"), s("place:archive")])));
    let denied = TopologyQuery::Route { from: "place:square".into(), to: "place:archive".into(), who: Some("person:bob".into()) };
    let bobs = ask(&w, &denied, &obs);
    assert_eq!(bobs[0].get("cost"), Some(&Value::Int(10)), "the forge denies Bob and he lacks the link's capability: only the direct link is open to him");
    assert_eq!(bobs[0].get("path"), Some(&Value::List(vec![s("place:square"), s("place:archive")])));

    w.submit_command(&cmd("close-link", "core:set_place_link", Value::map([
        ("from", s("place:square")), ("to", s("place:forge")), ("available", false.into()),
    ]))).unwrap();
    w.step().unwrap();
    let second = ask(&w, &route, &obs);
    assert_eq!(second[0].get("cost"), Some(&Value::Int(10)), "the unavailable cheap link is no longer used");
    assert_eq!(second[0].get("path"), Some(&Value::List(vec![s("place:square"), s("place:archive")])));

    w.submit_command(&cmd("unlink", "core:unlink_places", Value::map([("from", s("place:square")), ("to", s("place:archive"))]))).unwrap();
    w.step().unwrap();
    assert!(ask(&w, &route, &obs).is_empty(), "both routes are gone");

    w.submit_command(&cmd("restore-link", "core:set_place_link", Value::map([
        ("from", s("place:square")), ("to", s("place:forge")), ("available", true.into()), ("cost", 1.into()),
    ]))).unwrap();
    w.step().unwrap();
    assert_eq!(ask(&w, &route, &obs)[0].get("cost"), Some(&Value::Int(4)));

    w.submit_command(&cmd("forbid-archive", "core:set_place", Value::map([
        ("place", s("place:archive")), ("policies", Value::map([("access", Value::map([("deny", Value::List(vec![s("person:bob")]))]))])),
    ]))).unwrap();
    w.step().unwrap();
    assert!(ask(&w, &denied, &obs).is_empty(), "the destination's policy denies Bob");
    assert_eq!(ask(&w, &route, &obs).len(), 1, "Alice is still routed");

    let opportunities = probes()[5].clone();
    let before = ask(&w, &opportunities, &obs);
    assert!(before.iter().any(|o| o.get("id") == Some(&s("offer:anvil")) && o.get("available") == Some(&Value::Bool(true))));
    w.submit_command(&cmd("close-offer", "core:set_offer", Value::map([("offer", s("offer:anvil")), ("open", false.into())]))).unwrap();
    w.step().unwrap();
    assert!(ask(&w, &opportunities, &obs).iter().all(|o| o.get("id") != Some(&s("offer:anvil")) || o.get("available") == Some(&Value::Bool(false))));
    w.submit_command(&cmd("more-stock", "core:produce", Value::map([("account", s("acct:alice")), ("resource", s("example:iron")), ("quantity", 3.into())]))).unwrap();
    w.step().unwrap();
    assert!(ask(&w, &opportunities, &obs).iter().any(|o| o.get("resource") == Some(&s("example:iron")) && o.get("quantity") == Some(&Value::Int(9))));
}

#[test]
fn ed_r01_t3_observer_scope_never_turns_unknown_into_permission() {
    let w = world();
    let host = Observer::unrestricted("host");
    let alice = Observer::scoped("person:alice", &[]);
    let insider = Observer::scoped("person:insider", &["policy:secret"]);
    for q in probes() {
        assert!(!ask(&w, &q, &host).is_empty(), "host probe {q:?}");
    }
    let secret_place = TopologyQuery::Location { location: Some("place:secret".into()), within: None };
    assert!(ask(&w, &secret_place, &alice).is_empty());
    assert_eq!(ask(&w, &secret_place, &insider).len(), 1);
    let secret_route = TopologyQuery::Route { from: "place:square".into(), to: "place:secret".into(), who: Some("person:alice".into()) };
    assert!(ask(&w, &secret_route, &alice).is_empty(), "a concealed destination is not a permitted route");
    assert_eq!(ask(&w, &secret_route, &insider).len(), 1);
    let missing = TopologyQuery::Route { from: "place:square".into(), to: "place:missing".into(), who: Some("person:alice".into()) };
    assert!(ask(&w, &missing, &alice).is_empty(), "unknown is not a permitted route");

    for collection in ["places", "place_links", "offers", "offer_slots"] {
        let q = Value::map([("kind", s("records")), ("collection", s(collection))]);
        let visible = w.query(&q, &alice).unwrap().items;
        assert!(visible.iter().all(|r| r.get("visibility") != Some(&s("policy:secret"))), "{collection} leaked through records");
    }
    let resources = Value::map([("kind", s("local_resources")), ("place", s("place:forge"))]);
    let bob = Observer::scoped("person:bob", &[]);
    let bystander = w.query(&resources, &bob).unwrap().items;
    assert!(bystander[0].get("totals").and_then(Value::as_map).map_or(false, |m| m.is_empty()), "another individual's balance at the place is not Bob's to read");
    let own = w.query(&resources, &alice).unwrap().items;
    assert_eq!(own[0].get("totals").and_then(|t| t.get("example:iron")), Some(&Value::Int(6)), "the owner reads its own balance");
    let secret = Value::map([("kind", s("local_resources")), ("place", s("place:secret"))]);
    assert!(w.query(&secret, &alice).unwrap().items.is_empty(), "a concealed place is unknown");
    assert_eq!(w.query(&secret, &insider).unwrap().items.len(), 1);
    let conditions = probes()[4].clone();
    assert_eq!(ask(&w, &conditions, &alice)[0].get("permitted"), Some(&Value::Bool(true)));
    let no_actor = TopologyQuery::Conditions { location: "place:forge".into(), activity: Some("example:smith".into()), who: None };
    assert_eq!(ask(&w, &no_actor, &alice)[0].get("permitted"), None, "unknown access stays unknown");
}

struct IndependentWorld {
    desc: ServiceDescriptor,
    frontier: Frontier,
    answers: BTreeMap<String, Vec<Value>>,
}

impl IndependentWorld {
    fn from_expected(w: &World) -> Self {
        let mut desc = ServiceDescriptor::new("host:graph", "host_graph", "1");
        desc.capabilities = BTreeSet::from([
            cap::STATE_QUERY.into(),
            cap::HISTORY_READ.into(),
            topology::LOCATIONS.into(),
            topology::CONNECTIVITY.into(),
            topology::ROUTE.into(),
            topology::PROXIMITY.into(),
            topology::CONDITIONS.into(),
            topology::OPPORTUNITIES.into(),
        ]);
        let observer = Observer::unrestricted("test");
        let answers = probes().into_iter().map(|q| {
            let items = w.query_at(None, &q.to_value(), &observer).unwrap().items;
            (q.kind().to_string(), items)
        }).collect();
        Self { desc, frontier: w.frontier(), answers }
    }
}

impl Provider for IndependentWorld {
    fn describe(&self) -> ServiceDescriptor { self.desc.clone() }
    fn get_frontier(&self, _scope: &str) -> Result<Frontier> { Ok(self.frontier.clone()) }
    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, _observer: &Observer) -> Result<ProjectionPage> {
        if frontier.is_some_and(|f| *f != self.frontier) {
            return Err(NexusError::new(ErrorCode::StaleCursor, "stale frontier"));
        }
        if let Some(q) = TopologyQuery::try_from_value(query)? {
            return Ok(ProjectionPage { frontier: self.frontier.clone(), items: self.answers.get(q.kind()).cloned().unwrap_or_default() });
        }
        Err(NexusError::new(ErrorCode::Unsupported, "unknown query"))
    }
    fn read_events(&self, _scope: &str, after: Cursor, _through: Option<Cursor>, _filter: &EventFilter, _observer: &Observer, _limit: usize) -> Result<EventPage> {
        Ok(EventPage { events: vec![], next_cursor: after, frontier: self.frontier.clone() })
    }
}

#[test]
fn ed_r01_t4_a_non_reference_provider_substitutes_through_the_shared_contract() {
    let w = world();
    let replacement = IndependentWorld::from_expected(&w);
    check_topology_substitution(&w, &replacement, nexus::journal::WORLD, &probes(), &Observer::unrestricted("test")).unwrap();
}
