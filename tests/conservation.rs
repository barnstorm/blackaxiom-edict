//! Atomic multi-leg transfers and ledger conservation invariants (BA-CAR-001 ED-03.T1, world side; EDICT 12.2, 29.1).

use edict::{Content, ResourceDef, World, WorldConfig};
use nexus::{json, Intent, Status, Value};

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

fn setup_accounts(content: Content) -> World {
    let mut w = World::create(WorldConfig::new("conserve", 11), content).unwrap();
    for (e, a) in [("ent:a", "acct:a"), ("ent:b", "acct:b"), ("ent:c", "acct:c")] {
        assert_eq!(w.submit_command(&cmd(&format!("ce:{e}"), "core:create_entity", Value::map([("id", e.into()), ("type", "trader".into())]))).unwrap().status, Status::Queued);
        assert_eq!(w.submit_command(&cmd(&format!("ca:{a}"), "core:create_account", Value::map([("id", a.into()), ("owner", e.into())]))).unwrap().status, Status::Queued);
    }
    w.step().unwrap();
    w
}

fn tamper_account_balance(cp: &Value, account: &str, resource: &str, new_balance: i64) -> Value {
    let mut root = cp.as_map().unwrap().clone();
    root.remove("checksum");
    let mut st = root.get("state").unwrap().as_map().unwrap().clone();
    let mut accounts = st.get("accounts").unwrap().as_map().unwrap().clone();
    let mut acct = accounts.get(account).unwrap().as_map().unwrap().clone();
    let mut balances = acct.get("balances").unwrap().as_map().unwrap().clone();
    balances.insert(resource.to_string(), Value::Int(new_balance));
    acct.insert("balances".to_string(), Value::Map(balances));
    accounts.insert(account.to_string(), Value::Map(acct));
    st.insert("accounts".to_string(), Value::Map(accounts));
    let st_val = Value::Map(st);
    let new_state_hash = json::hash(&st_val);
    root.insert("state".to_string(), st_val);
    root.insert("state_hash".to_string(), Value::Str(new_state_hash));
    let new_checksum = json::hash(&Value::Map(root.clone()));
    root.insert("checksum".to_string(), Value::Str(new_checksum));
    Value::Map(root)
}

/// ED-03.T1 (world side): a multi-leg `core:transfer` commits all legs atomically or none at all.
#[test]
fn a_multi_leg_transfer_is_all_or_none() {
    let mut c = Content::new();
    let mut gold = ResourceDef::new("example:gold").unwrap();
    gold.conserved = true;
    let mut grain = ResourceDef::new("example:grain").unwrap();
    grain.conserved = true;
    c.add_resource_def(gold).unwrap();
    c.add_resource_def(grain).unwrap();

    let mut w = setup_accounts(c);
    w.submit_command(&cmd("p:gold", "core:produce", Value::map([("account", "acct:a".into()), ("resource", "example:gold".into()), ("quantity", 10.into())]))).unwrap();
    w.submit_command(&cmd("p:grain", "core:produce", Value::map([("account", "acct:b".into()), ("resource", "example:grain".into()), ("quantity", 5.into())]))).unwrap();
    w.step().unwrap();
    w.check_invariants().unwrap();

    // Valid two-leg atomic swap: acct:a -> acct:b (4 gold) and acct:b -> acct:c (3 grain).
    let good_swap = Value::map([(
        "legs",
        Value::List(vec![
            Value::map([("from", "acct:a".into()), ("to", "acct:b".into()), ("resource", "example:gold".into()), ("quantity", 4.into())]),
            Value::map([("from", "acct:b".into()), ("to", "acct:c".into()), ("resource", "example:grain".into()), ("quantity", 3.into())]),
        ]),
    )]);
    assert_eq!(w.submit_command(&cmd("swap:1", "core:transfer", good_swap)).unwrap().status, Status::Queued);
    w.step().unwrap();
    assert_eq!(w.command_status("swap:1").unwrap().status, Status::Completed);
    assert_eq!(w.state().accounts["acct:a"].balance("example:gold"), 6);
    assert_eq!(w.state().accounts["acct:b"].balance("example:gold"), 4);
    assert_eq!(w.state().accounts["acct:b"].balance("example:grain"), 2);
    assert_eq!(w.state().accounts["acct:c"].balance("example:grain"), 3);
    w.check_invariants().unwrap();

    let events_before = w.events().len();

    // Failing two-leg swap: leg 1 is valid (4 gold a->b), leg 2 fails (99 grain b->c exceeds balance 2).
    // Neither leg may apply.
    let bad_swap = Value::map([(
        "legs",
        Value::List(vec![
            Value::map([("from", "acct:a".into()), ("to", "acct:b".into()), ("resource", "example:gold".into()), ("quantity", 4.into())]),
            Value::map([("from", "acct:b".into()), ("to", "acct:c".into()), ("resource", "example:grain".into()), ("quantity", 99.into())]),
        ]),
    )]);
    assert_eq!(w.submit_command(&cmd("swap:2", "core:transfer", bad_swap)).unwrap().status, Status::Queued);
    w.step().unwrap();
    assert_eq!(w.command_status("swap:2").unwrap().status, Status::Failed);
    // All balances unchanged; no partial transfer event committed.
    assert_eq!(w.state().accounts["acct:a"].balance("example:gold"), 6);
    assert_eq!(w.state().accounts["acct:b"].balance("example:gold"), 4);
    assert_eq!(w.state().accounts["acct:b"].balance("example:grain"), 2);
    assert_eq!(w.state().accounts["acct:c"].balance("example:grain"), 3);
    assert_eq!(
        w.events()[events_before..].iter().filter(|e| e.event_type == "resource.transferred").count(),
        0,
        "failed multi-leg transfer must commit zero transfer events"
    );
    w.check_invariants().unwrap();
}

/// ED-03.T1 (world side): `check_invariants` reconciles account totals against produced-minus-consumed (and any
/// declared `conserved_total`) for conserved resources and reports any lost or duplicated quantity.
#[test]
fn check_invariants_reports_a_lost_or_duplicated_quantity() {
    let mut c = Content::new();
    let mut gold = ResourceDef::new("example:gold").unwrap();
    gold.conserved = true;
    c.add_resource_def(gold).unwrap();

    let mut w = setup_accounts(c.clone());
    w.submit_command(&cmd("p:1", "core:produce", Value::map([("account", "acct:a".into()), ("resource", "example:gold".into()), ("quantity", 10.into())]))).unwrap();
    w.step().unwrap();
    w.check_invariants().unwrap();

    w.submit_command(&cmd("t:1", "core:transfer", Value::map([("from", "acct:a".into()), ("to", "acct:b".into()), ("resource", "example:gold".into()), ("quantity", 4.into())]))).unwrap();
    w.submit_command(&cmd("c:1", "core:consume", Value::map([("account", "acct:b".into()), ("resource", "example:gold".into()), ("quantity", 2.into())]))).unwrap();
    w.step().unwrap();
    // Net produced - consumed = 10 - 2 = 8; acct:a = 6, acct:b = 2.
    w.check_invariants().unwrap();

    let cp = w.export_checkpoint();

    // Lost quantity: acct:a drops from 6 to 5 (total 7 != 8).
    let lost_cp = tamper_account_balance(&cp, "acct:a", "example:gold", 5);
    let lost_world = World::restore(WorldConfig::new("conserve", 11), c.clone(), &lost_cp).unwrap();
    let err_lost = lost_world.check_invariants().unwrap_err();
    assert!(
        err_lost.message.contains("example:gold") && err_lost.message.contains("conservation"),
        "expected conservation error for lost quantity, got: {}",
        err_lost.message
    );

    // Duplicated quantity: acct:a rises from 6 to 7 (total 9 != 8).
    let dup_cp = tamper_account_balance(&cp, "acct:a", "example:gold", 7);
    let dup_world = World::restore(WorldConfig::new("conserve", 11), c.clone(), &dup_cp).unwrap();
    let err_dup = dup_world.check_invariants().unwrap_err();
    assert!(
        err_dup.message.contains("example:gold") && err_dup.message.contains("conservation"),
        "expected conservation error for duplicated quantity, got: {}",
        err_dup.message
    );

    // Also verify a declared fixed `conserved_total`:
    let mut c_fixed = Content::new();
    let mut token = ResourceDef::new("example:token").unwrap();
    token.conserved_total = Some(10);
    c_fixed.add_resource_def(token).unwrap();
    let mut wf = setup_accounts(c_fixed);
    wf.submit_command(&cmd("pt:1", "core:produce", Value::map([("account", "acct:a".into()), ("resource", "example:token".into()), ("quantity", 10.into())]))).unwrap();
    wf.step().unwrap();
    wf.check_invariants().unwrap();
    wf.submit_command(&cmd("pt:2", "core:produce", Value::map([("account", "acct:b".into()), ("resource", "example:token".into()), ("quantity", 1.into())]))).unwrap();
    wf.step().unwrap();
    let err_fixed = wf.check_invariants().unwrap_err();
    assert!(
        err_fixed.message.contains("example:token") && err_fixed.message.contains("conservation"),
        "expected conservation error for declared total, got: {}",
        err_fixed.message
    );
}

fn gold_world() -> World {
    let mut c = Content::new();
    let mut gold = ResourceDef::new("example:gold").unwrap();
    gold.conserved = true;
    c.add_resource_def(gold).unwrap();
    let mut w = setup_accounts(c);
    w.submit_command(&cmd("p:gold", "core:produce", Value::map([("account", "acct:a".into()), ("resource", "example:gold".into()), ("quantity", 10.into())]))).unwrap();
    w.step().unwrap();
    w.check_invariants().unwrap();
    w
}

fn gold(w: &World) -> (i64, i64, i64) {
    let b = |a: &str| w.state().accounts[a].balance("example:gold");
    (b("acct:a"), b("acct:b"), b("acct:c"))
}

fn leg(from: &str, to: &str, q: i64) -> Value {
    Value::map([("from", from.into()), ("to", to.into()), ("resource", "example:gold".into()), ("quantity", q.into())])
}

/// ED-03.T3: concurrent claims cannot spend the same quantity twice. Three claims on the ten gold of one account
/// land in one tick: a reservation of 3, a two-leg transfer that takes 6, and a single transfer of 6. They resolve
/// in order against the state each leaves: the reservation holds 3, the first transfer takes 6 of the 7 available,
/// and the second finds 1 available and is refused whole. The total reconciles at the boundary.
#[test]
fn concurrent_claims_cannot_spend_the_same_quantity_twice() {
    let mut w = gold_world();
    w.submit_command(&cmd("hold", "core:reserve", Value::map([("account", "acct:a".into()), ("resource", "example:gold".into()), ("quantity", 3.into())]))).unwrap();
    w.submit_command(&cmd("claim:1", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:b", 4), leg("acct:a", "acct:c", 2)]))]))).unwrap();
    w.submit_command(&cmd("claim:2", "core:transfer", leg("acct:a", "acct:b", 6))).unwrap();
    // A third claim whose first leg alone would fit what is left: the second leg does not, so neither is applied.
    w.submit_command(&cmd("claim:3", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:c", 1), leg("acct:a", "acct:b", 1)]))]))).unwrap();
    let events_before = w.events().len();
    w.step().unwrap();
    assert_eq!(w.command_status("hold").unwrap().status, Status::Completed);
    assert_eq!(w.command_status("claim:1").unwrap().status, Status::Completed);
    let refused = w.command_status("claim:2").unwrap();
    assert_eq!((refused.status, refused.code), (Status::Failed, Some(nexus::ErrorCode::InsufficientResource)), "{}", refused.message);
    let refused = w.command_status("claim:3").unwrap();
    assert_eq!((refused.status, refused.code), (Status::Failed, Some(nexus::ErrorCode::InsufficientResource)), "{}", refused.message);
    assert_eq!(gold(&w), (4, 4, 2), "only the first claim moved anything");
    assert_eq!(w.state().accounts["acct:a"].available("example:gold"), 1, "4 left, 3 of them held");
    assert_eq!(w.events()[events_before..].iter().filter(|e| e.event_type == "resource.transferred").count(), 2, "the two legs of the first claim and nothing of the others");
    w.check_invariants().unwrap();
    // A replay of the first claim's id is answered from its receipt and moves nothing.
    let again = w.submit_command(&cmd("claim:1", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:b", 4), leg("acct:a", "acct:c", 2)]))]))).unwrap();
    assert_eq!(again.status, Status::Completed);
    w.step().unwrap();
    assert_eq!(gold(&w), (4, 4, 2));
    w.check_invariants().unwrap();
}

/// ED-03.T3: an aborted transition leaves the previous representation valid. A two-leg transfer is applied in a tick
/// that a module then refuses in the reaction phase: the tick is rolled back, every balance and the conserved total
/// are those before it, no transfer is in the journal, and the transfer is still queued. The retry applies it once.
#[test]
fn an_aborted_tick_leaves_the_previous_balances_and_the_conserved_total() {
    use edict::module::{Batch, Module, ModuleContext, ModuleManifest, ModuleRegistry};
    use std::{cell::Cell, rc::Rc};

    #[derive(Clone)]
    struct RefusesTransfers(Rc<Cell<bool>>);
    impl Module for RefusesTransfers {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest { id: "test:refuses_transfers".into(), version: "1".into(), dependencies: vec![], operations: vec![], config_schema_version: 1, state_schema_version: 1, priority: 0 }
        }
        fn handle_event(&mut self, _ctx: &ModuleContext, event: &nexus::Event) -> nexus::Result<Batch> {
            if self.0.get() && event.event_type == "resource.transferred" {
                return Err(nexus::NexusError::new(nexus::ErrorCode::Internal, "refused after the transfer was applied"));
            }
            Ok(vec![])
        }
        fn boxed_clone(&self) -> Box<dyn Module> {
            Box::new(self.clone())
        }
    }

    let mut w = gold_world();
    let armed = Rc::new(Cell::new(true));
    w.attach_modules(ModuleRegistry::load(vec![(Box::new(RefusesTransfers(armed.clone())), Value::Null)]).unwrap()).unwrap();
    w.submit_command(&cmd("move", "core:transfer", Value::map([("legs", Value::List(vec![leg("acct:a", "acct:b", 4), leg("acct:b", "acct:c", 1)]))]))).unwrap();
    let before = (w.state_hash(), w.journal_hash(), w.tick(), gold(&w));
    let err = w.step().unwrap_err();
    assert!(err.message.contains("refused after the transfer was applied"), "{}", err.message);
    assert_eq!((w.state_hash(), w.journal_hash(), w.tick(), gold(&w)), before, "the aborted tick left nothing behind");
    assert_eq!(gold(&w), (10, 0, 0));
    assert!(w.events().iter().all(|e| e.event_type != "resource.transferred"));
    assert_eq!(w.command_status("move").unwrap().status, Status::Queued);
    w.check_invariants().unwrap();
    armed.set(false);
    w.step().unwrap();
    assert_eq!(w.command_status("move").unwrap().status, Status::Completed);
    assert_eq!(gold(&w), (6, 3, 1));
    assert_eq!(w.events().iter().filter(|e| e.event_type == "resource.transferred").count(), 2);
    w.check_invariants().unwrap();
}
