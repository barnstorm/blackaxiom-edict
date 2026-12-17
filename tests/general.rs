//! Addendum 01's general-purpose state as declarative content loaded from a world package and run by EDICT alone:
//! collections (E3.2, E3.3), procedure windows and pending operations (E7.1, E7.2) at procedure boundaries
//! (`World::resolve_boundary`), stabilization rules (E6, ED-A015) and content invariants (E6). The fixture is an
//! original two-seat duel written as package JSON: what a SCRIBE export carries, read here without SCRIBE.

use edict::*;
use nexus::{json, ErrorCode, Intent, Observer, Receipt, Status, Value};

const DUEL: &str = r#"{
  "format": "edict.world_package",
  "format_version": 1,
  "package_id": "duel:pack",
  "version": "1.0.0",
  "world": {"world_id": "duel", "seed": 41, "profile": "abstract_rules"},
  "content": {
    "resources": ["duel:spark"],
    "rules": [
      {"id": "duel:on_fall", "trigger": "stabilization.applied",
       "effects": [{"type": "core:emit", "args": {"event_type": "duel:fallen", "payload": {"map": {"entity": {"event_field": "entity"}}}}}]}
    ],
    "actions": [
      {"id": "duel:strike", "command": "core:set_attr",
       "parameters": {"entity": {"event_field": "target"}, "key": "endurance",
                      "value": {"op": "sub", "args": [{"attr": {"entity": {"event_field": "target"}, "key": "endurance"}}, {"event_field": "amount"}]}}},
      {"id": "duel:counter", "command": "core:cancel_operation", "parameters": {"operation": {"event_field": "target_op"}}},
      {"id": "duel:bid", "command": "core:emit", "parameters": {"event_type": "duel:bid"}}
    ],
    "collections": [
      {"id": "duel:deck", "kind": "sequence", "members": ["duel:card"], "exclusive": true, "visibility": "duel:seat_a", "others": "size",
       "mutations": ["insert", "remove", "move", "shuffle", "swap", "reorder"], "stream": "duel:shuffle"},
      {"id": "duel:hand", "kind": "sequence", "members": ["duel:card"], "exclusive": true, "capacity": 2, "visibility": "duel:seat_a", "others": "size"},
      {"id": "duel:field", "kind": "set", "members": ["duel:creature"], "exclusive": true, "mutations": ["insert", "remove", "move"]},
      {"id": "duel:discard", "kind": "set", "exclusive": true, "renew_incarnation": true, "mutations": ["insert", "move"]},
      {"id": "duel:bag", "kind": "multiset", "capacity": 3, "visibility": "duel:seat_a", "others": "members", "mutations": ["insert", "remove"]},
      {"id": "duel:roster", "kind": "keyed", "mutations": ["insert", "remove"]}
    ],
    "procedures": [
      {"id": "duel:priority", "selection": "sequential", "order": "lifo",
       "steps": [
         {"id": "main", "operations": [
           {"action": "duel:strike", "cost": [{"resource": "duel:spark", "quantity": 2}], "on_cancel": "keep"},
           {"action": "duel:counter", "cost": [{"resource": "duel:spark", "quantity": 1}], "on_cancel": "refund"}
         ]},
         {"id": "end", "operations": []}
       ]},
      {"id": "duel:sealed", "selection": "simultaneous", "order": "fifo", "deadline_ticks": 5,
       "steps": [{"id": "declare", "operations": [{"action": "duel:bid", "cost": [{"resource": "duel:spark", "quantity": 1}], "on_cancel": "refund"}]}]}
    ],
    "stabilization": [
      {"id": "duel:fall", "boundary": "both", "group": 0, "entity_type": "duel:creature", "max_iterations": 4,
       "condition": {"op": "and", "args": [
         {"op": "le", "args": [{"derived": {"entity": {"event_field": "entity"}, "field": "endurance"}}, 0]},
         {"op": "contains", "args": [{"record": {"collection": "collections", "id": "field:1", "field": "items"}}, {"event_field": "entity"}]}
       ]},
       "effects": [{"type": "core:collection_move", "args": {"from": "field:1", "to": "discard:1", "item": {"event_field": "entity"}}}]}
    ],
    "invariants": [
      {"id": "duel:endurance_cap", "entity_type": "duel:creature", "condition": {"op": "le", "args": [{"attr": {"entity": {"event_field": "entity"}, "key": "endurance"}}, 10]}}
    ]
  },
  "setup": [
    {"operation_id": "s:01", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:a", "type": "duel:player"}},
    {"operation_id": "s:02", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:b", "type": "duel:player"}},
    {"operation_id": "s:03", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:1", "type": "duel:card"}},
    {"operation_id": "s:04", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:2", "type": "duel:card"}},
    {"operation_id": "s:05", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:3", "type": "duel:card"}},
    {"operation_id": "s:06", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:4", "type": "duel:card"}},
    {"operation_id": "s:07", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "creature:x", "type": "duel:creature", "attrs": {"endurance": 3}}},
    {"operation_id": "s:08", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "creature:y", "type": "duel:creature", "attrs": {"endurance": 5}}},
    {"operation_id": "s:09", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:a", "owner": "player:a"}},
    {"operation_id": "s:10", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:b", "owner": "player:b"}},
    {"operation_id": "s:11", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "duel:spark", "quantity": 5}},
    {"operation_id": "s:12", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:b", "resource": "duel:spark", "quantity": 5}},
    {"operation_id": "s:13", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "deck:a", "definition": "duel:deck", "owner": "player:a", "items": ["card:1", "card:2", "card:3", "card:4"]}},
    {"operation_id": "s:14", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "hand:a", "definition": "duel:hand", "owner": "player:a"}},
    {"operation_id": "s:15", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "field:1", "definition": "duel:field", "items": ["creature:y", "creature:x"]}},
    {"operation_id": "s:16", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "discard:1", "definition": "duel:discard"}}
  ]
}"#;

fn s(x: &str) -> Value {
    x.into()
}

fn package() -> WorldPackage {
    WorldPackage::from_value(&json::parse(DUEL).unwrap()).unwrap()
}

/// The package with one change to its document.
fn package_with(edit: impl FnOnce(&mut Value)) -> nexus::Result<WorldPackage> {
    let mut v = json::parse(DUEL).unwrap();
    edit(&mut v);
    WorldPackage::from_value(&v)
}

fn content_list<'a>(v: &'a mut Value, section: &str) -> &'a mut Vec<Value> {
    match v {
        Value::Map(m) => match m.get_mut("content") {
            Some(Value::Map(c)) => match c.entry(section.into()).or_insert(Value::List(vec![])) {
                Value::List(l) => l,
                _ => panic!("{section} is a list"),
            },
            _ => panic!("content"),
        },
        _ => panic!("package"),
    }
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

fn items(w: &World, coll: &str) -> Vec<String> {
    w.state().rec("collections", coll).unwrap().get("items").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn op_status(w: &World, id: &str) -> String {
    w.state().rec("pending_ops", id).and_then(|o| o.get("status")).and_then(Value::as_str).unwrap_or("").to_string()
}

fn window_field(w: &World, id: &str, f: &str) -> Value {
    w.state().rec("windows", id).and_then(|r| r.get(f)).cloned().unwrap_or(Value::Null)
}

fn spark(w: &World, acct: &str) -> i64 {
    w.state().accounts[acct].balance("duel:spark")
}

fn event_types_since(w: &World, first: usize) -> Vec<String> {
    w.events()[first..].iter().map(|e| e.event_type.clone()).collect()
}

/// Every event of Addendum 01's general-purpose state that `w` committed has exactly the payload fields the
/// catalog declares for it (`schema::GENERAL_EVENTS`).
fn payloads_match_the_catalog(w: &World) {
    let mut seen = 0;
    for e in w.events() {
        if let Some(spec) = schema::GENERAL_EVENTS.iter().find(|g| g.event_type == e.event_type) {
            let declared: std::collections::BTreeSet<&str> = spec.fields.iter().map(|(n, _)| *n).collect();
            let actual: std::collections::BTreeSet<&str> = e.payload.as_map().unwrap().keys().map(|k| k.as_str()).collect();
            assert_eq!(actual, declared, "{} payload differs from the catalog", e.event_type);
            seen += 1;
        }
    }
    assert!(seen > 0);
}

fn ok(r: &Receipt) {
    assert_eq!(r.status, Status::Completed, "{} {:?}: {}", r.operation_id, r.code, r.message);
}

fn open(id: &str, procedure: &str) -> Intent {
    cmd(id, "core:open_window", Value::map([("id", s(id)), ("procedure", s(procedure)), ("actors", Value::List(vec![s("player:a"), s("player:b")]))]))
}

fn pass(n: &str, window: &str, actor: &str) -> Intent {
    cmd(n, "core:pass_window", Value::map([("window", s(window)), ("actor", s(actor))]))
}

fn strike(n: &str, window: &str, actor: &str, account: &str, target: &str, amount: i64, incarnation: Option<i64>) -> Intent {
    let mut t = vec![("id", s(target))];
    if let Some(i) = incarnation {
        t.push(("incarnation", i.into()));
    }
    cmd(
        n,
        "core:submit_operation",
        Value::map([
            ("id", s(n)),
            ("window", s(window)),
            ("actor", s(actor)),
            ("operation", s("duel:strike")),
            ("account", s(account)),
            ("parameters", Value::map([("target", s(target)), ("amount", amount.into())])),
            ("targets", Value::List(vec![Value::map(t)])),
        ]),
    )
}

// ------------------------------------------------------------------------------------------------ E3.2, E3.3

/// E3.2: "Support unordered sets, ordered sequences, bounded multisets, and keyed collections. A collection
/// definition shall specify membership types, capacity, uniqueness, order semantics, visibility, and permitted
/// mutations. Provide typed operations for insertion, removal, movement, swap, reorder, and shuffle. Apply mutations
/// through the transaction manager. Moving a record between exclusive collections shall remove and insert it
/// atomically. Preserve order for sequence collections. Use canonical order for unordered collections. A shuffle
/// shall use a designated deterministic random stream." (ED-AT-03, ED-AT-04; E3.3, ED-AT-05.)
#[test]
fn collections_load_from_the_package_and_change_through_the_transaction_manager() {
    let p = package();
    let mut w = p.instantiate(false).unwrap();
    // Loaded from the package: the definitions are content, the instances state created by setup commands.
    assert_eq!(w.content().collection_defs.len(), 6);
    assert_eq!(items(&w, "deck:a"), ["card:1", "card:2", "card:3", "card:4"]); // a sequence keeps its order
    assert_eq!(items(&w, "field:1"), ["creature:x", "creature:y"]); // a set is in canonical order
    let created = w.events().iter().filter(|e| e.event_type == "collection.created").count();
    assert_eq!(created, 4);

    // A move between exclusive collections is one transaction: removal and insertion commit together, with one
    // correlation, and a failed move commits neither.
    let before = w.events().len();
    w.submit_command(&cmd("m1", "core:collection_move", Value::map([("from", s("deck:a")), ("to", s("hand:a")), ("item", s("card:1"))]))).unwrap();
    w.submit_command(&cmd("m2", "core:collection_move", Value::map([("from", s("deck:a")), ("to", s("hand:a")), ("item", s("card:2"))]))).unwrap();
    w.submit_command(&cmd("m3", "core:collection_move", Value::map([("from", s("deck:a")), ("to", s("hand:a")), ("item", s("card:3"))]))).unwrap();
    // Exclusive: card:4 is in the deck, so it cannot also be inserted into the discard (it can be moved there).
    w.submit_command(&cmd("i1", "core:collection_insert", Value::map([("collection", s("discard:1")), ("item", s("card:4"))]))).unwrap();
    // Membership types: a creature is no card.
    w.submit_command(&cmd("i2", "core:collection_insert", Value::map([("collection", s("deck:a")), ("item", s("creature:x"))]))).unwrap();
    // Permitted mutations: the field is a set and permits no reorder.
    w.submit_command(&cmd("r1", "core:collection_reorder", Value::map([("collection", s("field:1")), ("items", Value::List(vec![s("creature:y"), s("creature:x")]))]))).unwrap();
    w.step().unwrap();
    ok(&w.command_status("m1").unwrap());
    ok(&w.command_status("m2").unwrap());
    let full = w.command_status("m3").unwrap(); // the hand's capacity is 2
    assert_eq!((full.status, full.code), (Status::Failed, Some(ErrorCode::PreconditionFailed)), "{}", full.message);
    let excl = w.command_status("i1").unwrap();
    assert_eq!(excl.code, Some(ErrorCode::PreconditionFailed));
    assert!(excl.message.contains("exclusive collection deck:a"), "{}", excl.message);
    assert_eq!(w.command_status("i2").unwrap().code, Some(ErrorCode::PreconditionFailed));
    assert_eq!(w.command_status("r1").unwrap().code, Some(ErrorCode::NotAuthorised));
    assert_eq!(items(&w, "deck:a"), ["card:3", "card:4"]);
    assert_eq!(items(&w, "hand:a"), ["card:1", "card:2"]);
    let moved: Vec<_> = w.events()[before..].iter().filter(|e| e.correlation_id.as_deref() == Some("m1")).map(|e| e.event_type.as_str()).collect();
    assert_eq!(moved, ["collection.removed", "collection.inserted"]);
    assert!(w.events()[before..].iter().all(|e| e.correlation_id.as_deref() != Some("m3")), "a failed move commits nothing");

    // Position in a sequence, swap and reorder.
    w.submit_command(&cmd("x1", "core:collection_swap", Value::map([("collection", s("deck:a")), ("a", s("card:3")), ("b", s("card:4"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(items(&w, "deck:a"), ["card:4", "card:3"]);
    w.submit_command(&cmd("x2", "core:collection_move", Value::map([("from", s("hand:a")), ("to", s("deck:a")), ("item", s("card:1")), ("position", 1.into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(items(&w, "deck:a"), ["card:4", "card:1", "card:3"]);
    w.submit_command(&cmd("x3", "core:collection_reorder", Value::map([("collection", s("deck:a")), ("items", Value::List(vec![s("card:1"), s("card:3"), s("card:4")]))]))).unwrap();
    w.step().unwrap();
    assert_eq!(items(&w, "deck:a"), ["card:1", "card:3", "card:4"]);

    // A shuffle draws from the designated stream: same seed, same order, in another world and after a restore.
    let draws = |w: &World| w.state().rng.get("duel:shuffle").map_or(0, |r| r.draws);
    let cp = w.export_checkpoint();
    w.submit_command(&cmd("sh1", "core:collection_shuffle", Value::map([("collection", s("deck:a"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(draws(&w), 2, "a three-card shuffle draws twice from duel:shuffle");
    let shuffled = items(&w, "deck:a");
    let mut restored = World::restore(p.config(), p.content.clone(), &cp).unwrap();
    restored.submit_command(&cmd("sh1", "core:collection_shuffle", Value::map([("collection", s("deck:a"))]))).unwrap();
    restored.step().unwrap();
    assert_eq!(items(&restored, "deck:a"), shuffled);
    assert_eq!(restored.state_hash(), w.state_hash());
    // The order survives a save and restore, and a replay of the log reaches it.
    let again = World::restore(p.config(), p.content.clone(), &w.export_checkpoint()).unwrap();
    assert_eq!(items(&again, "deck:a"), shuffled);
    let replayed = World::replay(p.config(), p.content.clone(), w.command_log(), w.tick()).unwrap();
    assert_eq!(replayed.state_hash(), w.state_hash());
    // The shuffle's event says which stream, never the order.
    let ev = w.events().iter().rev().find(|e| e.event_type == "collection.shuffled").unwrap();
    assert!(ev.payload.get("items").is_none() && ev.payload.get("order").is_none());

    // Keyed and multiset instances.
    let mk = |id: &str, def: &str| cmd(id, "core:create_collection", Value::map([("id", s(id)), ("definition", s(def))]));
    w.submit_command(&mk("bag:1", "duel:bag")).unwrap();
    w.submit_command(&mk("roster:1", "duel:roster")).unwrap();
    w.step().unwrap();
    for (n, item) in [("b1", "card:2"), ("b2", "card:2"), ("b3", "card:3"), ("b4", "card:4")] {
        w.submit_command(&cmd(n, "core:collection_insert", Value::map([("collection", s("bag:1")), ("item", s(item))]))).unwrap();
    }
    w.submit_command(&cmd("k1", "core:collection_insert", Value::map([("collection", s("roster:1")), ("item", s("player:b")), ("key", s("north"))]))).unwrap();
    w.submit_command(&cmd("k2", "core:collection_insert", Value::map([("collection", s("roster:1")), ("item", s("player:a")), ("key", s("east"))]))).unwrap();
    w.submit_command(&cmd("k3", "core:collection_insert", Value::map([("collection", s("roster:1")), ("item", s("card:4")), ("key", s("east"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(items(&w, "bag:1"), ["card:2", "card:2", "card:3"], "a multiset repeats a member, bounded by its capacity");
    assert_eq!(w.command_status("b4").unwrap().code, Some(ErrorCode::PreconditionFailed));
    assert_eq!(items(&w, "roster:1"), ["player:a", "player:b"], "a keyed collection is in key order: east, north");
    assert_eq!(w.command_status("k3").unwrap().code, Some(ErrorCode::DuplicateConflict));
    w.check_invariants().unwrap();
    payloads_match_the_catalog(&w);
}

/// E3.3, ED-A008: "A retired incarnation shall not satisfy an active object reference." ED-AT-05: "Retired object
/// reference fails; persistent identity and history remain accessible."
#[test]
fn entering_a_renewing_collection_retires_the_incarnation_a_reference_names() {
    let mut w = package().instantiate(false).unwrap();
    assert_eq!(w.incarnation_of("creature:x"), 1);
    w.submit_command(&cmd("mv", "core:collection_move", Value::map([("from", s("field:1")), ("to", s("discard:1")), ("item", s("creature:x"))]))).unwrap();
    w.step().unwrap();
    ok(&w.command_status("mv").unwrap());
    assert_eq!(w.incarnation_of("creature:x"), 2);
    assert_eq!(w.validate_incarnation("creature:x", 1).unwrap_err().code, ErrorCode::InvalidTransition);
    // The persistent record and its history remain.
    assert!(w.state().entities["creature:x"].active);
    let renewed = w.events().iter().find(|e| e.event_type == "incarnation.renewed").unwrap();
    assert_eq!(renewed.payload.get("incarnation"), Some(&Value::Int(2)));
    assert_eq!(renewed.correlation_id.as_deref(), Some("mv"));
    // An operation naming the retired incarnation is refused.
    let r = w.resolve_boundary(&[open("win:1", "duel:priority"), strike("op:old", "win:1", "player:a", "acct:a", "creature:x", 1, Some(1))], None).unwrap();
    ok(&r.receipts[0]);
    assert_eq!((r.receipts[1].status, r.receipts[1].code), (Status::Failed, Some(ErrorCode::InvalidTransition)));
    assert_eq!(spark(&w, "acct:a"), 5, "a refused submission pays nothing");
}

/// E3.2: "Permit observer-specific visibility of collection existence, size, order, membership, and record fields.
/// A visible size shall not imply visible membership. Do not expose concealed order through pagination, sort order,
/// IDs, or derived values." (ED-AT-22.)
#[test]
fn a_concealed_collection_shows_others_its_size_and_never_its_order() {
    let mut w = package().instantiate(false).unwrap();
    w.submit_command(&cmd("sh", "core:collection_shuffle", Value::map([("collection", s("deck:a"))]))).unwrap();
    w.submit_command(&cmd("bag", "core:create_collection", Value::map([("id", s("bag:1")), ("definition", s("duel:bag")), ("items", Value::List(vec![s("card:3"), s("card:1")]))]))).unwrap();
    w.step().unwrap();
    let seat_a = Observer::scoped("player:a", &["duel:seat_a"]);
    let seat_b = Observer::scoped("player:b", &[]);
    let full = w.read_collection("deck:a", &seat_a).unwrap();
    assert_eq!(full.get("items").unwrap().as_list().unwrap().len(), 4);
    // The other seat sees how many, not which or in what order, through every read surface.
    let seen = w.read_collection("deck:a", &seat_b).unwrap();
    assert_eq!(seen.get("size"), Some(&Value::Int(4)));
    assert!(seen.get("items").is_none() && seen.get("members").is_none());
    let q = w.query(&Value::map([("kind", s("records")), ("collection", s("collections")), ("id", s("deck:a"))]), &seat_b).unwrap();
    assert_eq!(q.items, vec![seen.clone()]);
    let q = w.query(&Value::map([("kind", s("collection")), ("id", s("deck:a"))]), &seat_b).unwrap();
    assert_eq!(q.items, vec![seen]);
    // A multiset whose definition shows others its members shows them in canonical order.
    let bag = w.read_collection("bag:1", &seat_b).unwrap();
    assert_eq!(bag.get("members"), Some(&Value::List(vec![s("card:1"), s("card:3")])));
    // The deck's own events carry its policy: the other seat reads none of them from the journal.
    let page = w.read_events("world", 0, None, &EventFilter::default(), &seat_b, 1000).unwrap();
    assert!(page.events.iter().all(|e| !e.subject_ids.iter().any(|x| x == "deck:a")), "no event of the concealed deck leaves");
    let page = w.read_events("world", 0, None, &EventFilter::default(), &seat_a, 1000).unwrap();
    assert!(page.events.iter().any(|e| e.event_type == "collection.shuffled"));
    // What the other seat may read does not change with the concealed order: two worlds whose decks differ only in
    // order answer it the same.
    let mut other = package().instantiate(false).unwrap();
    other.submit_command(&cmd("bag", "core:create_collection", Value::map([("id", s("bag:1")), ("definition", s("duel:bag")), ("items", Value::List(vec![s("card:3"), s("card:1")]))]))).unwrap();
    other.submit_command(&cmd("ro", "core:collection_reorder", Value::map([("collection", s("deck:a")), ("items", Value::List(vec![s("card:4"), s("card:3"), s("card:2"), s("card:1")]))]))).unwrap();
    other.step().unwrap();
    assert_ne!(items(&other, "deck:a"), items(&w, "deck:a"));
    assert_eq!(other.read_collection("deck:a", &seat_b).unwrap().get("size"), w.read_collection("deck:a", &seat_b).unwrap().get("size"));
    assert_eq!(other.read_collection("bag:1", &seat_b).unwrap(), w.read_collection("bag:1", &seat_b).unwrap());
}

// ------------------------------------------------------------------------------------------------ E7.1, E7.2

/// E7.2 and ED-A017: a procedure window collects sequential choices at procedure boundaries that share a tick,
/// with increasing revisions; E7.1: pending operations resolve in the procedure's order (a stack here), a response
/// cancels a pending operation, and paid costs follow the declared disposition. ED-AT-17, ED-AT-18, ED-AT-20.
#[test]
fn a_priority_window_resolves_a_stack_of_operations_at_boundaries_that_share_a_tick() {
    let mut w = package().instantiate(false).unwrap();
    let tick = w.tick();
    let r0 = w.state().revision;
    let first = w.events().len();

    // The window opens; player:b has no priority, and a step that does not permit an operation refuses it: neither
    // changes the window or pays anything (ED-AT-18).
    let r = w
        .resolve_boundary(
            &[
                open("win:1", "duel:priority"),
                strike("op:early", "win:1", "player:b", "acct:b", "creature:x", 2, None),
                cmd("op:bad", "core:submit_operation", Value::map([("id", s("op:bad")), ("window", s("win:1")), ("actor", s("player:a")), ("operation", s("duel:bid"))])),
                strike("op:theft", "win:1", "player:a", "acct:b", "creature:x", 2, None),
            ],
            None,
        )
        .unwrap();
    ok(&r.receipts[0]);
    assert_eq!(r.receipts[1].code, Some(ErrorCode::NotAuthorised), "{}", r.receipts[1].message);
    assert_eq!(r.receipts[2].code, Some(ErrorCode::PreconditionFailed), "{}", r.receipts[2].message);
    assert_eq!(r.receipts[3].code, Some(ErrorCode::NotAuthorised), "an actor pays from its own account: {}", r.receipts[3].message);
    assert_eq!((spark(&w, "acct:a"), spark(&w, "acct:b")), (5, 5));
    assert_eq!(window_field(&w, "win:1", "passes"), Value::List(vec![]));
    assert!(w.state().rec("pending_ops", "op:early").is_none());
    assert_eq!(r.tick, tick);
    assert!(r.revision > r0);
    assert_eq!(r.waiting, ["win:1"]);

    // player:a strikes (pays 2) and passes; player:b answers with a counter (pays 1) that cancels the strike.
    let r1 = w.resolve_boundary(&[strike("op:strike", "win:1", "player:a", "acct:a", "creature:x", 2, None), pass("p1", "win:1", "player:a")], None).unwrap();
    r1.receipts.iter().for_each(ok);
    assert_eq!(spark(&w, "acct:a"), 3);
    assert_eq!(op_status(&w, "op:strike"), "waiting");
    let counter = cmd(
        "op:counter",
        "core:submit_operation",
        Value::map([("id", s("op:counter")), ("window", s("win:1")), ("actor", s("player:b")), ("operation", s("duel:counter")), ("account", s("acct:b")), ("parameters", Value::map([("target_op", s("op:strike"))]))]),
    );
    let r2 = w.resolve_boundary(&[counter, pass("p2", "win:1", "player:b")], None).unwrap();
    r2.receipts.iter().for_each(ok);
    assert_eq!(spark(&w, "acct:b"), 4);
    assert_eq!(r2.steps, 0, "a submission clears the passes: nothing resolves until both pass again");

    // Both pass: the top of the stack (the counter) resolves first and cancels the strike, which never resolves.
    // The strike's cost is kept (its class keeps it on cancellation).
    let r3 = w.resolve_boundary(&[pass("p3", "win:1", "player:a"), pass("p4", "win:1", "player:b")], None).unwrap();
    r3.receipts.iter().for_each(ok);
    assert_eq!(op_status(&w, "op:counter"), "completed");
    assert_eq!(op_status(&w, "op:strike"), "cancelled");
    assert_eq!(w.state().entities["creature:x"].attrs["endurance"], Value::Int(3), "the cancelled strike did nothing");
    assert_eq!((spark(&w, "acct:a"), spark(&w, "acct:b")), (3, 4));
    assert_eq!(r3.steps, 1);

    // Nothing is pending: two passes advance the step, two more close the window after the last step.
    let r4 = w.resolve_boundary(&[pass("p5", "win:1", "player:a"), pass("p6", "win:1", "player:b")], None).unwrap();
    assert_eq!(window_field(&w, "win:1", "step"), s("end"));
    assert_eq!(r4.steps, 1);
    let r5 = w.resolve_boundary(&[pass("p7", "win:1", "player:a"), pass("p8", "win:1", "player:b")], None).unwrap();
    assert_eq!(window_field(&w, "win:1", "status"), s("closed"));
    assert!(r5.waiting.is_empty());

    // Every boundary shared the tick; the revision rose at each, and the events tell the story in order.
    assert_eq!(w.tick(), tick);
    assert!(r0 < r.revision && r.revision < r1.revision && r1.revision < r2.revision && r2.revision < r3.revision && r3.revision < r4.revision && r4.revision < r5.revision);
    let story: Vec<String> = event_types_since(&w, first).into_iter().filter(|t| t.starts_with("operation.") || t.starts_with("window.")).collect();
    assert_eq!(
        story,
        [
            "window.opened",
            "operation.accepted",
            "window.passed",
            "operation.accepted",
            "window.passed",
            "window.passed",
            "window.passed",
            "operation.cancelled",
            "operation.completed",
            "window.passed",
            "window.passed",
            "window.advanced",
            "window.passed",
            "window.passed",
            "window.closed",
        ]
    );
    // The counter's resolution is caused by the event that accepted it.
    let accepted = w.events().iter().find(|e| e.event_type == "operation.accepted" && e.subject_ids[0] == "op:counter").unwrap().event_id.clone();
    let done = w.events().iter().find(|e| e.event_type == "operation.completed").unwrap();
    assert_eq!(done.cause_event_ids, vec![accepted]);
    // An identical retry of a request returns its receipt and changes nothing.
    let rev = w.state().revision;
    let again = w.resolve_boundary(&[pass("p8", "win:1", "player:b")], None).unwrap();
    assert_eq!(again.receipts[0], w.command_status("p8").unwrap());
    assert_eq!(w.state().revision, rev);
    w.check_invariants().unwrap();
    payloads_match_the_catalog(&w);
}

/// E7.1: "Support FIFO, LIFO, priority, and explicitly selected pending-operation ordering." Each order, declared
/// by the procedure, resolves the same three operations in its own order.
#[test]
fn each_declared_order_resolves_pending_operations_in_that_order() {
    let resolved = |order: &str| -> Vec<String> {
        let p = package_with(|v| {
            for proc_ in content_list(v, "procedures").iter_mut() {
                if let Value::Map(m) = proc_ {
                    if m.get("id") == Some(&s("duel:priority")) {
                        m.insert("order".into(), s(order));
                    }
                }
            }
        })
        .unwrap();
        let mut w = p.instantiate(false).unwrap();
        w.submit_command(&cmd("fund", "core:produce", Value::map([("account", s("acct:a")), ("resource", s("duel:spark")), ("quantity", 10.into())]))).unwrap();
        w.step().unwrap();
        w.resolve_boundary(&[open("win:o", "duel:priority")], None).unwrap();
        for (n, priority) in [("op:1", 0), ("op:2", 5), ("op:3", 1)] {
            let mut i = strike(n, "win:o", "player:a", "acct:a", "creature:y", 1, None);
            if let Value::Map(m) = &mut i.parameters {
                m.insert("priority".into(), priority.into());
            }
            ok(&w.resolve_boundary(&[i], None).unwrap().receipts[0]);
        }
        if order == "selected" {
            let r = w.resolve_boundary(&[pass("a", "win:o", "player:a"), pass("b", "win:o", "player:b")], None).unwrap();
            assert_eq!(r.steps, 0, "in selected order nothing resolves until one is named");
            let mut names = Vec::new();
            for (k, n) in ["op:3", "op:1", "op:2"].iter().enumerate() {
                let r = w.resolve_boundary(&[cmd(&format!("sel{k}"), "core:resolve_operation", Value::map([("window", s("win:o")), ("operation", s(n))]))], None).unwrap();
                ok(&r.receipts[0]);
                names.push(n.to_string());
                w.resolve_boundary(&[pass(&format!("a{k}"), "win:o", "player:a"), pass(&format!("b{k}"), "win:o", "player:b")], None).unwrap();
            }
        } else {
            w.resolve_boundary(&[pass("a", "win:o", "player:a"), pass("b", "win:o", "player:b")], Some(1)).unwrap();
            for k in 0..2 {
                w.resolve_boundary(&[pass(&format!("a{k}"), "win:o", "player:a"), pass(&format!("b{k}"), "win:o", "player:b")], None).unwrap();
            }
        }
        w.events().iter().filter(|e| e.event_type == "operation.completed").map(|e| e.subject_ids[0].clone()).collect()
    };
    assert_eq!(resolved("fifo"), ["op:1", "op:2", "op:3"]);
    assert_eq!(resolved("lifo"), ["op:3", "op:2", "op:1"]);
    assert_eq!(resolved("priority"), ["op:2", "op:3", "op:1"]);
    assert_eq!(resolved("selected"), ["op:3", "op:1", "op:2"]);
}

/// E7.2: "A window may collect sequential choices, simultaneous declarations, or pass acknowledgments. A profile
/// shall define when to ... reveal declarations". A declaration stays concealed (E8) until every eligible actor
/// has declared or passed; then all are revealed and resolve in the procedure's order. A window past its deadline
/// expires, and its open operations with it, their costs refunded as declared.
#[test]
fn simultaneous_declarations_stay_concealed_until_all_are_in_and_a_deadline_expires_the_window() {
    let mut w = package().instantiate(false).unwrap();
    let bid = |n: &str, actor: &str, acct: &str, amount: i64| {
        cmd(n, "core:submit_operation", Value::map([("id", s(n)), ("window", s("win:s")), ("actor", s(actor)), ("operation", s("duel:bid")), ("account", s(acct)), ("parameters", Value::map([("amount", amount.into())]))]))
    };
    let r = w.resolve_boundary(&[open("win:s", "duel:sealed"), bid("bid:a", "player:a", "acct:a", 7)], None).unwrap();
    r.receipts.iter().for_each(ok);
    assert_eq!(op_status(&w, "bid:a"), "proposed");
    let seat_b = Observer::scoped("player:b", &[]);
    let seen = w.read_pending_operations(&seat_b);
    assert_eq!(seen.len(), 1);
    assert!(seen[0].get("parameters").is_none() && seen[0].get("definition").is_none(), "player:b learns that player:a declared, not what");
    assert!(w.read_pending_operations(&Observer::scoped("player:a", &[]))[0].get("parameters").is_some());
    let declared = w.events().iter().rev().find(|e| e.event_type == "operation.declared").unwrap();
    assert!(declared.payload.get("parameters").is_none());
    // A second declaration by the same actor is refused.
    let again = w.resolve_boundary(&[bid("bid:a2", "player:a", "acct:a", 9)], None).unwrap();
    assert_eq!(again.receipts[0].code, Some(ErrorCode::InvalidTransition));
    // player:b declares: both are revealed and resolve in order of submission; the step was the last, so the
    // window closes.
    let r = w.resolve_boundary(&[bid("bid:b", "player:b", "acct:b", 3)], None).unwrap();
    ok(&r.receipts[0]);
    let types: Vec<String> = r.events.iter().map(|id| w.events().iter().find(|e| &e.event_id == id).unwrap().event_type.clone()).collect();
    let pos = |t: &str| types.iter().position(|x| x == t).unwrap_or(usize::MAX);
    assert!(pos("operation.revealed") < pos("duel:bid") && pos("duel:bid") < pos("window.closed"), "{types:?}");
    assert_eq!(w.events().iter().filter(|e| e.event_type == "duel:bid").count(), 2);
    assert_eq!((op_status(&w, "bid:a"), op_status(&w, "bid:b")), ("completed".to_string(), "completed".to_string()));

    // A deadline: the window opens with the procedure's deadline (5 ticks) and expires at that tick; the open
    // declaration expires and its cost (refund on cancellation) comes back.
    let mut w = package().instantiate(false).unwrap();
    let opened_at = w.tick();
    w.resolve_boundary(&[open("win:s", "duel:sealed"), bid("bid:a", "player:a", "acct:a", 7)], None).unwrap();
    assert_eq!(spark(&w, "acct:a"), 4);
    assert_eq!(window_field(&w, "win:s", "deadline_tick"), Value::Int(opened_at + 5));
    w.advance_to(opened_at + 4, None).unwrap();
    assert_eq!(window_field(&w, "win:s", "status"), s("open"));
    w.step().unwrap();
    assert_eq!(window_field(&w, "win:s", "status"), s("expired"));
    assert_eq!(op_status(&w, "bid:a"), "expired");
    assert_eq!(spark(&w, "acct:a"), 5);
    let expired = w.events().iter().find(|e| e.event_type == "window.expired").unwrap();
    assert_eq!(expired.tick, opened_at + 5);
    payloads_match_the_catalog(&w);
}

/// ED-A026 and E12.3: "A checkpoint shall contain all committed state necessary to resume a procedure." ED-AT-19
/// and ED-AT-30: a window with a pending stack saved, restored and continued reaches the receipts, events and state
/// of the uninterrupted run, and a replay of the log (boundaries included) reaches it too.
#[test]
fn a_procedure_saved_with_a_pending_stack_restores_and_replays_to_the_same_end() {
    let p = package();
    let script: Vec<Vec<Intent>> = vec![
        vec![open("win:1", "duel:priority"), strike("op:s1", "win:1", "player:a", "acct:a", "creature:y", 3, Some(1)), pass("p1", "win:1", "player:a")],
        vec![strike("op:s2", "win:1", "player:b", "acct:b", "creature:x", 1, None), pass("p2", "win:1", "player:b")],
        vec![pass("p3", "win:1", "player:a"), pass("p4", "win:1", "player:b")],
        vec![pass("p5", "win:1", "player:a"), pass("p6", "win:1", "player:b")],
    ];
    let mut whole = p.instantiate(false).unwrap();
    let mut saved = None;
    for (i, reqs) in script.iter().enumerate() {
        whole.resolve_boundary(reqs, None).unwrap();
        if i == 1 {
            assert_eq!(whole.read_pending_operations(&Observer::unrestricted("host")).len(), 2);
            saved = Some(whole.export_checkpoint());
        }
        whole.step().unwrap();
    }
    assert_eq!(op_status(&whole, "op:s2"), "completed");
    assert_eq!(op_status(&whole, "op:s1"), "completed");
    assert_eq!(whole.state().entities["creature:y"].attrs["endurance"], Value::Int(2));

    let mut resumed = World::restore(p.config(), p.content.clone(), saved.as_ref().unwrap()).unwrap();
    assert_eq!(resumed.read_pending_operations(&Observer::unrestricted("host")).len(), 2);
    resumed.step().unwrap();
    for reqs in &script[2..] {
        resumed.resolve_boundary(reqs, None).unwrap();
        resumed.step().unwrap();
    }
    assert_eq!(resumed.state_hash(), whole.state_hash());
    assert_eq!(resumed.journal_hash(), whole.journal_hash());
    for id in ["op:s1", "op:s2", "p6"] {
        assert_eq!(resumed.command_status(id).unwrap(), whole.command_status(id).unwrap());
    }
    // The log holds each boundary as one accepted input; a replay from the start reaches the same end.
    assert_eq!(whole.command_log().iter().filter(|i| i.action_type == world::RESOLVE_BOUNDARY).count(), 4);
    let replayed = World::replay(p.config(), p.content.clone(), whole.command_log(), whole.tick()).unwrap();
    assert_eq!(replayed.state_hash(), whole.state_hash());
    assert_eq!(replayed.journal_hash(), whole.journal_hash());
    // A replay from the checkpoint with the log after it reaches it as well.
    let tail: Vec<Intent> = whole.command_log().iter().filter(|i| i.parameters.get("revision_before").and_then(Value::as_int).map_or(true, |r| r >= resumed_revision(saved.as_ref().unwrap()))).cloned().collect();
    let from_cp = World::replay_from(p.config(), p.content.clone(), saved.as_ref().unwrap(), &tail, whole.tick()).unwrap();
    assert_eq!(from_cp.state_hash(), whole.state_hash());
}

fn resumed_revision(cp: &Value) -> i64 {
    cp.get("revision").and_then(Value::as_int).unwrap()
}

/// E7.1: "Revalidate relevant conditions at resolution. Retain the distinction between failure of an operation and
/// a successful operation with an unfavorable outcome." A pending operation whose target became a new incarnation
/// fails at resolution: nothing of it is applied and its paid cost stays paid.
#[test]
fn a_pending_operation_is_revalidated_when_it_resolves() {
    let mut w = package().instantiate(false).unwrap();
    w.resolve_boundary(&[open("win:1", "duel:priority"), strike("op:s", "win:1", "player:a", "acct:a", "creature:x", 1, Some(1))], None).unwrap();
    assert_eq!(spark(&w, "acct:a"), 3);
    w.submit_command(&cmd("mv", "core:collection_move", Value::map([("from", s("field:1")), ("to", s("discard:1")), ("item", s("creature:x"))]))).unwrap();
    w.step().unwrap();
    let r = w.resolve_boundary(&[pass("p1", "win:1", "player:a"), pass("p2", "win:1", "player:b")], None).unwrap();
    assert_eq!(r.steps, 1);
    assert_eq!(op_status(&w, "op:s"), "failed");
    let failed = w.events().iter().find(|e| e.event_type == "operation.failed").unwrap();
    assert_eq!(failed.payload.get("code"), Some(&s("INVALID_TRANSITION")));
    assert_eq!(w.state().entities["creature:x"].attrs["endurance"], Value::Int(3));
    assert_eq!(spark(&w, "acct:a"), 3, "a failed resolution refunds nothing automatically (E5.2)");
}

/// ED-A017: the base step and advance_to behaviour is unchanged; a boundary refuses a request that is not a
/// procedure operation, and a world whose content declares no procedure has no boundary.
#[test]
fn a_boundary_accepts_only_procedure_requests_and_needs_a_procedure() {
    let mut w = package().instantiate(false).unwrap();
    let r = w.resolve_boundary(&[cmd("x", "core:set_attr", Value::map([("entity", s("creature:x")), ("key", s("endurance")), ("value", 9.into())]))], None).unwrap();
    assert_eq!((r.receipts[0].status, r.receipts[0].code), (Status::Rejected, Some(ErrorCode::InvalidSchema)));
    assert_eq!(w.state().entities["creature:x"].attrs["endurance"], Value::Int(3));
    // An actor acts for itself: a request whose actor_ref names another is refused.
    let mut forged = pass("f", "win:1", "player:a");
    forged.actor_ref = Some("player:b".into());
    let r = w.resolve_boundary(&[open("win:1", "duel:priority"), forged], None).unwrap();
    assert_eq!(r.receipts[1].code, Some(ErrorCode::NotAuthorised));
    let mut bare = WorldPackage::new("duel:bare", "1.0.0", "bare", 1, DomainProfile::Minimal).unwrap();
    bare.content.add_resource("duel:spark").unwrap();
    let mut b = bare.instantiate(false).unwrap();
    assert_eq!(b.resolve_boundary(&[], None).unwrap_err().code, ErrorCode::MissingCapability);
}

/// ED-AT-21: "Graph request cannot bypass authoritative operation restrictions." (ED-A018: OMEN "shall not
/// independently authorize a world operation that fails the EDICT rule evaluator"; E5.2 stage 3: "Evaluate
/// authoritative preconditions and applicable restrictions.") A request issued by a narrative graph meets the same
/// active restriction rules as any other, whether it asks for a content action, a core command or a procedure
/// operation, and is let through once the restriction is withdrawn.
#[test]
fn an_active_restriction_refuses_a_graph_request_by_every_route() {
    let mut w = package().instantiate(false).unwrap();
    let rule = |id: &str, ty: &str, target: Option<&str>| {
        let mut p = vec![("id", s(id)), ("kind", s("restriction")), ("event_type", s(ty))];
        if let Some(t) = target {
            p.push(("target", s(t)));
        }
        cmd(&format!("on:{id}"), "core:activate_rule", Value::map(p))
    };
    let graph = |mut i: Intent, actor: &str| {
        i.issuer_id = "omen:graph".into();
        i.actor_ref = Some(actor.into());
        i
    };
    let direct_strike = |n: &str, actor: &str| graph(cmd(n, "duel:strike", Value::map([("target", s("creature:x")), ("amount", 1.into())])), actor);
    let set = |n: &str, actor: &str| graph(cmd(n, "core:set_attr", Value::map([("entity", s("creature:y")), ("key", s("endurance")), ("value", 4.into())])), actor);
    let endurance = |w: &World, e: &str| w.state().entities[e].attrs["endurance"].clone();
    for i in [rule("rule:truce", "duel:strike", None), rule("rule:bound", "core:set_attr", Some("player:a"))] {
        w.submit_command(&i).unwrap();
    }
    w.step().unwrap();

    // A content action and a core command, each asked for by the graph on an actor's behalf.
    w.submit_command(&direct_strike("g1", "player:a")).unwrap();
    w.submit_command(&set("g2", "player:a")).unwrap();
    w.submit_command(&set("g3", "player:b")).unwrap();
    w.step().unwrap();
    let code = |w: &World, id: &str| w.command_status(id).unwrap().code;
    assert_eq!((code(&w, "g1"), code(&w, "g2")), (Some(ErrorCode::PreconditionFailed), Some(ErrorCode::PreconditionFailed)));
    ok(&w.command_status("g3").unwrap());
    assert_eq!((endurance(&w, "creature:x"), endurance(&w, "creature:y")), (Value::Int(3), Value::Int(4)), "only the unrestricted actor's write landed");

    // A procedure operation the graph submits at a boundary.
    let r = w.resolve_boundary(&[graph(open("win:1", "duel:priority"), "player:a"), graph(strike("op:g4", "win:1", "player:a", "acct:a", "creature:x", 1, None), "player:a")], None).unwrap();
    ok(&r.receipts[0]);
    assert_eq!(r.receipts[1].code, Some(ErrorCode::PreconditionFailed), "{}", r.receipts[1].message);
    assert_eq!((op_status(&w, "op:g4"), spark(&w, "acct:a")), (String::new(), 5), "nothing was accepted or paid");

    // Withdrawn, the restriction no longer refuses the same request.
    w.submit_command(&cmd("off", "core:deactivate_rule", Value::map([("id", s("rule:truce"))]))).unwrap();
    w.step().unwrap();
    w.submit_command(&direct_strike("g5", "player:a")).unwrap();
    w.step().unwrap();
    ok(&w.command_status("g5").unwrap());
    assert_eq!(endurance(&w, "creature:x"), Value::Int(2));
}

// ------------------------------------------------------------------------------------------------ E6

/// ED-A015: "A stabilization rule shall specify its evaluation boundary, condition, effects, priority or
/// simultaneous group, and termination policy. Reevaluate affected conditions after each stabilization group.
/// Continue until no mandatory stabilization rule applies". ED-AT-14: mandatory effects complete before the next
/// window step; ED-AT-16: the reaction to it applies once.
#[test]
fn stabilization_settles_a_boundary_before_it_ends_and_its_reaction_applies_once() {
    let mut w = package().instantiate(false).unwrap();
    w.resolve_boundary(&[open("win:1", "duel:priority"), strike("op:s", "win:1", "player:a", "acct:a", "creature:y", 5, None)], None).unwrap();
    let r = w.resolve_boundary(&[pass("p1", "win:1", "player:a"), pass("p2", "win:1", "player:b")], None).unwrap();
    assert_eq!(op_status(&w, "op:s"), "completed");
    // In the same boundary: the creature at zero left the field for the discard, became a new incarnation, and the
    // reaction to its fall ran once.
    assert_eq!(items(&w, "field:1"), ["creature:x"]);
    assert_eq!(items(&w, "discard:1"), ["creature:y"]);
    assert_eq!(w.incarnation_of("creature:y"), 2);
    let ids: std::collections::BTreeSet<&String> = r.events.iter().collect();
    let in_boundary: Vec<&nexus::Event> = w.events().iter().filter(|e| ids.contains(&e.event_id)).map(|e| &**e).collect();
    assert_eq!(in_boundary.iter().filter(|e| e.event_type == "stabilization.applied").count(), 1);
    assert_eq!(in_boundary.iter().filter(|e| e.event_type == "duel:fallen").count(), 1);
    let applied = in_boundary.iter().position(|e| e.event_type == "stabilization.applied").unwrap();
    let completed = in_boundary.iter().position(|e| e.event_type == "operation.completed").unwrap();
    assert!(completed < applied, "the operation resolves, then the boundary stabilizes");
    assert!(w.events().iter().filter(|e| e.event_type == "duel:fallen").count() == 1);
    w.step().unwrap();
    assert_eq!(w.events().iter().filter(|e| e.event_type == "duel:fallen").count(), 1, "the next tick does not apply it again");

    // A derived value counts: a rule instance adds 2 to creature:x's endurance, so a strike of 4 leaves it at 1
    // derived (base -1) and it stays; when the rule is deactivated at a tick, the tick's stabilization removes it.
    w.submit_command(&cmd("ra", "core:activate_rule", Value::map([("id", s("rule:ward")), ("kind", s("derived_modifier")), ("target", s("creature:x")), ("field", s("endurance")), ("value", 2.into())]))).unwrap();
    w.step().unwrap();
    ok(&w.command_status("ra").unwrap());
    w.resolve_boundary(&[pass("p3", "win:1", "player:a"), pass("p4", "win:1", "player:b")], None).unwrap(); // to step end
    w.submit_command(&cmd("hit", "core:set_attr", Value::map([("entity", s("creature:x")), ("key", s("endurance")), ("value", (-1).into())]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.compute_derived("creature:x", "endurance", -1), 1);
    assert_eq!(items(&w, "field:1"), ["creature:x"]);
    w.submit_command(&cmd("rd", "core:deactivate_rule", Value::map([("id", s("rule:ward"))]))).unwrap();
    let t = w.step().unwrap().tick;
    assert!(items(&w, "field:1").is_empty());
    let applied = w.events().iter().rev().find(|e| e.event_type == "stabilization.applied").unwrap();
    assert_eq!((applied.tick, applied.payload.get("entity")), (t, Some(&s("creature:x"))));
    w.check_invariants().unwrap();
    payloads_match_the_catalog(&w);
}

/// ED-A015 and ED-A027: "If a mandatory stabilization process reaches its limit, do not expose an invalid final
/// state or advance to unrelated decisions. Abort the uncommitted unit". ED-AT-15: a boundary, and a tick, whose
/// stabilization never settles are refused whole: state, journal, revision and streams are as they were.
#[test]
fn a_stabilization_that_never_settles_aborts_the_boundary_or_the_tick() {
    let p = package_with(|v| {
        content_list(v, "stabilization").push(
            json::parse(
                r#"{"id": "duel:flicker", "boundary": "both", "group": 1, "entity_type": "duel:creature", "max_iterations": 3,
                    "condition": {"op": "eq", "args": [{"attr": {"entity": {"event_field": "entity"}, "key": "endurance"}}, 7]},
                    "effects": [{"type": "core:set_attr", "args": {"entity": {"event_field": "entity"}, "key": "endurance",
                                 "value": {"op": "add", "args": [7, {"rand": {"stream": "duel:flicker", "bound": 1}}]}}}]}"#,
            )
            .unwrap(),
        )
    })
    .unwrap();
    let mut w = p.instantiate(false).unwrap();
    w.resolve_boundary(&[open("win:1", "duel:priority"), strike("op:s", "win:1", "player:a", "acct:a", "creature:x", -4, None)], None).unwrap();
    let before = (w.state_hash(), w.journal_hash(), w.state().revision, w.events().len());
    let e = w.resolve_boundary(&[pass("p1", "win:1", "player:a"), pass("p2", "win:1", "player:b")], None).unwrap_err();
    assert_eq!(e.code, ErrorCode::WorkLimitReached, "{}", e.message);
    assert!(e.message.contains("duel:flicker"));
    assert_eq!((w.state_hash(), w.journal_hash(), w.state().revision, w.events().len()), before);
    assert_eq!(op_status(&w, "op:s"), "waiting");
    assert!(w.state().rng.get("duel:flicker").is_none(), "no draw survives the abort");
    // The same rule at a tick: the tick is refused and rolled back.
    w.submit_command(&cmd("seven", "core:set_attr", Value::map([("entity", s("creature:y")), ("key", s("endurance")), ("value", 7.into())]))).unwrap();
    let (hash, tick) = (w.state_hash(), w.tick());
    assert_eq!(w.step().unwrap_err().code, ErrorCode::WorkLimitReached);
    assert_eq!((w.state_hash(), w.tick()), (hash, tick));
}

/// E6: "Storage invariants must hold at every commitment boundary." A content invariant refuses the transaction
/// that would break it, leaving state and journal as they were, and holds at every committed tick.
#[test]
fn a_content_invariant_refuses_the_transaction_that_would_break_it() {
    let mut w = package().instantiate(false).unwrap();
    let events = w.events().len();
    w.submit_command(&cmd("big", "core:set_attr", Value::map([("entity", s("creature:x")), ("key", s("endurance")), ("value", 11.into())]))).unwrap();
    w.submit_command(&cmd("fine", "core:set_attr", Value::map([("entity", s("creature:y")), ("key", s("endurance")), ("value", 10.into())]))).unwrap();
    w.step().unwrap();
    let r = w.command_status("big").unwrap();
    assert_eq!((r.status, r.code), (Status::Failed, Some(ErrorCode::InvalidTransition)), "{}", r.message);
    assert!(r.message.contains("duel:endurance_cap") && r.message.contains("creature:x"), "{}", r.message);
    ok(&w.command_status("fine").unwrap());
    assert_eq!(w.state().entities["creature:x"].attrs["endurance"], Value::Int(3));
    assert_eq!(w.events()[events..].iter().filter(|e| e.event_type == "entity.attribute_set").count(), 1);
    w.check_invariants().unwrap();
    // A pending operation whose resolution would break it fails; the boundary goes on.
    w.resolve_boundary(&[open("win:1", "duel:priority"), strike("op:s", "win:1", "player:a", "acct:a", "creature:x", -20, None)], None).unwrap();
    w.resolve_boundary(&[pass("p1", "win:1", "player:a"), pass("p2", "win:1", "player:b")], None).unwrap();
    assert_eq!(op_status(&w, "op:s"), "failed");
    assert_eq!(w.state().entities["creature:x"].attrs["endurance"], Value::Int(3));
}

// ------------------------------------------------------------------------------------------------ loading

/// E12.2: "Validate reference types, authority, rule dependencies, lifecycle transitions, procedure gates, operation
/// bounds, and visibility before loading a pack." Each invalid definition is refused at load, naming itself.
#[test]
fn invalid_definitions_are_refused_when_the_package_loads() {
    let refuse = |section: &str, def: &str, code: ErrorCode, says: &str| {
        let e = package_with(|v| content_list(v, section).push(json::parse(def).unwrap())).err().unwrap_or_else(|| panic!("{def} loaded"));
        assert_eq!(e.code, code, "{def}: {}", e.message);
        assert!(e.message.contains(says), "{def}: {}", e.message);
    };
    refuse("collections", r#"{"id": "duel:bad1", "kind": "heap"}"#, ErrorCode::InvalidSchema, "duel:bad1");
    refuse("collections", r#"{"id": "duel:bad2", "kind": "set", "mutations": ["shuffle"]}"#, ErrorCode::InvalidSchema, "canonical order");
    refuse("collections", r#"{"id": "duel:bad3", "kind": "multiset"}"#, ErrorCode::InvalidSchema, "capacity");
    refuse("collections", r#"{"id": "duel:bad4", "kind": "sequence", "mutations": ["teleport"]}"#, ErrorCode::InvalidSchema, "teleport");
    refuse("collections", r#"{"id": "duel:bad5", "kind": "set", "others": "everything"}"#, ErrorCode::InvalidSchema, "others");
    refuse("collections", r#"{"id": "duel:deck", "kind": "set"}"#, ErrorCode::DuplicateConflict, "duel:deck");
    refuse("procedures", r#"{"id": "duel:p1", "steps": [{"id": "s", "operations": [{"action": "duel:nothing"}]}]}"#, ErrorCode::UnknownReference, "duel:nothing");
    refuse("procedures", r#"{"id": "duel:p2", "steps": [{"id": "s", "operations": [{"action": "duel:bid", "cost": [{"resource": "duel:gold", "quantity": 1}]}]}]}"#, ErrorCode::UnknownReference, "duel:gold");
    refuse("procedures", r#"{"id": "duel:p3", "order": "random", "steps": [{"id": "s"}]}"#, ErrorCode::InvalidSchema, "order");
    refuse("procedures", r#"{"id": "duel:p4", "steps": []}"#, ErrorCode::InvalidSchema, "steps");
    refuse("stabilization", r#"{"id": "duel:s1", "entity_type": "duel:creature", "condition": true, "effects": [{"type": "core:explode"}]}"#, ErrorCode::InvalidSchema, "core:explode");
    refuse("stabilization", r#"{"id": "duel:s2", "entity_type": "duel:creature", "condition": true, "effects": [{"type": "core:emit", "args": {"event_type": "x"}}], "on_limit": "suspend"}"#, ErrorCode::MissingCapability, "suspend");
    refuse("stabilization", r#"{"id": "duel:s3", "entity_type": "duel:creature", "condition": true, "effects": [{"type": "core:emit", "args": {"event_type": "x"}}], "max_iterations": 0}"#, ErrorCode::InvalidSchema, "max_iterations");
    refuse("invariants", r#"{"id": "duel:i1", "entity_type": "duel:creature"}"#, ErrorCode::InvalidSchema, "condition");
    refuse("invariants", r#"{"id": "duel:i2", "condition": {"op": "frobnicate", "args": []}}"#, ErrorCode::InvalidSchema, "frobnicate");
    // A command naming a definition the content does not declare is refused when it is applied.
    let mut w = package().instantiate(false).unwrap();
    w.submit_command(&cmd("c", "core:create_collection", Value::map([("id", s("pile:1")), ("definition", s("duel:pile"))]))).unwrap();
    w.step().unwrap();
    assert_eq!(w.command_status("c").unwrap().code, Some(ErrorCode::UnknownReference));
}

/// The sections are optional (rule 1): the package round-trips with them, content without them has the manifest
/// it had before they existed, and such a world runs as before.
#[test]
fn the_sections_round_trip_and_content_without_them_is_unchanged() {
    let p = package();
    let text = json::encode(&p.to_value());
    let q = WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(p.package_hash(), q.package_hash());
    assert_eq!(p.instantiate(false).unwrap().state_hash(), q.instantiate(false).unwrap().state_hash());
    let manifest = p.content.manifest();
    for k in ["collections", "procedures", "stabilization", "invariants"] {
        assert!(manifest.get(k).is_some(), "{k}");
    }
    let mut plain = Content::new();
    plain.add_resource("duel:spark").unwrap();
    let m = plain.manifest();
    for k in ["collections", "procedures", "stabilization", "invariants"] {
        assert!(m.get(k).is_none(), "{k} is left out when empty");
    }
    assert_eq!(json::encode(&m), r#"{"resources":["duel:spark"],"rules":[]}"#);
}

/// The instances can be written as initial records, which say what exists (`initial_records`: `collections`,
/// `active_rules`, `windows`, after the `entities` and `accounts` they name): the world is the one the setup
/// commands build, and it runs the same.
#[test]
fn collection_instances_rule_instances_and_windows_load_as_initial_records() {
    let ward = Value::map([("id", s("rule:ward")), ("kind", s("derived_modifier")), ("target", s("creature:x")), ("field", s("endurance")), ("value", 2.into())]);
    let window = Value::map([("id", s("win:1")), ("procedure", s("duel:priority")), ("actors", Value::List(vec![s("player:a"), s("player:b")]))]);
    let mut commands = package();
    commands.setup.push(cmd("s:17", "core:activate_rule", ward.clone()));
    commands.setup.push(cmd("s:18", "core:open_window", window.clone()));

    let mut doc = json::parse(DUEL).unwrap();
    if let Value::Map(m) = &mut doc {
        let setup = m["setup"].as_list().unwrap().to_vec();
        let of = |ty: &str| -> Vec<Value> { setup.iter().filter(|c| c.get("action_type") == Some(&s(ty))).map(|c| c.get("parameters").unwrap().clone()).collect() };
        let accounts: Vec<Value> = of("core:create_account")
            .into_iter()
            .map(|mut a| {
                if let Value::Map(am) = &mut a {
                    am.insert("balances".into(), Value::map([("duel:spark", 5.into())]));
                }
                a
            })
            .collect();
        m.insert(
            "initial_records".into(),
            Value::map([
                ("entities", Value::List(of("core:create_entity"))),
                ("accounts", Value::List(accounts)),
                ("collections", Value::List(of("core:create_collection"))),
                ("active_rules", Value::List(vec![ward])),
                ("windows", Value::List(vec![window])),
            ]),
        );
        m.insert("setup".into(), Value::List(vec![]));
    }
    let records = WorldPackage::from_value(&doc).unwrap();
    let ids: Vec<String> = records.commands().iter().map(|c| c.operation_id.clone()).collect();
    assert!(ids.contains(&"initial:collections:deck:a".to_string()) && ids.contains(&"initial:windows:win:1".to_string()));
    let pos = |id: &str| ids.iter().position(|x| x == id).unwrap();
    assert!(pos("initial:entities:card:1") < pos("initial:collections:deck:a") && pos("initial:collections:deck:a") < pos("initial:windows:win:1"));
    let text = json::encode(&records.to_value());
    assert_eq!(WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap().package_hash(), records.package_hash());

    let (mut a, mut b) = (commands.instantiate(false).unwrap(), records.instantiate(false).unwrap());
    for coll in ["deck:a", "hand:a", "field:1", "discard:1"] {
        assert_eq!(items(&a, coll), items(&b, coll), "{coll}");
    }
    assert_eq!(a.active_rules(), b.active_rules());
    for f in ["procedure", "step", "actors", "status", "priority"] {
        assert_eq!(window_field(&a, "win:1", f), window_field(&b, "win:1", f), "{f}");
    }
    assert_eq!((spark(&a, "acct:a"), spark(&b, "acct:a")), (5, 5));
    // And it runs the same: a strike resolves against the derived endurance the rule instance gives.
    for w in [&mut a, &mut b] {
        w.resolve_boundary(&[strike("op:s", "win:1", "player:a", "acct:a", "creature:x", 4, None), pass("p1", "win:1", "player:a"), pass("p2", "win:1", "player:b")], None).unwrap();
        assert_eq!(op_status(w, "op:s"), "completed");
        assert_eq!(items(w, "field:1"), ["creature:x", "creature:y"], "3 - 4 + 2 = 1: it stays");
    }
}

// ------------------------------------------------------------------------------------------------ sparse time

/// BA-CAR-001 ED-02.T2 and T3 with the new parts: an open window's deadline is a boundary sparse advancement stops
/// at, and a tick-boundary stabilization rule that reads the tick or draws forces tick-by-tick advancement.
#[test]
fn sparse_advancement_stops_at_a_window_deadline_and_falls_back_for_a_stabilization_that_draws() {
    let run = |sparse: bool| {
        let p = package();
        let mut cfg = p.config();
        cfg.sparse_advancement = sparse;
        let mut w = World::create(cfg, p.content.clone()).unwrap();
        for c in p.commands() {
            w.submit_command(&c).unwrap();
        }
        w.step().unwrap();
        w.resolve_boundary(&[open("win:s", "duel:sealed")], None).unwrap();
        let r = w.advance_to(40, None).unwrap();
        (w, r)
    };
    let (sparse, rs) = run(true);
    let (reference, rr) = run(false);
    assert_eq!(sparse.state_hash(), reference.state_hash());
    assert_eq!(sparse.journal_hash(), reference.journal_hash());
    let expired = sparse.events().iter().find(|e| e.event_type == "window.expired").unwrap();
    assert_eq!(expired.tick, 6);
    assert!(rs.executed < rr.executed, "sparse {} executed against {}", rs.executed, rr.executed);
    assert!(rs.executed <= 3, "the deadline tick and the tick after it: {}", rs.executed);

    // A stabilization rule at the tick boundary whose condition draws: every tick runs.
    let p = package_with(|v| {
        content_list(v, "stabilization").push(
            json::parse(
                r#"{"id": "duel:omen", "boundary": "tick", "group": 2, "entity_type": "duel:creature", "max_iterations": 1,
                    "condition": {"op": "eq", "args": [{"rand": {"stream": "duel:omen", "bound": 1000000}}, -1]},
                    "effects": [{"type": "core:emit", "args": {"event_type": "duel:omen"}}]}"#,
            )
            .unwrap(),
        )
    })
    .unwrap();
    let mut cfg = p.config();
    cfg.sparse_advancement = true;
    let mut w = World::create(cfg, p.content.clone()).unwrap();
    for c in p.commands() {
        w.submit_command(&c).unwrap();
    }
    w.step().unwrap();
    let r = w.advance_to(21, None).unwrap();
    assert_eq!((r.steps, r.executed), (20, 20));
    assert_eq!(w.state().rng["duel:omen"].draws, 2 * 21, "two creatures, one draw each, every tick");

    // A content invariant that reads the tick: the reference path refuses the tick at which it stops holding, and
    // so does the sparse path, which does not cross it.
    let p = package_with(|v| content_list(v, "invariants").push(json::parse(r#"{"id": "duel:curfew", "condition": {"op": "lt", "args": [{"event_field": "$tick"}, 9]}}"#).unwrap())).unwrap();
    for sparse in [true, false] {
        let mut cfg = p.config();
        cfg.sparse_advancement = sparse;
        let mut w = World::create(cfg, p.content.clone()).unwrap();
        for c in p.commands() {
            w.submit_command(&c).unwrap();
        }
        w.step().unwrap();
        let e = w.advance_to(20, None).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidTransition, "{}", e.message);
        assert_eq!(w.tick(), 8, "sparse {sparse}: the tick that breaks it is refused, not crossed");
    }
}

/// EDICT 12.1 under a procedure: with `duel:spark` expiring 20 ticks after each credit, an operation's cost is a
/// debit that takes the credit that expires first, and the refund of a declaration whose window expired is a fresh
/// credit expiring 20 ticks after the refund. Each quantity expires at its own tick with `resource.expired`.
#[test]
fn an_expiring_cost_is_paid_from_the_oldest_credit_and_its_refund_is_a_fresh_credit() {
    let mut w = package_with(|v| content_list(v, "resource_defs").push(json::parse(r#"{"id": "duel:spark", "expiry_ticks": 20}"#).unwrap()))
        .unwrap()
        .instantiate(false)
        .unwrap();
    let credited = w.events().iter().find(|e| e.event_type == "resource.produced" && e.payload.get("account") == Some(&s("acct:a"))).unwrap().tick;
    let opened_at = w.tick();
    let bid = cmd("bid:a", "core:submit_operation", Value::map([("id", s("bid:a")), ("window", s("win:s")), ("actor", s("player:a")), ("operation", s("duel:bid")), ("account", s("acct:a")), ("parameters", Value::map([("amount", 7.into())]))]));
    w.resolve_boundary(&[open("win:s", "duel:sealed"), bid], None).unwrap().receipts.iter().for_each(ok);
    assert_eq!(spark(&w, "acct:a"), 4);
    assert_eq!(w.state().accounts["acct:a"].expiring["duel:spark"], vec![(credited + 20, 4)]);
    w.advance_to(opened_at + 5, None).unwrap();
    assert_eq!(op_status(&w, "bid:a"), "expired");
    assert_eq!(spark(&w, "acct:a"), 5, "the cost came back");
    assert_eq!(w.state().accounts["acct:a"].expiring["duel:spark"], vec![(credited + 20, 4), (opened_at + 25, 1)]);
    w.advance_to(credited + 20, None).unwrap();
    assert_eq!((spark(&w, "acct:a"), spark(&w, "acct:b")), (1, 0));
    w.advance_to(opened_at + 25, None).unwrap();
    assert_eq!(spark(&w, "acct:a"), 0);
    let expired: Vec<(i64, String, i64)> = w
        .events()
        .iter()
        .filter(|e| e.event_type == "resource.expired")
        .map(|e| (e.tick, e.payload.get("account").and_then(Value::as_str).unwrap().to_string(), e.payload.get("quantity").and_then(Value::as_int).unwrap()))
        .collect();
    assert_eq!(expired, vec![(credited + 20, "acct:a".to_string(), 4), (credited + 20, "acct:b".to_string(), 5), (opened_at + 25, "acct:a".to_string(), 1)]);
    w.check_invariants().unwrap();
    payloads_match_the_catalog(&w);
}

// ------------------------------------------------------------------------------------------------ E7.1 reserved cost

/// The duel package with a procedure whose strike reserves its cost: `duel:reserved` resolves first in first out and
/// its window expires 4 ticks after it opens.
fn reserved_package() -> WorldPackage {
    package_with(|v| {
        content_list(v, "procedures").push(
            json::parse(
                r#"{"id": "duel:reserved", "selection": "sequential", "order": "fifo", "deadline_ticks": 4,
                    "steps": [{"id": "main", "operations": [
                      {"action": "duel:strike", "cost": [{"resource": "duel:spark", "quantity": 2}], "cost_policy": "reserve"}
                    ]}]}"#,
            )
            .unwrap(),
        )
    })
    .unwrap()
}

/// (balance, reserved, available) of an account's spark.
fn sparks(w: &World, acct: &str) -> (i64, i64, i64) {
    let a = &w.state().accounts[acct];
    (a.balance("duel:spark"), a.reserved.get("duel:spark").copied().unwrap_or(0), a.available("duel:spark"))
}

/// Addendum 01 E7.1: "Each operation shall contain ... cost and reservation disposition"; E5.2 stage 4: "Compute
/// modified costs and reserve or pay them according to domain policy."; E7.4: "At an authorized boundary, commit a
/// pending-operation record and its required resources, then release the transaction."; spec 12.2: "A settlement
/// shall consume the associated reservation. Release unused reservations on cancellation or expiry." An operation
/// class loaded from package JSON reserves its cost at acceptance, the reservation is settled when the operation
/// resolves, released when it is cancelled and when its window expires, and a checkpoint taken while it is reserved
/// restores and goes on to the same balances and state.
#[test]
fn a_reserved_cost_is_held_at_acceptance_settled_at_resolution_and_released_on_cancel_and_expiry() {
    let mut w = reserved_package().instantiate(false).unwrap();
    assert_eq!(sparks(&w, "acct:a"), (5, 0, 5));
    w.resolve_boundary(&[open("win:r", "duel:reserved")], None).unwrap().receipts.iter().for_each(ok);

    // Acceptance: the cost is reserved, not paid.
    let r = w.resolve_boundary(&[strike("op:r1", "win:r", "player:a", "acct:a", "creature:x", 1, None)], None).unwrap();
    r.receipts.iter().for_each(ok);
    assert_eq!(sparks(&w, "acct:a"), (5, 2, 3), "balance unchanged, two reserved, three available");
    let rec = w.state().rec("pending_ops", "op:r1").unwrap().clone();
    assert_eq!((rec.get("cost_policy"), op_status(&w, "op:r1").as_str()), (Some(&s("reserve")), "waiting"));
    assert!(event_types_since(&w, w.events().len() - r.events.len()).contains(&"resource.reserved".to_string()));
    w.check_invariants().unwrap();

    // A second strike reserves two more; a third would exceed what is available and is refused, reserving nothing.
    w.resolve_boundary(&[strike("op:r2", "win:r", "player:a", "acct:a", "creature:y", 1, None)], None).unwrap().receipts.iter().for_each(ok);
    assert_eq!(sparks(&w, "acct:a"), (5, 4, 1));
    let refused = w.resolve_boundary(&[strike("op:r3", "win:r", "player:a", "acct:a", "creature:y", 1, None)], None).unwrap();
    assert_eq!(refused.receipts[0].code, Some(ErrorCode::InsufficientResource), "{}", refused.receipts[0].message);
    assert_eq!(sparks(&w, "acct:a"), (5, 4, 1));
    assert!(w.state().rec("pending_ops", "op:r3").is_none());

    // A checkpoint with two reserved costs pending; the restored world goes on beside the original.
    let cfg = WorldConfig::new("duel", 41);
    let mut cfg = cfg;
    cfg.profile = DomainProfile::AbstractRules;
    let mut restored = World::restore(cfg, w.content().clone(), &w.export_checkpoint()).unwrap();
    assert_eq!((restored.state_hash(), sparks(&restored, "acct:a")), (w.state_hash(), (5, 4, 1)));

    for world in [&mut w, &mut restored] {
        // Cancellation releases the reservation: the balance is unchanged and the quantity is available again.
        let c = world.resolve_boundary(&[cmd("c:r2", "core:cancel_operation", Value::map([("operation", s("op:r2"))]))], None).unwrap();
        c.receipts.iter().for_each(ok);
        assert_eq!(op_status(world, "op:r2"), "cancelled");
        assert_eq!(sparks(world, "acct:a"), (5, 2, 3), "op:r2's reservation was released");
        let cancelled = world.events().iter().rev().find(|e| e.event_type == "operation.cancelled").unwrap();
        assert_eq!(cancelled.payload.get("refunded"), Some(&Value::Bool(true)));

        // Resolution settles the reservation: the reserved quantity is consumed.
        let res = world.resolve_boundary(&[pass("rp1", "win:r", "player:a"), pass("rp2", "win:r", "player:b")], None).unwrap();
        res.receipts.iter().for_each(ok);
        assert_eq!(op_status(world, "op:r1"), "completed");
        assert_eq!(world.state().entities["creature:x"].attrs["endurance"], Value::Int(2), "the strike resolved");
        assert_eq!(sparks(world, "acct:a"), (3, 0, 3), "two consumed from the reservation; nothing left reserved");
        world.check_invariants().unwrap();

        // Expiry releases: a strike reserved, then the window's deadline passes with it waiting.
        world.resolve_boundary(&[strike("op:r4", "win:r", "player:a", "acct:a", "creature:y", 1, None)], None).unwrap().receipts.iter().for_each(ok);
        assert_eq!(sparks(world, "acct:a"), (3, 2, 1));
        let deadline = window_field(world, "win:r", "deadline_tick").as_int().unwrap();
        world.advance_to(deadline, None).unwrap();
        assert_eq!(window_field(world, "win:r", "status"), s("expired"));
        assert_eq!(op_status(world, "op:r4"), "expired");
        assert_eq!(sparks(world, "acct:a"), (3, 0, 3), "op:r4's reservation was released when its window expired");
        assert_eq!(world.state().entities["creature:y"].attrs["endurance"], Value::Int(5), "the expired strike did nothing");
        world.check_invariants().unwrap();
    }
    assert_eq!(restored.state_hash(), w.state_hash(), "the restored world settled and released the same way");
    assert_eq!(restored.journal_hash(), w.journal_hash());
}

/// The cost policy is validated when the package loads: an unknown policy, and a refund policy on a reserved cost
/// (released on cancellation by spec 12.2), are refused before the world runs.
#[test]
fn an_invalid_cost_policy_is_refused_when_the_package_loads() {
    for (op, needle) in [
        (r#"{"action": "duel:strike", "cost": [{"resource": "duel:spark", "quantity": 2}], "cost_policy": "borrow"}"#, "cost_policy is pay or reserve"),
        (r#"{"action": "duel:strike", "cost": [{"resource": "duel:spark", "quantity": 2}], "cost_policy": "reserve", "on_cancel": "keep"}"#, "on_cancel applies to a paid cost"),
    ] {
        let e = package_with(|v| {
            content_list(v, "procedures").push(json::parse(&format!(r#"{{"id": "duel:bad", "selection": "sequential", "order": "fifo", "steps": [{{"id": "main", "operations": [{op}]}}]}}"#)).unwrap())
        })
        .err()
        .expect("refused");
        assert!(e.message.contains(needle), "{}", e.message);
    }
}

/// Addendum 01 E7.1 ("cost and reservation disposition"; "Retain the distinction between failure of an operation and
/// a successful operation with an unfavorable outcome") with spec 12.2 ("Release unused reservations on cancellation or
/// expiry") and GEN-05 (failure causes no unauthorized state change): an operation whose cost is reserved, and whose
/// target is renewed to a new incarnation before it resolves, fails at resolution. It is `failed`, not completed; its
/// reservation is released whole (the balance untouched, nothing reserved, everything available again); nothing of
/// it is applied; the invariants hold; and a world restored from a checkpoint taken while it was pending fails and
/// releases it the same way.
#[test]
fn a_reserved_cost_is_released_when_its_operation_fails_at_resolution() {
    let mut w = reserved_package().instantiate(false).unwrap();
    w.resolve_boundary(&[open("win:r", "duel:reserved")], None).unwrap().receipts.iter().for_each(ok);
    w.resolve_boundary(&[strike("op:f", "win:r", "player:a", "acct:a", "creature:x", 1, Some(1))], None).unwrap().receipts.iter().for_each(ok);
    assert_eq!(sparks(&w, "acct:a"), (5, 2, 3), "the cost is reserved at acceptance");
    assert_eq!(op_status(&w, "op:f"), "waiting");
    let mut cfg = WorldConfig::new("duel", 41);
    cfg.profile = DomainProfile::AbstractRules;
    let mut restored = World::restore(cfg, w.content().clone(), &w.export_checkpoint()).unwrap();
    assert_eq!(sparks(&restored, "acct:a"), (5, 2, 3));

    for world in [&mut w, &mut restored] {
        // The target leaves the field: it is a new incarnation when the strike resolves.
        world.submit_command(&cmd("mv", "core:collection_move", Value::map([("from", s("field:1")), ("to", s("discard:1")), ("item", s("creature:x"))]))).unwrap();
        world.step().unwrap();
        let before = world.events().len();
        let r = world.resolve_boundary(&[pass("fp1", "win:r", "player:a"), pass("fp2", "win:r", "player:b")], None).unwrap();
        r.receipts.iter().for_each(ok);
        assert_eq!(op_status(world, "op:f"), "failed", "a revalidation failure is a failed operation");
        let failed = world.events()[before..].iter().find(|e| e.event_type == "operation.failed").expect("operation.failed committed");
        assert_eq!(failed.payload.get("code"), Some(&s("INVALID_TRANSITION")));
        assert!(!world.events()[before..].iter().any(|e| e.event_type == "operation.completed"), "a failure is not a completion");
        assert_eq!(sparks(world, "acct:a"), (5, 0, 5), "the reservation is released: balance untouched, nothing reserved, all available");
        let released = world.events()[before..].iter().find(|e| e.event_type == "resource.released").expect("the release is committed");
        assert_eq!(released.payload.get("quantity"), Some(&Value::Int(2)));
        assert!(!world.events()[before..].iter().any(|e| e.event_type == "resource.consumed"), "nothing was settled from the reservation");
        assert_eq!(world.state().entities["creature:x"].attrs["endurance"], Value::Int(3), "nothing of the strike was applied");
        world.check_invariants().unwrap();
    }
    assert_eq!((restored.state_hash(), restored.journal_hash()), (w.state_hash(), w.journal_hash()), "the restored world failed and released it the same way");
}
