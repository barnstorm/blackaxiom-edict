//! Rule expressions read domain records: record references, relationship dimensions, beliefs and bounded
//! collection queries (base spec 11.2, 13.4, 16.1).

use edict::rules::Expr;
use edict::*;
use nexus::{json, Intent, Status, Value};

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
    fn new(rules: &[&str]) -> T {
        let mut c = Content::new();
        for r in rules {
            c.add_rule(&json::parse(r).unwrap()).unwrap();
        }
        T { w: World::create(WorldConfig::new("records", 7), c).unwrap(), n: 0 }
    }

    fn run(&mut self, ty: &str, p: Value) -> Status {
        self.n += 1;
        let id = format!("op{}", self.n);
        let r = self.w.submit_command(&cmd(&id, ty, p)).unwrap();
        if r.status == Status::Rejected {
            return Status::Rejected;
        }
        self.w.step().unwrap();
        self.w.command_status(&id).unwrap().status
    }

    fn emit(&mut self, ty: &str, payload: Value) {
        assert_eq!(self.run("core:emit", Value::map([("event_type", s(ty)), ("payload", payload)])), Status::Completed);
    }

    fn last(&self, ty: &str) -> Value {
        self.w.events().iter().rev().find(|e| e.event_type == ty).unwrap_or_else(|| panic!("no {ty} event")).payload.clone()
    }

    fn individual(&mut self, id: &str) {
        assert_eq!(self.run("core:create_individual", Value::map([("id", s(id)), ("display_name", s(id))])), Status::Completed);
    }
}

#[test]
fn a_rule_adds_to_a_relationship_dimension_instead_of_overwriting_it() {
    // An event grows a grudge by its amount: read the current value, add, write back.
    let mut t = T::new(&[r#"{"id":"example:slight","trigger":"example:slighted",
        "effects":[{"type":"core:set_dimension","args":{"from":{"event_field":"by"},"to":{"event_field":"of"},"dimension":"grudge",
            "value":{"op":"add","args":[{"dimension":{"from":{"event_field":"by"},"to":{"event_field":"of"},"name":"grudge"}},{"event_field":"amount"}]}}}]}"#]);
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:define_dimension", Value::map([("name", s("grudge")), ("min", 0.into()), ("max", 100.into()), ("initial", 5.into())])), Status::Completed);
    let slight = || Value::map([("by", s("person:a")), ("of", s("person:b")), ("amount", 10.into())]);
    t.emit("example:slighted", slight());
    assert_eq!(t.last("relationship.dimension_changed").get("value"), Some(&Value::Int(15)), "an absent edge starts at the initial value");
    t.emit("example:slighted", slight());
    assert_eq!(t.last("relationship.dimension_changed").get("value"), Some(&Value::Int(25)));
    // The reverse direction is untouched (spec 11.1).
    let probe = r#"{"id":"example:probe","trigger":"example:probe","effects":[{"type":"core:emit","args":{"event_type":"example:probed",
        "payload":{"map":{"back":{"dimension":{"from":"person:b","to":"person:a","name":"grudge"}},
                          "undefined":{"dimension":{"from":"person:a","to":"person:b","name":"fear"}}}}}}]}"#;
    let mut t2 = T::new(&[probe]);
    t2.individual("person:a");
    t2.individual("person:b");
    t2.run("core:define_dimension", Value::map([("name", s("grudge")), ("initial", 5.into())]));
    t2.emit("example:probe", Value::map([]));
    let p = t2.last("example:probed");
    assert_eq!(p.get("back"), Some(&Value::Int(5)));
    assert_eq!(p.get("undefined"), Some(&Value::Unknown), "an undefined dimension is unknown, not zero");
}

#[test]
fn beliefs_read_as_confidence_and_a_missing_belief_stays_unknown() {
    let mut t = T::new(&[r#"{"id":"example:probe","trigger":"example:probe","effects":[{"type":"core:emit","args":{"event_type":"example:probed",
        "payload":{"map":{"a":{"belief":{"holder":"person:a","fact":"fact:hideout"}},"b":{"belief":{"holder":"person:b","fact":"fact:hideout"}}}}}}]}"#]);
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:assert_fact", Value::map([("id", s("fact:hideout")), ("subject", s("place:cellar")), ("predicate", s("example:hides")), ("value", true.into())])), Status::Completed);
    assert_eq!(t.run("core:set_belief", Value::map([("holder", s("person:a")), ("fact", s("fact:hideout")), ("confidence", 600.into()), ("source", s("person:c"))])), Status::Completed);
    t.emit("example:probe", Value::map([]));
    let p = t.last("example:probed");
    assert_eq!(p.get("a"), Some(&Value::Int(600)));
    assert_eq!(p.get("b"), Some(&Value::Unknown), "no belief is unknown, never the authoritative value");
}

#[test]
fn record_references_and_bounded_queries_read_offices_and_memberships() {
    let mut t = T::new(&[r#"{"id":"example:probe","trigger":"example:probe","effects":[{"type":"core:emit","args":{"event_type":"example:probed",
        "payload":{"map":{
            "holder":{"record":{"collection":"offices","id":"office:post","field":"holder"}},
            "missing":{"record":{"collection":"offices","id":"office:nowhere","field":"holder"}},
            "members":{"count":{"collection":"memberships","where":{"institution":"institution:guard","active":true},"limit":100}},
            "first_member":{"first":{"collection":"memberships","where":{"institution":"institution:guard"},"limit":100}},
            "nobody":{"first":{"collection":"memberships","where":{"institution":"institution:none"},"limit":100}}}}}}]}"#]);
    t.individual("person:a");
    t.individual("person:b");
    assert_eq!(t.run("core:create_institution", Value::map([("id", s("institution:guard")), ("name", s("Guard"))])), Status::Completed);
    for p in ["person:a", "person:b"] {
        assert_eq!(t.run("core:add_member", Value::map([("institution", s("institution:guard")), ("individual", s(p))])), Status::Completed);
    }
    assert_eq!(t.run("core:create_office", Value::map([("id", s("office:post")), ("institution", s("institution:guard")), ("title", s("Post"))])), Status::Completed);
    assert_eq!(t.run("core:appoint", Value::map([("office", s("office:post")), ("individual", s("person:b"))])), Status::Completed);
    t.emit("example:probe", Value::map([]));
    let p = t.last("example:probed");
    assert_eq!(p.get("holder"), Some(&s("person:b")));
    assert_eq!(p.get("missing"), Some(&Value::Unknown));
    assert_eq!(p.get("members"), Some(&Value::Int(2)));
    assert_eq!(p.get("first_member").and_then(Value::as_str).map(|x| x.starts_with("membership:")), Some(true));
    assert_eq!(p.get("nobody"), Some(&Value::Null));
}

#[test]
fn a_query_past_its_limit_does_not_commit_a_partial_answer() {
    let mut t = T::new(&[r#"{"id":"example:probe","trigger":"example:probe","effects":[{"type":"core:emit","args":{"event_type":"example:probed",
        "payload":{"map":{"n":{"count":{"collection":"individuals","limit":2}}}}}}]}"#]);
    for p in ["person:a", "person:b", "person:c"] {
        t.individual(p);
    }
    t.run("core:emit", Value::map([("event_type", s("example:probe"))]));
    assert!(!t.w.events().iter().any(|e| e.event_type == "example:probed"), "an exhausted query yields no result event");
}

#[test]
fn malformed_record_forms_are_rejected_at_load() {
    for bad in [
        r#"{"record":{"collection":"rule_cooldowns","id":"x","field":"y"}}"#,
        r#"{"record":{"collection":"offices","id":"x","field":""}}"#,
        r#"{"count":{"collection":"individuals","limit":0}}"#,
        r#"{"count":{"collection":"individuals","where":[1],"limit":5}}"#,
        r#"{"dimension":{"from":"a","to":"b"}}"#,
        r#"{"belief":{"holder":"a"}}"#,
    ] {
        assert!(Expr::parse(&json::parse(bad).unwrap()).is_err(), "{bad} should be rejected");
    }
}

#[test]
fn conditionals_extremes_and_identifiers_compose() {
    let mut st = edict::state::State::new("w", 1);
    let e = |j: &str| Expr::parse(&json::parse(j).unwrap()).unwrap().eval(&mut st.clone(), None).unwrap();
    assert_eq!(e(r#"{"op":"if","args":[{"op":"lt","args":[1,2]},"yes","no"]}"#), s("yes"));
    assert_eq!(e(r#"{"op":"max","args":[3,9,4]}"#), Value::Int(9));
    assert_eq!(e(r#"{"op":"min","args":[3,9,4]}"#), Value::Int(3));
    assert_eq!(e(r#"{"op":"concat","args":["fact:active:","quays",":",2]}"#), s("fact:active:quays:2"));
    assert!(Expr::parse(&json::parse(r#"{"op":"if","args":[true,1]}"#).unwrap()).is_err(), "if takes three arguments");
    let _ = &mut st;
}

#[test]
fn lists_maps_and_missing_values_can_be_read() {
    let mut w = World::create(WorldConfig::new("lists", 1), Content::new()).unwrap();
    w.step().unwrap();
    let mut st = w.state().clone();
    let ev = nexus::Event {
        event_id: "e".into(), source: "t".into(), sequence: 1, tick: 1, event_type: "example:x".into(), actor_id: None,
        subject_ids: vec![], cause_event_ids: vec![], correlation_id: None, visibility: "public".into(), schema_version: 1,
        payload: json::parse(r#"{"hanged": ["individual:a", "individual:b"], "hold": {"district:q": 0}, "armed": ["district:q"]}"#).unwrap(),
    };
    let mut e = |j: &str| Expr::parse(&json::parse(j).unwrap()).unwrap().eval(&mut st, Some(&ev)).unwrap();
    assert_eq!(e(r#"{"op": "len", "args": [{"event_field": "hanged"}]}"#), Value::Int(2));
    assert_eq!(e(r#"{"event_field": "hanged.1"}"#), Value::from("individual:b"));
    assert_eq!(e(r#"{"event_field": "hanged.2"}"#), Value::Unknown, "past the end is unknown");
    assert_eq!(e(r#"{"op": "contains", "args": [{"event_field": "armed"}, "district:q"]}"#), Value::Bool(true));
    assert_eq!(e(r#"{"op": "contains", "args": [{"event_field": "hold"}, "district:x"]}"#), Value::Bool(false));
    assert_eq!(e(r#"{"op": "coalesce", "args": [{"event_field": "hold.district:x"}, 3]}"#), Value::Int(3), "a missing key falls back");
    assert_eq!(e(r#"{"op": "coalesce", "args": [{"event_field": "hold.district:q"}, 3]}"#), Value::Int(0), "a present 0 is kept");
    assert_eq!(e(r#"{"op": "mod", "args": [-1, 24]}"#), Value::Int(23), "Euclidean remainder");
}

