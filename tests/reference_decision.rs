//! EDICT's reference decision procedure (spec 14.3) submits the action it chose, so the resolver checks the action
//! again and commits the action's own effects (BA-CAR-001 SC-01.T2, EDICT's part). The world action is authored as
//! a world package and loaded from its JSON text alone, as a SCRIBE export is: no host intent names it.

use edict::{DomainProfile, WorldPackage};
use nexus::{json, ErrorCode, Intent, Status, Value};

fn intent(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn s(x: &str) -> Value {
    x.into()
}

/// One pantry holding `stock` food, two foragers with a goal, and the world action `example:forage`: a `core:emit`
/// with no `event_type` (so its event is named after the action), a precondition that the pantry holds food, and
/// its own effects, which take one unit and mark the forager.
fn package(stock: i64) -> WorldPackage {
    let mut p = WorldPackage::new("example:pantry", "0.1.0", "pantry", 3, DomainProfile::PersistentSociety).unwrap();
    p.content.add_resource("example:food").unwrap();
    p.content
        .add_action(
            &json::parse(
                r#"{"id": "example:forage", "command": "core:emit",
                    "precondition": {"op": "ge", "args": [{"balance": {"account": "account:pantry", "resource": "example:food"}}, 1]},
                    "goal_contribution": 10,
                    "effects": [
                      {"type": "core:consume", "args": {"account": "account:pantry", "resource": "example:food", "quantity": 1}},
                      {"type": "core:set_attr", "args": {"entity": "store:pantry", "key": "last_forager", "value": {"event_field": "actor_id"}}}
                    ]}"#,
            )
            .unwrap(),
        )
        .unwrap();
    let mut n = 0;
    let mut push = |ty: &str, v: Value| {
        n += 1;
        p.setup.push(intent(&format!("setup:{n:03}"), ty, v));
    };
    push("core:create_entity", Value::map([("id", s("store:pantry")), ("type", s("example:store"))]));
    push("core:create_account", Value::map([("id", s("account:pantry")), ("owner", s("store:pantry"))]));
    if stock > 0 {
        push("core:produce", Value::map([("account", s("account:pantry")), ("resource", s("example:food")), ("quantity", stock.into())]));
    }
    for who in ["person:a", "person:b"] {
        push("core:create_individual", Value::map([("id", s(who)), ("display_name", s(who))]));
        push("core:set_goal", Value::map([("individual", s(who)), ("name", s("example:eat"))]));
    }
    p
}

/// Loads the package from its JSON text, as an engine loads an export without SCRIBE.
fn load(stock: i64) -> edict::World {
    let text = json::encode(&package(stock).to_value());
    WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap().instantiate(false).unwrap()
}

/// Spec 14.3 step 8 and 15.2 steps 5-8: the chosen action's effects and its default event type are committed with
/// it, by EDICT's own decision procedure, with no host intent.
#[test]
fn a_world_action_chosen_by_the_reference_procedure_applies_its_authored_effects_and_event_type() {
    // The setup commands run in phase 2 of tick 1, so the foragers have their goals when phase 6 of tick 1 decides.
    let w = load(5);
    assert_eq!(w.tick(), 1);
    let new: Vec<&nexus::Event> = w.events().iter().map(|e| &**e).collect();
    let foraged: Vec<&&nexus::Event> = new.iter().filter(|e| e.event_type == "example:forage").collect();
    assert_eq!(foraged.len(), 2, "each forager's action committed its default event type: {:?}", new.iter().map(|e| &e.event_type).collect::<Vec<_>>());
    assert_eq!(w.state().accounts["account:pantry"].balance("example:food"), 3, "each action's own effect took one unit");
    assert_eq!(w.state().entities["store:pantry"].attrs.get("last_forager"), Some(&s("person:b")), "the effects read the actor (stable order: a, then b)");
    let receipt = w.command_status(&format!("auto:{}:person:a:example:forage", w.tick())).unwrap();
    assert_eq!(receipt.status, Status::Completed);
    assert!(receipt.event_refs.len() >= 3, "the command and both effects are the intent's: {:?}", receipt.event_refs);
}

/// Spec 15.3: "Recheck preconditions against the latest committed state before each resolution." Both foragers
/// choose the action from the same phase-6 state, with one unit in the pantry; the first takes it, and the second
/// is refused at resolution because the precondition no longer holds.
#[test]
fn a_world_action_whose_precondition_no_longer_holds_at_resolution_is_refused() {
    let mut w = load(1);
    let t = w.tick();
    let a = w.command_status(&format!("auto:{t}:person:a:example:forage")).unwrap();
    let b = w.command_status(&format!("auto:{t}:person:b:example:forage")).unwrap();
    assert_eq!(a.status, Status::Completed);
    assert_eq!((b.status, b.code), (Status::Failed, Some(ErrorCode::PreconditionFailed)), "{}", b.message);
    assert_eq!(w.events().iter().filter(|e| e.event_type == "example:forage").count(), 1, "no event for the refused action");
    assert_eq!(w.state().accounts["account:pantry"].balance("example:food"), 0, "no negative balance and no second take");
    assert_eq!(w.state().entities["store:pantry"].attrs.get("last_forager"), Some(&s("person:a")));
    // With the pantry empty, nobody chooses it again.
    let journal = w.events().len();
    w.step().unwrap();
    assert!(w.events()[journal..].iter().all(|e| e.event_type != "example:forage"));
}
