//! Resource expiry (EDICT 12.1: "Each resource type shall define unit, precision, storage constraints, transfer
//! rules, production rules, consumption rules, and optional expiry rules."). A resource type with `expiry_ticks`
//! expires each quantity credited to an account that many ticks after the tick of its credit: in phase 3 of that
//! tick ("Resolve due scheduled actions and expirations", spec 17) the world removes it from the balance and
//! commits `resource.expired`. A debit takes the quantity credited first. A reserved quantity does not expire
//! while it is reserved. Everything here goes through the world's command and tick path.

use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};
use edict::{Content, ResourceDef, World, WorldConfig};
use nexus::{json, Intent, Observer, Status, Value};
use std::{cell::Cell, rc::Rc};

const FOOD: &str = "example:food";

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

fn at(mut i: Intent, tick: i64) -> Intent {
    i.effective_tick = Some(tick);
    i
}

/// A ledger command on `account` for `quantity` of food at `tick`.
fn ledger(id: &str, ty: &str, account: &str, quantity: i64, tick: i64) -> Intent {
    at(cmd(id, ty, Value::map([("account", account.into()), ("resource", FOOD.into()), ("quantity", quantity.into())])), tick)
}

fn transfer(id: &str, from: &str, to: &str, quantity: i64, tick: i64) -> Intent {
    at(cmd(id, "core:transfer", leg(from, to, quantity)), tick)
}

fn leg(from: &str, to: &str, quantity: i64) -> Value {
    Value::map([("from", from.into()), ("to", to.into()), ("resource", FOOD.into()), ("quantity", quantity.into())])
}

/// Content as a world package or a SCRIBE export carries it: food expires `expiry` ticks after each credit, and a
/// rule reacts to each expiry with `example:spoiled`.
fn content(expiry: i64, extra: &str) -> Content {
    Content::from_manifest(
        &json::parse(&format!(
            r#"{{"resource_defs": [{{"id": "{FOOD}", "expiry_ticks": {expiry}{extra}}}],
                "rules": [{{"id": "example:on_spoil", "trigger": "resource.expired",
                            "effects": [{{"type": "core:emit", "args": {{"event_type": "example:spoiled",
                                          "payload": {{"map": {{"account": {{"event_field": "account"}}, "quantity": {{"event_field": "quantity"}}}}}}}}}}]}}]}}"#
        ))
        .unwrap(),
    )
    .unwrap()
}

fn config(sparse: bool) -> WorldConfig {
    let mut c = WorldConfig::new("expiry", 3);
    c.sparse_advancement = sparse;
    c
}

/// Two stores with an account each, made at tick 1.
fn world_with(cfg: WorldConfig, content: Content) -> World {
    let mut w = World::create(cfg, content).unwrap();
    for (e, a) in [("store:a", "acct:a"), ("store:b", "acct:b")] {
        assert_eq!(w.submit_command(&cmd(&format!("ce:{e}"), "core:create_entity", Value::map([("id", e.into()), ("type", "store".into())]))).unwrap().status, Status::Queued);
        assert_eq!(w.submit_command(&cmd(&format!("ca:{a}"), "core:create_account", Value::map([("id", a.into()), ("owner", e.into())]))).unwrap().status, Status::Queued);
    }
    w.step().unwrap();
    assert_eq!(w.tick(), 1);
    w
}

fn world(content: Content) -> World {
    world_with(config(true), content)
}

fn submit(w: &mut World, i: Intent) {
    assert_eq!(w.submit_command(&i).unwrap().status, Status::Queued, "{}", i.operation_id);
}

fn bal(w: &World, account: &str) -> i64 {
    w.state().balance(account, FOOD)
}

/// Every `resource.expired` event: (tick, account, quantity, balance after).
fn expired(w: &World) -> Vec<(i64, String, i64, i64)> {
    w.events()
        .iter()
        .filter(|e| e.event_type == "resource.expired")
        .map(|e| {
            assert_eq!(e.payload.get("resource").and_then(Value::as_str), Some(FOOD));
            let account = e.payload.get("account").and_then(Value::as_str).unwrap().to_string();
            assert_eq!(e.subject_ids, vec![account.clone()]);
            (e.tick, account, e.payload.get("quantity").and_then(Value::as_int).unwrap(), e.payload.get("balance").and_then(Value::as_int).unwrap())
        })
        .collect()
}

fn ex(tick: i64, account: &str, quantity: i64, balance: i64) -> (i64, String, i64, i64) {
    (tick, account.to_string(), quantity, balance)
}

/// The credits still due to expire in `account`: (expires_tick, quantity), as the account record shows them.
fn expiring(w: &World, account: &str) -> Vec<(i64, i64)> {
    let page = w.query(&Value::map([("kind", "account".into()), ("id", account.into())]), &Observer::unrestricted("test")).unwrap();
    match page.items[0].get("expiring").and_then(|m| m.get(FOOD)) {
        None => vec![],
        Some(l) => l
            .as_list()
            .unwrap()
            .iter()
            .map(|x| (x.get("expires_tick").and_then(Value::as_int).unwrap(), x.get("quantity").and_then(Value::as_int).unwrap()))
            .collect(),
    }
}

/// A quantity expires `expiry_ticks` after its credit, the oldest first: two credits (4 at tick 2, 3 at tick 4)
/// and a debit of 1 at tick 5, which takes from the older credit. At tick 7 the 3 left of the first credit expire;
/// at tick 9 the second. Each removal is a committed `resource.expired` that a rule reacts to, the journal and an
/// observer read, and a historical query reconstructs.
#[test]
fn a_credited_quantity_expires_expiry_ticks_after_its_credit_with_an_event() {
    let mut w = world(content(5, ""));
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 4, 2));
    submit(&mut w, ledger("p:4", "core:produce", "acct:a", 3, 4));
    submit(&mut w, ledger("c:5", "core:consume", "acct:a", 1, 5));
    w.advance_to(6, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 6);
    assert_eq!(expiring(&w, "acct:a"), vec![(7, 3), (9, 3)], "the debit took the oldest credit first");
    assert!(expired(&w).is_empty());
    w.check_invariants().unwrap();

    w.step().unwrap();
    assert_eq!(bal(&w, "acct:a"), 3);
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 3, 3)]);
    assert_eq!(expiring(&w, "acct:a"), vec![(9, 3)]);
    w.check_invariants().unwrap();

    w.advance_to(8, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 3);
    w.advance_to(12, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 0);
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 3, 3), ex(9, "acct:a", 3, 0)]);
    assert!(expiring(&w, "acct:a").is_empty());
    w.check_invariants().unwrap();

    // Reactions: the rule saw each expiry, caused by it.
    let spoiled: Vec<_> = w.events().iter().filter(|e| e.event_type == "example:spoiled").collect();
    assert_eq!(spoiled.len(), 2);
    for (s, (tick, _, q, _)) in spoiled.iter().zip(expired(&w)) {
        let cause = w.events().iter().find(|e| e.event_type == "resource.expired" && e.tick == tick).unwrap();
        assert_eq!(s.cause_event_ids, vec![cause.event_id.clone()]);
        assert_eq!(s.payload.get("quantity"), Some(&Value::Int(q)));
    }
    // Observers: the journal page an observer reads holds them.
    let page = w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), &Observer::unrestricted("observer"), 1000).unwrap();
    assert_eq!(page.events.iter().filter(|e| e.event_type == "resource.expired").count(), 2);
    // History: the balance at tick 8 is 3, and its lineage holds the expiry at tick 7.
    let q = Value::map([("kind", "balance".into()), ("account", "acct:a".into()), ("resource", FOOD.into())]);
    let past = w.query_at_frontier(8, &q, &Observer::unrestricted("observer")).unwrap();
    assert_eq!(past.page.items[0].get("balance"), Some(&Value::Int(3)));
    assert!(past.lineage.iter().any(|l| l.tick == 7 && l.event_type == "resource.expired"), "{:?}", past.lineage);
    let before = w.query_at_frontier(6, &q, &Observer::unrestricted("observer")).unwrap();
    assert_eq!(before.page.items[0].get("balance"), Some(&Value::Int(6)));
}

/// A transfer debits the sender's oldest credit and is a credit of the recipient, which expires `expiry_ticks`
/// after the transfer. A multi-leg transfer does the same for each leg, and one refused whole changes no credit.
#[test]
fn a_transfer_debits_the_oldest_credit_and_credits_the_recipient_afresh() {
    let mut w = world(content(5, ""));
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 5, 2)); // a: 5 expiring at 7
    submit(&mut w, transfer("t:4", "acct:a", "acct:b", 3, 4)); // a: 2 at 7; b: 3 at 9
    // Leg 1 takes 1 of a's credit at 7 and credits b 1 at 10; leg 2 takes 2 of b's credit at 9 and credits a 2 at 10.
    submit(&mut w, at(cmd("t:5", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:b", 1), leg("acct:b", "acct:a", 2)]))])), 5));
    // Refused whole at tick 6: b has 2, so the second leg does not fit and the first is not applied either.
    submit(&mut w, at(cmd("t:6", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:b", 1), leg("acct:b", "acct:a", 5)]))])), 6));
    w.advance_to(6, None).unwrap();
    let refused = w.command_status("t:6").unwrap();
    assert_eq!((refused.status, refused.code), (Status::Failed, Some(nexus::ErrorCode::InsufficientResource)), "{}", refused.message);
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (3, 2));
    assert_eq!(expiring(&w, "acct:a"), vec![(7, 1), (10, 2)]);
    assert_eq!(expiring(&w, "acct:b"), vec![(9, 1), (10, 1)]);
    w.advance_to(7, None).unwrap();
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (2, 2));
    w.advance_to(9, None).unwrap();
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (2, 1));
    w.advance_to(10, None).unwrap();
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (0, 0));
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 1, 2), ex(9, "acct:b", 1, 1), ex(10, "acct:a", 2, 0), ex(10, "acct:b", 1, 0)]);
    w.check_invariants().unwrap();
}

/// The other routes a quantity moves by are debits and credits too: an archived entity's balance moved to
/// another account (`core:archive_entity`, and `core:archive_individual` through the society commands), and a
/// commitment's settlement.
#[test]
fn archiving_and_settling_a_commitment_move_expiring_quantities_as_transfers() {
    let mut w = world(content(5, ""));
    for (n, i) in [("ind:1", "person:1"), ("ind:2", "person:2"), ("ind:3", "person:3")] {
        submit(&mut w, cmd(n, "core:create_individual", Value::map([("id", i.into()), ("display_name", i.into())])));
    }
    w.step().unwrap(); // tick 2
    submit(&mut w, cmd("ca:1", "core:create_account", Value::map([("id", "acct:1".into()), ("owner", "person:1".into())])));
    submit(&mut w, cmd("ca:2", "core:create_account", Value::map([("id", "acct:2".into()), ("owner", "person:2".into())])));
    submit(&mut w, cmd("ca:3", "core:create_account", Value::map([("id", "acct:3".into()), ("owner", "person:3".into())])));
    w.step().unwrap(); // tick 3
    submit(&mut w, ledger("p:b", "core:produce", "acct:b", 4, 4)); // b: 4 at 9
    submit(&mut w, ledger("p:1", "core:produce", "acct:1", 6, 4)); // 1: 6 at 9
    submit(&mut w, ledger("p:3", "core:produce", "acct:3", 3, 4)); // 3: 3 at 9
    submit(&mut w, at(cmd("arch:3", "core:archive_individual", Value::map([("individual", "person:3".into()), ("deactivate", true.into()), ("transfer_to", "acct:2".into())])), 8)); // 2: 3 at 13
    submit(&mut w, at(cmd("arch", "core:archive_entity", Value::map([("entity", "store:b".into()), ("transfer_to", "acct:a".into())])), 6)); // a: 4 at 11
    submit(&mut w, at(
        cmd("cc", "core:create_commitment", Value::map([("id", "commitment:1".into()), ("debtor", "person:1".into()), ("creditor", "person:2".into()), ("resource", FOOD.into()), ("quantity", 2.into()), ("due_tick", 20.into())])),
        5,
    ));
    submit(&mut w, at(cmd("acc", "core:transition_commitment", Value::map([("commitment", "commitment:1".into()), ("to", "accepted".into())])), 6));
    submit(&mut w, at(cmd("settle", "core:settle_commitment", Value::map([("commitment", "commitment:1".into()), ("from_account", "acct:1".into()), ("to_account", "acct:2".into())])), 7));
    w.advance_to(8, None).unwrap();
    assert_eq!(w.command_status("settle").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("arch").unwrap().status, Status::Completed);
    assert_eq!(expiring(&w, "acct:a"), vec![(11, 4)]);
    assert_eq!(expiring(&w, "acct:1"), vec![(9, 4)]);
    assert_eq!(expiring(&w, "acct:2"), vec![(12, 2), (13, 3)]);
    assert_eq!(w.command_status("arch:3").unwrap().status, Status::Completed);
    assert!(expiring(&w, "acct:3").is_empty());
    w.check_invariants().unwrap();
    w.advance_to(13, None).unwrap();
    assert_eq!(expired(&w), vec![ex(9, "acct:1", 4, 0), ex(11, "acct:a", 4, 0), ex(12, "acct:2", 2, 3), ex(13, "acct:2", 3, 0)]);
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b"), bal(&w, "acct:1"), bal(&w, "acct:2"), bal(&w, "acct:3")), (0, 0, 0, 0, 0));
    w.check_invariants().unwrap();
}

/// A reserved quantity does not expire while it is reserved: of 5 credited at tick 2 with 3 reserved, the 2
/// available expire at tick 7 and the 3 stay; the reservation is released at tick 10 and they expire in that tick.
#[test]
fn a_reserved_quantity_does_not_expire_until_it_is_released() {
    let mut w = world(content(5, ""));
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 5, 2));
    submit(&mut w, ledger("r:3", "core:reserve", "acct:a", 3, 3));
    w.advance_to(7, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 3);
    assert_eq!(w.state().reserved("acct:a", FOOD).as_ref(), Some(&3));
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 2, 3)]);
    assert_eq!(expiring(&w, "acct:a"), vec![(7, 3)], "overdue, held by the reservation");
    w.check_invariants().unwrap();
    // A reservation cannot take what is reserved already, expired or not.
    submit(&mut w, ledger("r:8", "core:reserve", "acct:a", 1, 8));
    w.advance_to(9, None).unwrap();
    assert_eq!(w.command_status("r:8").unwrap().code, Some(nexus::ErrorCode::InsufficientResource));
    assert_eq!(bal(&w, "acct:a"), 3);
    submit(&mut w, ledger("rel:10", "core:release", "acct:a", 3, 10));
    w.advance_to(10, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 0);
    assert_eq!(w.state().reserved("acct:a", FOOD).as_ref(), Some(&0));
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 2, 3), ex(10, "acct:a", 3, 0)]);
    let at10: Vec<&str> = w.events().iter().filter(|e| e.tick == 10 && e.event_type.starts_with("resource.")).map(|e| e.event_type.as_str()).collect();
    assert_eq!(at10, ["resource.released", "resource.expired"], "released in phase 2, expired in phase 3 of the same tick");
    w.check_invariants().unwrap();
}

/// A conserved type's expiry is accounted, not lost: the account total reconciles with produced minus consumed
/// minus expired, and with a declared conserved total less what expired.
#[test]
fn a_conserved_types_expiry_is_accounted() {
    let mut w = world(content(5, r#", "conserved": true, "conserved_total": 10"#));
    submit(&mut w, ledger("p:a", "core:produce", "acct:a", 6, 2));
    submit(&mut w, ledger("p:b", "core:produce", "acct:b", 4, 2));
    w.advance_to(2, None).unwrap();
    w.check_invariants().unwrap();
    submit(&mut w, transfer("t", "acct:b", "acct:a", 1, 3)); // a: 6 at 7, 1 at 8; b: 3 at 7
    w.advance_to(7, None).unwrap();
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (1, 0));
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 6, 1), ex(7, "acct:b", 3, 0)]);
    w.check_invariants().unwrap();
    w.advance_to(8, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 0);
    w.check_invariants().unwrap();
}

/// A checkpoint keeps each credit's expiry; the restored world expires the same quantities at the same ticks as
/// the original, to the same state and journal. A checkpoint whose expiring credits do not add up to the balance
/// is refused.
#[test]
fn a_checkpoint_keeps_each_credit_and_the_restored_world_expires_the_same() {
    let c = content(5, "");
    let mut w = world(c.clone());
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 4, 2));
    submit(&mut w, ledger("p:4", "core:produce", "acct:a", 3, 4));
    w.advance_to(5, None).unwrap();
    let cp = w.export_checkpoint();
    let saved = cp.get("state").and_then(|s| s.get("accounts")).and_then(|a| a.get("acct:a")).and_then(|a| a.get("expiring")).cloned();
    assert_eq!(saved, Some(json::parse(r#"{"example:food": [{"expires_tick": 7, "quantity": 4}, {"expires_tick": 9, "quantity": 3}]}"#).unwrap()));
    let mut r = World::restore(config(true), c.clone(), &cp).unwrap();
    assert_eq!(r.state_hash(), w.state_hash());
    w.advance_to(12, None).unwrap();
    r.advance_to(12, None).unwrap();
    assert_eq!(expired(&r), vec![ex(7, "acct:a", 4, 3), ex(9, "acct:a", 3, 0)]);
    assert_eq!((r.state_hash(), r.journal_hash()), (w.state_hash(), w.journal_hash()));
    r.check_invariants().unwrap();

    // A tampered checkpoint: the credits say 8, the balance says 7.
    let mut tampered = json::encode(&cp);
    tampered = tampered.replace(r#"{"expires_tick":9,"quantity":3}"#, r#"{"expires_tick":9,"quantity":4}"#);
    let tampered = reseal(json::parse(&tampered).unwrap());
    let err = World::restore(config(true), c, &tampered).err().expect("refused");
    assert!(err.message.contains("expiring"), "{}", err.message);
}

/// Recomputes a checkpoint's state hash and checksum after an edit.
fn reseal(cp: Value) -> Value {
    let mut root = cp.as_map().unwrap().clone();
    root.remove("checksum");
    let state = root.get("state").unwrap().clone();
    root.insert("state_hash".into(), json::hash(&state).into());
    let sum = json::hash(&Value::Map(root.clone().into()));
    root.insert("checksum".into(), Value::Str(sum.into()));
    Value::Map(root.into())
}

#[derive(Clone)]
struct RefusesExpiry(Rc<Cell<bool>>);

impl Module for RefusesExpiry {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest { id: "test:refuses_expiry".into(), version: "1".into(), dependencies: vec![], operations: vec![], config_schema_version: 1, state_schema_version: 1, priority: 0 }
    }
    fn needs_every_tick(&self) -> bool {
        false
    }
    fn handle_event(&mut self, _ctx: &ModuleContext, event: &nexus::Event) -> nexus::Result<Batch> {
        if self.0.get() && event.event_type == "resource.expired" {
            return Err(nexus::NexusError::new(nexus::ErrorCode::Internal, "refused after the expiry was applied"));
        }
        Ok(vec![])
    }
    fn boxed_clone(&self) -> Box<dyn Module> {
        Box::new(self.clone())
    }
}

/// A tick refused after its expiry is rolled back with it: the balance, the credits, the state and the journal are
/// those before the tick; the retry expires the quantity once.
#[test]
fn a_tick_refused_after_an_expiry_is_rolled_back_and_the_retry_expires_once() {
    let mut w = world(content(5, ""));
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 4, 2));
    w.advance_to(6, None).unwrap();
    let armed = Rc::new(Cell::new(true));
    w.attach_modules(ModuleRegistry::load(vec![(Box::new(RefusesExpiry(armed.clone())), Value::Null)]).unwrap()).unwrap();
    let before = (w.state_hash(), w.journal_hash(), w.tick(), bal(&w, "acct:a"), expiring(&w, "acct:a"));
    let err = w.step().unwrap_err();
    assert!(err.message.contains("refused after the expiry was applied"), "{}", err.message);
    assert_eq!((w.state_hash(), w.journal_hash(), w.tick(), bal(&w, "acct:a"), expiring(&w, "acct:a")), before);
    assert_eq!(before.3, 4);
    assert!(expired(&w).is_empty());
    armed.set(false);
    w.step().unwrap();
    assert_eq!(expired(&w), vec![ex(7, "acct:a", 4, 0)]);
    w.advance_to(20, None).unwrap();
    assert_eq!(expired(&w).len(), 1);
    w.check_invariants().unwrap();
}

/// Sparse advancement stops at each expiry, and a jump past an expiry gives what ticking gives: credits at ticks
/// 2 and 10, a reservation, a transfer and a release, expiring at 42, 50 (in part, the rest held), 60 and 70.
#[test]
fn a_sparse_advance_stops_at_each_expiry_and_matches_ticking() {
    let run = |sparse: bool| {
        let mut w = world_with(config(sparse), content(40, ""));
        submit(&mut w, ledger("p:2", "core:produce", "acct:a", 4, 2)); // 4 at 42
        submit(&mut w, ledger("p:10", "core:produce", "acct:a", 3, 10)); // 3 at 50
        submit(&mut w, ledger("r:11", "core:reserve", "acct:a", 2, 11));
        submit(&mut w, transfer("t:20", "acct:a", "acct:b", 1, 20)); // a: 3 at 42; b: 1 at 60
        submit(&mut w, ledger("rel:70", "core:release", "acct:a", 2, 70));
        let r = w.advance_to(200, None).unwrap();
        assert!(r.complete);
        (r, w)
    };
    let (rs, sparse) = run(true);
    let (rr, reference) = run(false);
    // At 42 the 3 left of the first credit expire (4 available); at 50 1 of the second (1 available, 2 held); at
    // 60 b's credit; at 70 the 2 released.
    let want = vec![ex(42, "acct:a", 3, 3), ex(50, "acct:a", 1, 2), ex(60, "acct:b", 1, 0), ex(70, "acct:a", 2, 0)];
    assert_eq!(expired(&reference), want);
    assert_eq!(expired(&sparse), want);
    assert_eq!(sparse.state_hash(), reference.state_hash());
    assert_eq!(sparse.journal_hash(), reference.journal_hash());
    assert_eq!(rr.executed, 199);
    // The boundaries 2, 10, 11, 20, 42, 50, 60, 70 and the tick after each, and 12 (after 11): 2, 3, 10, 11, 12,
    // 20, 21, 42, 43, 50, 51, 60, 61, 70, 71.
    assert_eq!(rs.executed, 15);
    sparse.check_invariants().unwrap();
}

/// A resource type without `expiry_ticks` runs as before: nothing expires, its account records carry no expiring
/// credits, and the state hash of a run is the one it was before expiry existed.
#[test]
fn a_type_without_expiry_ticks_runs_as_before() {
    let mut c = Content::new();
    c.add_resource_def(ResourceDef::new(FOOD).unwrap()).unwrap();
    let mut w = world(c);
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 5, 2));
    submit(&mut w, transfer("t:3", "acct:a", "acct:b", 2, 3));
    submit(&mut w, ledger("r:4", "core:reserve", "acct:a", 1, 4));
    let r = w.advance_to(500, None).unwrap();
    assert_eq!((bal(&w, "acct:a"), bal(&w, "acct:b")), (3, 2));
    assert!(expired(&w).is_empty());
    assert!(expiring(&w, "acct:a").is_empty());
    let page = w.query(&Value::map([("kind", "account".into()), ("id", "acct:a".into())]), &Observer::unrestricted("test")).unwrap();
    assert!(page.items[0].get("expiring").is_none(), "{:?}", page.items[0]);
    assert_eq!(r.executed, 4, "2, 3 and 4 and the tick after 4");
    assert_eq!(w.state_hash(), "1c6b46d802cd89feb87b4982a472255ebbc4fa79a5987e25a4c4da21eec7d383", "the hash at 958c95c, before expiry");
    w.check_invariants().unwrap();
}

/// A debt is paid before a credit can expire: with debt allowed, 3 consumed from nothing leaves -3, a credit of 5
/// leaves 2, and only those 2 expire.
#[test]
fn a_debt_is_paid_before_a_credit_can_expire() {
    let mut w = world(content(5, r#", "allow_debt": true"#));
    submit(&mut w, ledger("c:2", "core:consume", "acct:a", 3, 2));
    submit(&mut w, ledger("p:3", "core:produce", "acct:a", 5, 3));
    w.advance_to(3, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 2);
    assert_eq!(expiring(&w, "acct:a"), vec![(8, 2)]);
    w.advance_to(10, None).unwrap();
    assert_eq!(bal(&w, "acct:a"), 0);
    assert_eq!(expired(&w), vec![ex(8, "acct:a", 2, 0)]);
    w.check_invariants().unwrap();
}

#[test]
fn joining_and_restoring_keep_the_composition_labels_and_expiry_work() {
    let mut w = world(content(3, ""));
    submit(&mut w, ledger("p:2", "core:produce", "acct:a", 4, 2));
    w.step().unwrap();
    let hash = w.state_hash();
    let checkpoint = w.export_checkpoint();
    let labels = nexus::Labels::default();
    labels.intern("example:another_name");
    let food = labels.intern(FOOD);
    let wire = nexus::Wire::open(labels);
    nexus::Provider::join_wire(&mut w, &wire);
    assert!(w.state().labels.same_space(wire.labels()));
    assert_eq!(w.state().label(FOOD), Some(food));
    assert_eq!(hash, w.state_hash());
    nexus::Checkpoint::restore_checkpoint(&mut w, &checkpoint).unwrap();
    assert!(w.state().labels.same_space(wire.labels()));
    w.advance_to(5, None).unwrap();
    assert_eq!(expired(&w), vec![ex(5, "acct:a", 4, 0)]);
    w.check_invariants().unwrap();
}

#[test]
fn repeated_compaction_preserves_expiry_and_ledger_after_the_causes_leave_the_journal() {
    let c = content(5, r#", "conserved": true, "conserved_total": 10"#);
    let mut w = world(c.clone());
    submit(&mut w, ledger("p:a", "core:produce", "acct:a", 10, 2));
    w.advance_to(2, None).unwrap();
    submit(&mut w, transfer("t", "acct:a", "acct:b", 4, 3));
    let mut live = w.clone();
    w.set_history_retention(Some(0)).unwrap();
    for t in [3, 7, 8, 9] {
        w.advance_to(t, None).unwrap();
        live.advance_to(t, None).unwrap();
        assert_eq!(w.state_hash(), live.state_hash());
        let saved = w.export_checkpoint();
        w = World::restore(config(true), c.clone(), &saved).unwrap();
        assert!(w.events().is_empty());
        assert_eq!(w.export_checkpoint(), saved);
        assert_eq!(w.state_hash(), live.state_hash());
        w.check_invariants().unwrap();
    }
}
