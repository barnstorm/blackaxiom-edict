use edict::{scenario, World, WorldConfig};
use nexus::Value;

fn reports(w: &World) -> Vec<(i64, String)> {
    w.events().iter().filter(|e| e.event_type == "example:delivery_report").map(|e| (e.tick, e.payload.get("carrier").and_then(Value::as_str).unwrap().to_string())).collect()
}

fn settlement3_food(w: &World) -> i64 {
    [3usize, 6, 9, 12].iter().map(|n| w.state().accounts[&scenario::account(*n)].balance(scenario::FOOD)).sum()
}

#[test]
fn deliveries_follow_supply_cost_and_capacity() {
    let mut w = scenario::create(1).unwrap();
    w.advance_to(30, None).unwrap();
    let r = reports(&w);
    assert!(!r.is_empty(), "the starving settlement must receive deliveries");
    // the cheaper, slower supplier (person:2) is chosen first
    let first = w.events().iter().find(|e| e.event_type == "commitment.proposed").unwrap();
    assert_eq!(first.subject_ids[1], "person:2");
    assert!(settlement3_food(&w) > 0);
    assert_eq!(w.events().iter().filter(|e| e.event_type == "module.effect_failed").count(), 0);
    // currency moved from recipient to supplier
    assert!(w.state().accounts[&scenario::account(2)].balance(scenario::CURRENCY) > 0);
}

#[test]
fn unavailable_carrier_is_replaced_by_policy_and_later_decisions_use_the_result() {
    let mut w = scenario::create(1).unwrap();
    w.advance_to(4, None).unwrap();
    scenario::make_carrier_unavailable(&mut w, 4).unwrap();
    w.advance_to(30, None).unwrap();
    let carriers: Vec<String> = reports(&w).into_iter().filter(|(t, _)| *t > 5).map(|(_, c)| c).collect();
    assert!(!carriers.is_empty());
    assert!(carriers.iter().all(|c| c != "person:4"), "{carriers:?}");

    // with both carriers out, deliveries wait: no new reports appear
    let mut w2 = scenario::create(1).unwrap();
    scenario::make_carrier_unavailable(&mut w2, 4).unwrap();
    scenario::make_carrier_unavailable(&mut w2, 6).unwrap();
    w2.advance_to(30, None).unwrap();
    assert!(reports(&w2).is_empty());
}

#[test]
fn scenario_is_deterministic_and_resumes_from_checkpoint() {
    let mut a = scenario::create(7).unwrap();
    a.advance_to(30, None).unwrap();
    let mut b = scenario::create(7).unwrap();
    b.advance_to(12, None).unwrap();
    let cp = b.export_checkpoint();
    let mut c = World::restore(WorldConfig::new("exchange_network", 7), scenario::content(), &cp).unwrap();
    c.attach_modules(scenario::modules()).unwrap();
    c.advance_to(30, None).unwrap();
    assert_eq!(a.state_hash(), c.state_hash());
    assert_eq!(a.journal_hash(), c.journal_hash());
}
