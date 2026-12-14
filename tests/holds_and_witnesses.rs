//! Entity holds (OMEN 11.2: the provider's own reservation of a world entity) and witnessed events (visibility
//! from presence at a place).

use edict::*;
use nexus::{json, ErrorCode, Intent, Observer, Status, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

/// Submits one command, steps a tick, and returns its receipt.
fn run(w: &mut World, id: &str, ty: &str, p: Value) -> nexus::Receipt {
    let r = w.submit_command(&cmd(id, ty, p)).unwrap();
    assert_eq!(r.status, Status::Queued, "{ty}: {}", r.message);
    w.step().unwrap();
    w.command_status(id).unwrap()
}

fn world() -> World {
    let mut c = Content::new();
    c.add_action(&json::parse(r#"{"id":"example:strike","command":"core:emit"}"#).unwrap()).unwrap();
    c.witnessed_events.insert("individual.deactivated".into());
    let mut w = World::create(WorldConfig::new("holds", 3), c).unwrap();
    let person = |id: &str, place: Option<&str>| {
        let mut p = vec![("id", s(id)), ("display_name", s(id))];
        if let Some(pl) = place {
            p.push(("place", s(pl)));
        }
        ("core:create_individual", Value::map(p))
    };
    let setup = vec![
        ("core:create_place", Value::map([("id", s("place:square")), ("name", s("Square"))])),
        ("core:create_place", Value::map([("id", s("place:cellar")), ("name", s("Cellar"))])),
        person("person:a", Some("place:square")),
        person("person:b", Some("place:square")),
        person("person:c", Some("place:cellar")),
        person("person:d", None),
    ];
    for (i, (ty, p)) in setup.into_iter().enumerate() {
        let r = run(&mut w, &format!("setup:{i}"), ty, p);
        assert_eq!(r.status, Status::Completed, "{ty}: {}", r.message);
    }
    w
}

#[test]
fn a_hold_refuses_the_named_operations_until_released_or_lapsed() {
    let mut w = world();
    let hold = |id: &str, entity: &str, until: Option<i64>| {
        let mut p = vec![
            ("id", s(id)),
            ("entity", s(entity)),
            ("holder", s("narrative:story")),
            ("refuses", Value::List(vec![s("core:deactivate_individual"), s("example:strike")])),
            ("reason", s("needed for the trial")),
        ];
        if let Some(u) = until {
            p.push(("until", u.into()));
        }
        Value::map(p)
    };
    assert_eq!(run(&mut w, "h1", "core:place_hold", hold("hold:a", "person:a", None)).status, Status::Completed);
    assert!(w.events().iter().any(|e| e.event_type == "hold.placed" && e.payload.get("entity") == Some(&s("person:a"))));

    // The command is refused, and says who holds the entity and why.
    let r = run(&mut w, "kill:1", "core:deactivate_individual", Value::map([("individual", s("person:a"))]));
    assert_eq!((r.status, r.code), (Status::Failed, Some(ErrorCode::PreconditionFailed)));
    assert!(r.message.contains("person:a is held by narrative:story (needed for the trial)"), "{}", r.message);
    assert!(r.message.contains("core:deactivate_individual is refused"), "{}", r.message);
    // A command that reaches the refused one indirectly is refused too, and nothing changes.
    let r = run(&mut w, "kill:2", "core:archive_individual", Value::map([("individual", s("person:a")), ("deactivate", true.into())]));
    assert_eq!(r.status, Status::Failed, "{}", r.message);
    assert_eq!(w.state().rec("individuals", "person:a").unwrap().get("status"), Some(&s("active")));
    // A content action named by the hold is refused for the held target, and allowed for anyone else.
    let r = run(&mut w, "strike:a", "example:strike", Value::map([("target", s("person:a"))]));
    assert_eq!(r.status, Status::Failed);
    assert!(r.message.contains("example:strike is refused"), "{}", r.message);
    assert_eq!(run(&mut w, "strike:b", "example:strike", Value::map([("target", s("person:b"))])).status, Status::Completed);
    // What the hold does not name still works: the held individual keeps acting and moving.
    assert_eq!(run(&mut w, "move:a", "core:relocate_individual", Value::map([("individual", s("person:a")), ("place", s("place:cellar")), ("force", true.into())])).status, Status::Completed);

    // Only the holder releases it.
    let r = run(&mut w, "rel:x", "core:release_hold", Value::map([("hold", s("hold:a")), ("holder", s("someone:else"))]));
    assert_eq!((r.status, r.code), (Status::Failed, Some(ErrorCode::NotAuthorised)));
    assert_eq!(run(&mut w, "rel:1", "core:release_hold", Value::map([("hold", s("hold:a")), ("holder", s("narrative:story"))])).status, Status::Completed);
    assert_eq!(run(&mut w, "rel:2", "core:release_hold", Value::map([("hold", s("hold:a")), ("holder", s("narrative:story"))])).status, Status::Failed);
    assert_eq!(run(&mut w, "kill:3", "core:deactivate_individual", Value::map([("individual", s("person:a"))])).status, Status::Completed);

    // A hold with an end lapses by itself.
    let until = w.tick() + 3;
    assert_eq!(run(&mut w, "h2", "core:place_hold", hold("hold:b", "person:b", Some(until))).status, Status::Completed);
    assert_eq!(run(&mut w, "kill:4", "core:deactivate_individual", Value::map([("individual", s("person:b"))])).status, Status::Failed);
    while w.tick() < until {
        w.step().unwrap();
    }
    assert_eq!(run(&mut w, "kill:5", "core:deactivate_individual", Value::map([("individual", s("person:b"))])).status, Status::Completed);

    // Bad holds are rejected.
    let r = run(&mut w, "h3", "core:place_hold", Value::map([("entity", s("person:zz")), ("holder", s("x:y")), ("refuses", Value::List(vec![s("*")]))]));
    assert_eq!(r.status, Status::Failed);
    let r = run(&mut w, "h4", "core:place_hold", Value::map([("entity", s("person:c")), ("holder", s("x:y"))]));
    assert_eq!(r.status, Status::Failed, "a hold must refuse something");
    w.check_invariants().unwrap();

    // Holds are state: a restored world still refuses.
    let mut w2 = world();
    run(&mut w2, "h1", "core:place_hold", hold("hold:a", "person:a", None));
    let restored = World::restore(WorldConfig::new("holds", 3), w2.content().clone(), &w2.export_checkpoint()).unwrap();
    assert_eq!(restored.state_hash(), w2.state_hash());
}

#[test]
fn an_event_is_seen_by_those_present_and_by_those_it_happened_to() {
    let mut w = world();
    let witnesses = |e: &nexus::Event| -> Vec<String> {
        e.payload.get("witnesses").and_then(Value::as_list).unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
    };

    // A content-declared witnessed type: person:b is deactivated in the square, where person:a stands.
    assert_eq!(run(&mut w, "kill:b", "core:deactivate_individual", Value::map([("individual", s("person:b"))])).status, Status::Completed);
    let ev = w.events().iter().find(|e| e.event_type == "individual.deactivated").unwrap().clone();
    assert_eq!(ev.visibility, WITNESSED);
    assert_eq!(ev.payload.get("witnessed_at"), Some(&s("place:square")), "where it left from, though it is nowhere now");
    assert_eq!(witnesses(&ev), vec!["person:a", "person:b"]);
    // The departure beside it stays public: only the declared type is witnessed.
    assert!(w.events().iter().any(|e| e.event_type == "individual.departed" && e.visibility == "public"));

    // Reading: a witness may, someone elsewhere may not, the host may.
    let seen = |w: &World, o: &Observer| w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), o, 1000).unwrap().events.iter().any(|e| e.event_id == ev.event_id);
    assert!(seen(&w, &Observer::scoped("person:a", &[])));
    assert!(!seen(&w, &Observer::scoped("person:c", &[])));
    assert!(seen(&w, &Observer::unrestricted("host")));
    let filter = EventFilter { event_type: Some("individual.deactivated".into()), ..EventFilter::default() };
    assert_eq!(w.read_events(nexus::journal::WORLD, 0, None, &filter, &Observer::scoped("person:c", &[]), 1000).unwrap().events.len(), 0);
    assert_eq!(w.read_events(nexus::journal::WORLD, 0, None, &filter, &Observer::scoped("person:a", &[]), 1000).unwrap().events.len(), 1);

    // Any event may be emitted as witnessed, at a named place.
    let p = Value::map([
        ("event_type", s("example:whisper")),
        ("payload", Value::map([("place", s("place:cellar")), ("about", s("person:a"))])),
        ("visibility", s(WITNESSED)),
    ]);
    assert_eq!(run(&mut w, "emit:1", "core:emit", p).status, Status::Completed);
    let whisper = w.events().iter().find(|e| e.event_type == "example:whisper").unwrap();
    assert_eq!(witnesses(whisper), vec!["person:c"]);

    // With no place to be found, only those it happened to see it.
    let p = Value::map([("event_type", s("example:dream")), ("subjects", Value::List(vec![s("person:d")])), ("visibility", s(WITNESSED))]);
    assert_eq!(run(&mut w, "emit:2", "core:emit", p).status, Status::Completed);
    let dream = w.events().iter().find(|e| e.event_type == "example:dream").unwrap();
    assert_eq!(witnesses(dream), vec!["person:d"]);
    assert_eq!(dream.payload.get("witnessed_at"), Some(&Value::Null));

    // The witnessed types are content: they round-trip through the manifest.
    let again = Content::from_manifest(&w.content().manifest()).unwrap();
    assert!(again.witnessed_events.contains("individual.deactivated"));
    assert_eq!(again.manifest_hash(), w.content().manifest_hash());
}

/// Report templates are content: the same call words the news for the host and says what a given person knows of.
#[test]
fn committed_events_read_as_news_through_content_templates() {
    let mut w = {
        let mut c = Content::new();
        c.witnessed_events.insert("example:raid".into());
        c.add_report(&json::parse(r#"{"id":"report:raid","event_type":"example:raid","severity":"warning","where":{"loud":true},
                                     "title":"Raid at {place}","body":"{leader} led a raid at {place} on tick {tick}."}"#).unwrap()).unwrap();
        assert!(c.add_report(&json::parse(r#"{"id":"report:x","event_type":"e","severity":"shouting","title":"t"}"#).unwrap()).is_err());
        assert!(c.add_report(&json::parse(r#"{"id":"report:y","event_type":"e"}"#).unwrap()).is_err(), "a report needs a title");
        let again = Content::from_manifest(&c.manifest()).unwrap();
        assert_eq!(again.reports.len(), 1);
        let mut w = World::create(WorldConfig::new("news", 3), c).unwrap();
        for (i, (ty, p)) in [
            ("core:create_place", Value::map([("id", s("place:square")), ("name", s("Square"))])),
            ("core:create_individual", Value::map([("id", s("person:a")), ("display_name", s("A")), ("place", s("place:square"))])),
            ("core:create_individual", Value::map([("id", s("person:b")), ("display_name", s("B"))])),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(run(&mut w, &format!("setup:{i}"), ty, p).status, Status::Completed);
        }
        w
    };
    let raid = |loud: bool| Value::map([("event_type", s("example:raid")), ("payload", Value::map([("place", s("place:square")), ("leader", s("Captain Voss")), ("loud", loud.into())]))]);
    let before = w.events().len() as u64;
    assert_eq!(run(&mut w, "raid:quiet", "core:emit", raid(false)).status, Status::Completed);
    assert_eq!(run(&mut w, "raid:loud", "core:emit", raid(true)).status, Status::Completed);

    let news = diagnostics::content_reports(&w, before, &Observer::unrestricted("host"));
    assert_eq!(news.len(), 1, "only the loud raid matches the template's condition");
    assert_eq!(news[0].title, "Raid at place:square");
    assert_eq!(news[0].body, format!("Captain Voss led a raid at place:square on tick {}.", news[0].tick));
    assert_eq!((news[0].severity.as_str(), news[0].sources.clone()), ("warning", vec!["person:a".to_string()]), "who could tell of it");
    // The person who was there knows of it; the one who was not has nothing to report.
    assert_eq!(diagnostics::content_reports(&w, before, &Observer::scoped("person:a", &[])).len(), 1);
    assert_eq!(diagnostics::content_reports(&w, before, &Observer::scoped("person:b", &[])).len(), 0);
}
