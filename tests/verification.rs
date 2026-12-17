//! Addendum 01 E15's verification methods, beyond the ED-AT table:
//! - "Use generated operation sequences to test conservation, reference integrity, lifecycle transitions,
//!   hidden-state noninterference, and rollback." (also spec 29.2: "Use property-based tests for resource
//!   conservation, state transitions, and reference integrity. Use generated command sequences to test replay and
//!   restore.")
//! - "Test fault injection before and after each commitment boundary." (also spec 29.2: "Use fault injection to test
//!   rollback and checkpoint recovery.")
//! - "For hidden information tests, vary only concealed state and compare the permitted outputs."
//!
//! The fixture is a package loaded from JSON alone: two seats with coin and spark accounts (both conserved), a
//! concealed deck and hand of seat a, a stack procedure that pays its cost and a held procedure that reserves it,
//! a reaction, an interval rule and two host rules.

use edict::general::lifecycle;
use edict::{EventFilter, FaultPoint, World, WorldPackage};
use nexus::{json, ErrorCode, Intent, Observer, Status, Value};
use std::collections::BTreeMap;

fn package(deck: [&str; 4]) -> WorldPackage {
    let deck = deck.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let text = r#"{
  "format": "edict.world_package", "format_version": 1, "package_id": "gen:pack", "version": "1.0.0",
  "world": {"world_id": "gen", "seed": 17, "profile": "abstract_rules"},
  "content": {
    "resources": ["gen:coin", "gen:spark"],
    "resource_defs": [{"id": "gen:coin", "conserved": true}, {"id": "gen:spark", "conserved": true}],
    "rules": [
      {"id": "gen:big", "trigger": "resource.transferred", "condition": {"op": "ge", "args": [{"event_field": "quantity"}, 3]},
       "effects": [{"type": "core:emit", "args": {"event_type": "gen:big_transfer"}}]},
      {"id": "gen:moved", "trigger": {"state_transition": "resource.transferred"}, "cooldown": 2,
       "effects": [{"type": "core:emit", "args": {"event_type": "gen:moved"}}]},
      {"id": "gen:tally", "trigger": "resource.produced", "max_applications_per_tick": 2,
       "effects": [{"type": "core:emit", "args": {"event_type": "gen:produced_seen"}}]},
      {"id": "gen:big_chain", "trigger": "gen:big_transfer", "effects": [{"type": "core:emit", "args": {"event_type": "gen:big_seen"}}]},
      {"id": "gen:interest", "trigger": {"scheduled": {"every": 3}},
       "effects": [{"type": "core:produce", "args": {"account": "acct:bank", "resource": "gen:coin", "quantity": 1}}]},
      {"id": "gen:bell", "trigger": {"host": "bell"},
       "effects": [{"type": "core:produce", "args": {"account": "acct:bank", "resource": "gen:coin", "quantity": 2}}]},
      {"id": "gen:bell_echo", "trigger": {"host": "bell"}, "effects": [{"type": "core:emit", "args": {"event_type": "gen:echo"}}]}
    ],
    "actions": [
      {"id": "gen:strike", "command": "core:set_attr",
       "parameters": {"entity": {"event_field": "target"}, "key": "endurance",
                      "value": {"op": "sub", "args": [{"attr": {"entity": {"event_field": "target"}, "key": "endurance"}}, 1]}}}
    ],
    "collections": [
      {"id": "gen:deck", "kind": "sequence", "members": ["gen:card"], "exclusive": true, "visibility": "gen:seat_a", "others": "size",
       "mutations": ["insert", "remove", "move", "shuffle", "swap", "reorder"], "stream": "gen:shuffle"},
      {"id": "gen:hand", "kind": "sequence", "members": ["gen:card"], "exclusive": true, "visibility": "gen:seat_a", "others": "size",
       "mutations": ["insert", "remove", "move"]}
    ],
    "procedures": [
      {"id": "gen:stack", "selection": "sequential", "order": "lifo",
       "steps": [{"id": "main", "operations": [{"action": "gen:strike", "cost": [{"resource": "gen:spark", "quantity": 1}], "on_cancel": "refund"}]}]},
      {"id": "gen:held", "selection": "sequential", "order": "fifo", "deadline_ticks": 3,
       "steps": [{"id": "main", "operations": [{"action": "gen:strike", "cost": [{"resource": "gen:spark", "quantity": 2}], "cost_policy": "reserve"}]}]}
    ]
  },
  "setup": [
    {"operation_id": "s:01", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:a", "type": "gen:player"}},
    {"operation_id": "s:02", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "player:b", "type": "gen:player"}},
    {"operation_id": "s:03", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "gen:bank", "type": "gen:bank"}},
    {"operation_id": "s:04", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "creature:x", "type": "gen:creature", "attrs": {"endurance": 50}}},
    {"operation_id": "s:05", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:1", "type": "gen:card"}},
    {"operation_id": "s:06", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:2", "type": "gen:card"}},
    {"operation_id": "s:07", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:3", "type": "gen:card"}},
    {"operation_id": "s:08", "issuer_id": "host:setup", "action_type": "core:create_entity", "schema_version": 1, "parameters": {"id": "card:4", "type": "gen:card"}},
    {"operation_id": "s:09", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:a", "owner": "player:a"}},
    {"operation_id": "s:10", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:b", "owner": "player:b"}},
    {"operation_id": "s:11", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:bank", "owner": "gen:bank"}},
    {"operation_id": "s:12", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "gen:coin", "quantity": 20}},
    {"operation_id": "s:13", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:b", "resource": "gen:coin", "quantity": 20}},
    {"operation_id": "s:14", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "gen:spark", "quantity": 12}},
    {"operation_id": "s:15", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:b", "resource": "gen:spark", "quantity": 12}},
    {"operation_id": "s:16", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "deck:a", "definition": "gen:deck", "owner": "player:a", "items": [DECK]}},
    {"operation_id": "s:17", "issuer_id": "host:setup", "action_type": "core:create_collection", "schema_version": 1, "parameters": {"id": "hand:a", "definition": "gen:hand", "owner": "player:a"}}
  ]
}"#
    .replace("DECK", &deck);
    WorldPackage::from_value(&json::parse(&text).unwrap()).unwrap()
}

const DECK: [&str; 4] = ["card:1", "card:2", "card:3", "card:4"];
const DECK_REVERSED: [&str; 4] = ["card:4", "card:3", "card:2", "card:1"];
const ACCOUNTS: [&str; 3] = ["acct:a", "acct:b", "acct:bank"];
const SEATS: [&str; 2] = ["player:a", "player:b"];

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:gen".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

/// SplitMix64: the test's own generator, seeded, so a failing sequence is reproduced from its seed.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len() as u64) as usize]
    }
}

/// One generated unit of work, the same for every world it is applied to: it reads only what every observer of the
/// fixture may read (balances, windows, membership in canonical order), never the deck's concealed order.
#[derive(Clone, Debug)]
enum Unit {
    Command(Intent),
    /// A decision lease for a seat granted to `holder`, or transferred to it when the seat is already leased.
    Lease(String, String),
    Cancel(String),
    Boundary(Vec<Intent>),
    Advance(i64),
    Trigger,
    Checkpoint,
}

fn qty(account: &str, resource: &str, q: u64) -> Value {
    Value::map([("account", s(account)), ("resource", s(resource)), ("quantity", (q as i64 + 1).into())])
}

/// The window fields a generator reads.
fn window(w: &World, id: &str) -> Option<(String, String, i64)> {
    let r = w.state().rec("windows", id)?;
    Some((r.get("status")?.as_str()?.to_string(), r.get("procedure")?.as_str()?.to_string(), r.get("priority").and_then(Value::as_int).unwrap_or(0)))
}

/// The decision lease the generator last saw granted for each seat: holder and epoch.
type Leases = BTreeMap<String, (String, u64)>;

const HOLDERS: [&str; 2] = ["host:ai1", "host:ai2"];

/// Draws the next unit for `w`. `n` numbers the ids; `queued` holds commands submitted for a later tick; `leases`
/// the decision leases granted so far.
fn generate(g: &mut Gen, w: &World, n: usize, queued: &mut Vec<String>, windows: &mut Vec<String>, leases: &Leases) -> Unit {
    let id = |k: &str| format!("g:{n}:{k}");
    match g.below(18) {
        16 => Unit::Lease(g.pick(&SEATS).to_string(), g.pick(&HOLDERS).to_string()),
        17 => {
            // A command for a seat's actor: from its lease holder with its epoch, from another issuer with none, with a
            // stale epoch, or from the holder for a later tick (a transfer before then revokes the epoch it carries).
            let seat = g.pick(&SEATS);
            let account = if seat == "player:a" { "acct:a" } else { "acct:b" };
            let mut c = cmd(&id("leased"), "core:produce", qty(account, "gen:coin", g.below(3)));
            c.actor_ref = Some(seat.to_string());
            if let Some((holder, epoch)) = leases.get(seat) {
                match g.below(4) {
                    0 => (c.issuer_id, c.execution_epoch) = (holder.clone(), Some(*epoch)),
                    1 => {}
                    2 => (c.issuer_id, c.execution_epoch) = (holder.clone(), Some(epoch.saturating_sub(1))),
                    _ => {
                        (c.issuer_id, c.execution_epoch) = (holder.clone(), Some(*epoch));
                        c.effective_tick = Some(w.tick() + 2 + g.below(3) as i64);
                        queued.push(c.operation_id.clone());
                    }
                }
            }
            Unit::Command(c)
        }
        0 | 1 => Unit::Command(cmd(&id("produce"), "core:produce", qty(g.pick(&ACCOUNTS), "gen:coin", g.below(5)))),
        2 => Unit::Command(cmd(&id("consume"), "core:consume", qty(g.pick(&ACCOUNTS), "gen:coin", g.below(8)))),
        3 => {
            let (from, to) = (g.pick(&ACCOUNTS), g.pick(&ACCOUNTS));
            Unit::Command(cmd(&id("transfer"), "core:transfer", Value::map([("from", s(from)), ("to", s(to)), ("resource", s("gen:coin")), ("quantity", (g.below(6) as i64 + 1).into())])))
        }
        4 => {
            let leg = |g: &mut Gen| Value::map([("from", s(g.pick(&ACCOUNTS))), ("to", s(g.pick(&ACCOUNTS))), ("resource", s("gen:coin")), ("quantity", (g.below(9) as i64 + 1).into())]);
            Unit::Command(cmd(&id("legs"), "core:transfer", Value::map([("legs", Value::List(vec![leg(g), leg(g)]))])))
        }
        5 => Unit::Command(cmd(&id("reserve"), "core:reserve", qty(g.pick(&ACCOUNTS), "gen:coin", g.below(6)))),
        6 => Unit::Command(cmd(&id("release"), "core:release", qty(g.pick(&ACCOUNTS), "gen:coin", g.below(3)))),
        7 => {
            let mut c = cmd(&id("later"), "core:produce", qty(g.pick(&ACCOUNTS), "gen:coin", g.below(4)));
            c.effective_tick = Some(w.tick() + 2 + g.below(4) as i64);
            queued.push(c.operation_id.clone());
            Unit::Command(c)
        }
        8 if !queued.is_empty() => Unit::Cancel(queued.remove(g.below(queued.len() as u64) as usize)),
        9 => Unit::Command(cmd(&id("refused"), "gen:not_a_command", Value::map([]))),
        10 => {
            // The concealed deck and hand: a shuffle, or a move of a card chosen from the members in canonical order.
            let members = |c: &str| {
                let mut m: Vec<String> = w.state().rec("collections", c).and_then(|r| r.get("items")).and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                m.sort();
                m
            };
            let (deck, hand) = (members("deck:a"), members("hand:a"));
            match g.below(3) {
                0 => Unit::Command(cmd(&id("shuffle"), "core:collection_shuffle", Value::map([("collection", s("deck:a"))]))),
                1 if !deck.is_empty() => {
                    let card = deck[g.below(deck.len() as u64) as usize].clone();
                    Unit::Command(cmd(&id("draw"), "core:collection_move", Value::map([("from", s("deck:a")), ("to", s("hand:a")), ("item", s(&card))])))
                }
                _ if !hand.is_empty() => {
                    let card = hand[g.below(hand.len() as u64) as usize].clone();
                    Unit::Command(cmd(&id("return"), "core:collection_move", Value::map([("from", s("hand:a")), ("to", s("deck:a")), ("item", s(&card))])))
                }
                _ => Unit::Advance(1),
            }
        }
        11 | 12 => {
            // A procedure boundary: open a window, or act in an open one as the seat that holds priority.
            let open: Vec<String> = windows.iter().filter(|wid| window(w, wid).is_some_and(|(st, ..)| st == "open")).cloned().collect();
            if open.is_empty() || g.below(4) == 0 {
                let wid = id("win");
                windows.push(wid.clone());
                let procedure = if g.below(2) == 0 { "gen:stack" } else { "gen:held" };
                return Unit::Boundary(vec![cmd(&wid, "core:open_window", Value::map([("id", s(&wid)), ("procedure", s(procedure)), ("actors", Value::List(vec![s("player:a"), s("player:b")]))]))]);
            }
            let wid = open[g.below(open.len() as u64) as usize].clone();
            let (_, _, priority) = window(w, &wid).unwrap();
            let holder = SEATS[(priority as usize) % 2];
            let account = if holder == "player:a" { "acct:a" } else { "acct:b" };
            let waiting: Vec<String> = w.state().recs("pending_ops").filter(|(_, o)| o.get("window").and_then(Value::as_str) == Some(&wid) && o.get("status").and_then(Value::as_str) == Some("waiting")).map(|(k, _)| k.clone()).collect();
            let as_seat = |mut c: Intent, who: &str, g: &mut Gen| {
                if let Some((lease_holder, epoch)) = leases.get(who) {
                    if g.below(4) != 0 {
                        c.issuer_id = lease_holder.clone();
                        c.execution_epoch = Some(*epoch);
                    }
                }
                c
            };
            let pass = |n: &str, who: &str, g: &mut Gen| as_seat(cmd(n, "core:pass_window", Value::map([("window", s(&wid)), ("actor", s(who))])), who, g);
            Unit::Boundary(match g.below(4) {
                0 if !waiting.is_empty() => vec![cmd(&id("cancel_op"), "core:cancel_operation", Value::map([("operation", s(&waiting[g.below(waiting.len() as u64) as usize]))]))],
                0 | 1 => {
                    let op = id("op");
                    vec![as_seat(cmd(&op, "core:submit_operation", Value::map([("id", s(&op)), ("window", s(&wid)), ("actor", s(holder)), ("operation", s("gen:strike")), ("account", s(account)), ("parameters", Value::map([("target", s("creature:x"))]))])), holder, g)]
                }
                2 => vec![pass(&id("pass"), holder, g)],
                _ => {
                    let other = SEATS[(priority as usize + 1) % 2];
                    let p1 = pass(&id("pass1"), holder, g);
                    let p2 = pass(&id("pass2"), other, g);
                    vec![p1, p2]
                }
            })
        }
        13 => Unit::Trigger,
        14 => Unit::Checkpoint,
        _ => Unit::Advance(1 + g.below(3) as i64),
    }
}

/// Applies a unit. A refusal of the unit itself (a cancellation of a command that already ran) changes nothing.
/// Returns the lease a lease unit granted.
fn apply(w: &mut World, u: &Unit) -> Option<nexus::Lease> {
    match u {
        Unit::Lease(seat, holder) => {
            let granted = w.register_decision_provider(seat, holder).or_else(|_| w.transfer_decision_authority(seat, holder)).unwrap();
            return Some(granted);
        }
        Unit::Command(c) => {
            w.submit_command(c).unwrap();
        }
        Unit::Cancel(id) => {
            let before = w.state_hash();
            if let Err(e) = w.cancel_command(id, "generated") {
                assert_eq!(e.code, ErrorCode::InvalidTransition);
                assert_eq!(w.state_hash(), before, "a refused cancellation changes nothing");
            }
        }
        Unit::Boundary(rs) => {
            w.resolve_boundary(rs, None).unwrap();
        }
        Unit::Advance(k) => {
            let t = w.tick() + k;
            w.advance_to(t, None).unwrap();
        }
        Unit::Trigger => {
            w.trigger_host_rules("bell", Value::map([])).unwrap();
        }
        Unit::Checkpoint => {
            w.record_checkpoint();
        }
    }
    None
}

/// Conservation, checked from the journal alone and against the ledger: for each conserved resource, what was
/// produced less what was consumed (and expired) is what the accounts hold, and nothing reserved exceeds a balance.
fn conserved(w: &World) {
    w.check_invariants().unwrap();
    for r in ["gen:coin", "gen:spark"] {
        let mut total = 0i64;
        for e in w.events() {
            if e.payload.get("resource").and_then(Value::as_str) != Some(r) {
                continue;
            }
            let q = e.payload.get("quantity").and_then(Value::as_int).unwrap_or(0);
            match e.event_type.as_str() {
                "resource.produced" => total += q,
                "resource.consumed" | "resource.expired" => total -= q,
                _ => {}
            }
        }
        let held: i64 = ACCOUNTS.iter().map(|a| w.state().accounts[*a].balance(r)).sum();
        assert_eq!(held, total, "{r}: the accounts hold what the journal produced less what it consumed");
        for a in ACCOUNTS {
            let acct = &w.state().accounts[a];
            assert!(acct.balance(r) >= 0 && acct.available(r) >= 0, "{a} {r}: no negative balance or available quantity");
        }
    }
}

/// Lifecycle transitions and reference integrity, from the journal: each pending operation passes only through the
/// transitions the profile declares (`edict::general::LIFECYCLE`) and ends in its record's status; each event's
/// causes are earlier events; a cancelled command committed nothing.
fn lifecycles(w: &World) {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for e in w.events() {
        for c in &e.cause_event_ids {
            let n: u64 = c.strip_prefix("event:").unwrap().parse().unwrap();
            assert!(n < e.sequence, "{} names a cause that is not earlier: {c}", e.event_id);
        }
        let to = match e.event_type.as_str() {
            "operation.declared" => "proposed",
            "operation.accepted" | "operation.revealed" => "waiting",
            "operation.completed" => "completed",
            "operation.failed" => "failed",
            "operation.cancelled" => "cancelled",
            "operation.expired" => "expired",
            _ => continue,
        };
        let id = e.subject_ids[0].clone();
        match seen.get(&id).map(String::as_str) {
            None => assert!(matches!(to, "proposed" | "waiting"), "{id} begins {to}"),
            Some(from) if matches!(to, "completed" | "failed") => {
                lifecycle(&id, from, "resolving").unwrap();
                lifecycle(&id, "resolving", to).unwrap();
            }
            Some(from) => lifecycle(&id, from, to).unwrap(),
        }
        seen.insert(id, to.to_string());
    }
    for (id, status) in &seen {
        assert_eq!(w.state().rec("pending_ops", id).and_then(|o| o.get("status")).and_then(Value::as_str), Some(status.as_str()), "{id}");
    }
    for (id, r) in &w.state().receipts {
        if r.receipt.status == Status::Cancelled {
            assert!(w.events().iter().all(|e| e.correlation_id.as_deref() != Some(id.as_str())), "cancelled {id} committed nothing");
        }
    }
}

/// What seat b may read: every read surface it has of the concealed collections, the ledger and the journal.
fn seat_b_view(w: &World) -> Vec<Value> {
    let b = Observer::scoped("player:b", &[]);
    let mut out = vec![w.read_collection("deck:a", &b).unwrap(), w.read_collection("hand:a", &b).unwrap()];
    for q in [
        Value::map([("kind", s("collection")), ("id", s("deck:a"))]),
        Value::map([("kind", s("records")), ("collection", s("collections"))]),
        Value::map([("kind", s("records")), ("collection", s("pending_ops"))]),
    ] {
        out.extend(w.query(&q, &b).unwrap().items);
    }
    for a in ACCOUNTS {
        out.extend(w.query(&Value::map([("kind", s("balance")), ("account", s(a)), ("resource", s("gen:coin"))]), &b).unwrap().items);
    }
    let page = w.read_events("world", 0, None, &EventFilter::default(), &b, 1_000_000).unwrap();
    out.extend(page.events.iter().map(|e| e.to_value()));
    out
}

/// E15 and spec 29.2: seeded generated sequences of commands, cancellations, transfers (single and multi-leg),
/// reservations, refused commands, procedure boundaries (paid and reserved costs, passes, cancellations, expiries),
/// concealed collection changes, host triggers, recorded checkpoints and advances. After every unit: the invariants,
/// conservation from the journal, lifecycle legality and reference integrity hold. A twin world that differs only
/// in the concealed order of seat a's deck gives seat b the same answers on every surface after every unit. At the
/// end, a replay from genesis of the accepted inputs, and the reconstruction of every recorded frontier, give the
/// live states (rollback and replay).
#[test]
fn generated_sequences_keep_conservation_integrity_lifecycles_noninterference_and_replay() {
    let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 1..=12u64 {
        let mut g = Gen(seed);
        let mut w = package(DECK).instantiate(false).unwrap();
        let mut twin = package(DECK_REVERSED).instantiate(false).unwrap();
        assert_ne!(w.state_hash(), twin.state_hash(), "the twins differ in concealed state");
        assert_eq!(seat_b_view(&w), seat_b_view(&twin));
        let (mut queued, mut windows, mut leases) = (Vec::new(), Vec::new(), Leases::new());
        // Each frontier the live world reached: its state hash and its frontier (the journal it held is the prefix of
        // the journal to its cursor).
        let mut frontiers: BTreeMap<i64, (String, nexus::Frontier)> = BTreeMap::new();
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        let mut checkpoint_ticks: Vec<i64> = Vec::new();
        for n in 0..120 {
            let unit = generate(&mut g, &w, n, &mut queued, &mut windows, &leases);
            *kinds.entry(match &unit {
                Unit::Lease(..) => "lease",
                Unit::Command(_) => "command",
                Unit::Cancel(_) => "cancel",
                Unit::Boundary(_) => "boundary",
                Unit::Advance(_) => "advance",
                Unit::Trigger => "trigger",
                Unit::Checkpoint => "checkpoint",
            }).or_default() += 1;
            let tick_before = w.tick();
            if matches!(unit, Unit::Checkpoint) {
                checkpoint_ticks.push(tick_before);
            }
            if let Some(l) = apply(&mut w, &unit) {
                leases.insert(l.scope.clone(), (l.holder.clone(), l.epoch));
            }
            apply(&mut twin, &unit);
            if w.tick() != tick_before {
                frontiers.insert(w.tick(), (w.state_hash(), w.frontier()));
            }
            conserved(&w);
            conserved(&twin);
            lifecycles(&w);
            assert_eq!(seat_b_view(&w), seat_b_view(&twin), "seed {seed}, unit {n} ({unit:?}): seat b's view depends on concealed state");
            assert_eq!(
                w.state().receipts.iter().map(|(k, r)| (k.clone(), r.receipt.status)).collect::<Vec<_>>(),
                twin.state().receipts.iter().map(|(k, r)| (k.clone(), r.receipt.status)).collect::<Vec<_>>(),
                "seed {seed}: an outcome depends on concealed state"
            );
        }
        assert!(kinds.len() == 7, "seed {seed}: every kind of unit was generated: {kinds:?}");
        for e in w.events() {
            if matches!(e.event_type.as_str(), "operation.completed" | "operation.cancelled" | "operation.expired" | "operation.failed" | "resource.reserved" | "resource.released" | "collection.shuffled" | "collection.inserted" | "gen:big_transfer" | "gen:echo") {
                *outcomes.entry(e.event_type.clone()).or_default() += 1;
            }
        }
        for (id, r) in w.state().receipts.iter() {
            *outcomes.entry(format!("receipt.{}", r.receipt.status.as_str())).or_default() += 1;
            // Commands for leased actors: the holder's with its epoch commit; another issuer's without one, or a stale
            // epoch, are refused at admission; a revoked epoch is refused at its commit.
            if id.ends_with(":leased") {
                let fenced = r.receipt.code == Some(ErrorCode::NotAuthorised);
                *outcomes.entry(format!("leased.{}{}", r.receipt.status.as_str(), if fenced { ".not_authorised" } else { "" })).or_default() += 1;
            }
        }
        let end = w.tick();
        w.advance_to(end + 4, None).unwrap();
        frontiers.insert(w.tick(), (w.state_hash(), w.frontier()));
        let first_checkpoint = *checkpoint_ticks.first().expect("a checkpoint was recorded");
        assert!(frontiers.keys().filter(|t| **t > first_checkpoint).count() >= 2, "seed {seed}: frontiers after a recorded checkpoint");

        // Replay from genesis of the accepted inputs.
        let replayed = World::replay(w.config().clone(), w.content().clone(), w.command_log(), w.tick()).unwrap();
        assert_eq!((replayed.state_hash(), replayed.journal_hash()), (w.state_hash(), w.journal_hash()), "seed {seed}: replay");
        // Every recorded frontier is reconstructed as it was, and its lineage (read off the journal's lineage index) is
        // what a scan of the journal to that frontier gives, for an unrestricted and a scoped observer.
        let q = Value::map([("kind", s("balance")), ("account", s("acct:a")), ("resource", s("gen:coin"))]);
        let q2 = Value::map([("kind", s("entity")), ("id", s("creature:x"))]);
        for (t, (hash, frontier)) in &frontiers {
            let r = w.query_at_frontier(*t, &q, &Observer::unrestricted("audit")).unwrap();
            assert_eq!(&r.state_hash, hash, "seed {seed}: the frontier of tick {t}");
            // A journal read at the frontier (ED-04.T1; EDICT 20), most of them reconstructed from one of the recorded
            // checkpoints, which hold the journal after them only: changes_since from the start, from the middle, from
            // the last event and from the head give exactly what the live journal held after that cursor then, as
            // the observer may read it, through query_at_frontier and through the provider contract at that frontier.
            let head = frontier.cursor as usize;
            assert_eq!(r.cursor as usize, head);
            for c in [0, head / 3, head / 2, head.saturating_sub(1), head] {
                for obs in [Observer::unrestricted("audit"), Observer::scoped("player:b", &[])] {
                    let want: Vec<String> = w.events()[c..head].iter().filter(|e| edict::event_readable(e, &obs)).map(|e| e.event_id.clone()).collect();
                    let cs = Value::map([("kind", s("changes_since")), ("cursor", (c as i64).into()), ("limit", 100_000.into())]);
                    let got = w.query_at_frontier(*t, &cs, &obs).unwrap_or_else(|e| panic!("seed {seed}: changes_since {c} at tick {t}: {e:?}"));
                    let ids = |items: &[Value]| items.iter().map(|v| v.get("event_id").and_then(Value::as_str).unwrap().to_string()).collect::<Vec<_>>();
                    assert_eq!(ids(&got.page.items), want, "seed {seed}: changes_since {c} at the frontier of tick {t}");
                    let via = nexus::Provider::query_at(&w, Some(frontier), &cs, &obs).unwrap();
                    assert_eq!(ids(&via.items), want, "seed {seed}: changes_since {c} through the contract at tick {t}");
                }
            }
            for (query, subjects) in [(&q, vec!["acct:a"]), (&q2, vec!["creature:x"])] {
                for obs in [Observer::unrestricted("audit"), Observer::scoped("player:b", &[])] {
                    let r = w.query_at_frontier(*t, query, &obs).unwrap();
                    let scanned = lineage_by_scan(&w.events()[..r.cursor as usize], &subjects, &obs);
                    assert_eq!(r.lineage.iter().map(|l| l.event_id.clone()).collect::<Vec<_>>(), scanned, "seed {seed}: the lineage of tick {t}");
                    assert!(!scanned.is_empty());
                }
            }
        }
    }
    // The sequences reached every outcome the properties are about.
    for k in [
        "operation.completed", "operation.cancelled", "operation.expired", "resource.reserved", "resource.released", "collection.shuffled", "collection.inserted", "gen:big_transfer",
        "gen:echo", "receipt.completed", "receipt.failed", "receipt.rejected", "receipt.cancelled", "leased.completed", "leased.rejected.not_authorised", "leased.failed.not_authorised",
    ] {
        assert!(outcomes.get(k).copied().unwrap_or(0) > 0, "no {k} in any sequence: {outcomes:?}");
    }
}

/// The reference lineage: a scan of the journal in sequence order, taking each readable event that names a subject
/// or names as a cause an event already taken.
fn lineage_by_scan(journal: &[nexus::Shared<nexus::Event>], subjects: &[&str], obs: &Observer) -> Vec<String> {
    let mut taken: std::collections::BTreeSet<String> = Default::default();
    let mut out = Vec::new();
    for e in journal {
        if !edict::event_readable(e, obs) {
            continue;
        }
        if e.subject_ids.iter().any(|s| subjects.contains(&s.as_str())) || e.cause_event_ids.iter().any(|c| taken.contains(c)) {
            taken.insert(e.event_id.clone());
            out.push(e.event_id.clone());
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------ fault injection

/// What a failed unit must leave as it was: the state and its hash, the clock, the revision, the journal, the
/// streams, the command log, the receipts.
fn snapshot(w: &World) -> (String, String, i64, u64, String, usize, usize) {
    (w.state_hash(), w.journal_hash(), w.tick(), w.state().revision, format!("{:?}", w.state().rng), w.command_log().len(), w.state().receipts.len())
}

/// A world whose next tick has many commitment points: a queued command and a transfer that fires the reaction
/// (phase 2 and 8), an expiring window that releases a reserved cost (phase 3), the interval rule (phase 4), and a
/// shuffle that draws.
fn busy_world() -> World {
    let mut w = package(DECK).instantiate(false).unwrap();
    w.resolve_boundary(&[cmd("win:h", "core:open_window", Value::map([("id", s("win:h")), ("procedure", s("gen:held")), ("actors", Value::List(vec![s("player:a"), s("player:b")]))]))], None).unwrap();
    let strike = cmd("op:h", "core:submit_operation", Value::map([("id", s("op:h")), ("window", s("win:h")), ("actor", s("player:a")), ("operation", s("gen:strike")), ("account", s("acct:a")), ("parameters", Value::map([("target", s("creature:x"))]))]));
    w.resolve_boundary(&[strike], None).unwrap();
    let deadline = w.state().rec("windows", "win:h").unwrap().get("deadline_tick").and_then(Value::as_int).unwrap();
    w.advance_to(deadline - 1, None).unwrap();
    w.submit_command(&cmd("c:t", "core:transfer", Value::map([("from", s("acct:a")), ("to", s("acct:b")), ("resource", s("gen:coin")), ("quantity", 4.into())]))).unwrap();
    w.submit_command(&cmd("c:p", "core:produce", qty("acct:b", "gen:coin", 2))).unwrap();
    w.submit_command(&cmd("c:sh", "core:collection_shuffle", Value::map([("collection", s("deck:a"))]))).unwrap();
    w
}

/// Fails `unit` at every commitment point it passes, before and after each, and asserts that each failed attempt
/// left nothing partial: the world is as it was before the unit (whose own earlier units stay committed), its
/// invariants hold, a checkpoint of it restores, and the unit run again reaches what the never-failed control reached.
fn strike_every_point(name: &str, base: &World, min_points: u64, unit: impl Fn(&mut World) -> nexus::Result<()>) {
    let mut control = base.clone();
    unit(&mut control).unwrap();
    let points = control.commit_points();
    assert!(points >= min_points, "{name}: the unit passes {points} commitment points, fewer than {min_points}");
    let before = snapshot(base);
    for at in 1..=points {
        for point in [FaultPoint::Before, FaultPoint::After] {
            let mut w = base.clone();
            w.inject_fault(at, point);
            let e = unit(&mut w).unwrap_err();
            assert_eq!(e.code, ErrorCode::Internal);
            assert!(e.message.contains("injected fault") && e.message.contains(&format!("point {at}")), "{name}: {}", e.message);
            assert!(!w.fault_armed());
            assert_eq!(snapshot(&w), before, "{name}: a fault {point:?} point {at} left a partial commitment");
            w.check_invariants().unwrap();
            // Checkpoint recovery: the failed attempt's world checkpoints and restores to the same state.
            let restored = World::restore(w.config().clone(), w.content().clone(), &w.export_checkpoint()).unwrap();
            assert_eq!(restored.state_hash(), before.0);
            // The retry reaches the control.
            unit(&mut w).unwrap();
            assert_eq!((w.state_hash(), w.journal_hash()), (control.state_hash(), control.journal_hash()), "{name}: retry after a fault {point:?} point {at}");
        }
    }
}

/// E15: "Test fault injection before and after each commitment boundary."; spec 17: "If a tick fails, restore its
/// initial state and random stream positions." A tick is failed at each of its commitment points, before and after.
#[test]
fn a_tick_failed_before_or_after_any_of_its_commitment_points_commits_nothing() {
    let w = busy_world();
    strike_every_point("tick", &w, 5, |w| w.step().map(|_| ()));
    let mut done = w.clone();
    done.step().unwrap();
    assert!(done.events().iter().any(|e| e.event_type == "operation.expired"), "the tick expired the window");
    assert!(done.events().iter().any(|e| e.event_type == "gen:big_transfer"), "and fired the reaction");
}

/// E15 and Addendum 01 ED-A014: a procedure boundary is one atomic unit. Failed at each commitment point of its
/// requests, its resolution (with a reserved cost settled) and the windows it settles, it commits nothing, and the
/// boundaries committed before it stay committed.
#[test]
fn a_boundary_failed_before_or_after_any_of_its_commitment_points_commits_nothing() {
    let mut w = package(DECK).instantiate(false).unwrap();
    let open = cmd("win:s", "core:open_window", Value::map([("id", s("win:s")), ("procedure", s("gen:stack")), ("actors", Value::List(vec![s("player:a"), s("player:b")]))]));
    w.resolve_boundary(&[open], None).unwrap();
    let committed = snapshot(&w);
    let strike = |id: &str, who: &str, acct: &str| cmd(id, "core:submit_operation", Value::map([("id", s(id)), ("window", s("win:s")), ("actor", s(who)), ("operation", s("gen:strike")), ("account", s(acct)), ("parameters", Value::map([("target", s("creature:x"))]))]));
    let pass = |id: &str, who: &str| cmd(id, "core:pass_window", Value::map([("window", s("win:s")), ("actor", s(who))]));
    let requests = vec![strike("op:1", "player:a", "acct:a"), pass("p:1", "player:a"), pass("p:2", "player:b")];
    strike_every_point("boundary", &w, 3, |w| w.resolve_boundary(&requests, None).map(|_| ()));
    assert_eq!(snapshot(&w), committed, "the base world is untouched");
    let mut done = w.clone();
    done.resolve_boundary(&requests, None).unwrap();
    assert_eq!(done.state().rec("pending_ops", "op:1").and_then(|o| o.get("status")).and_then(Value::as_str), Some("completed"));
}

/// E15: an explicit host trigger is a unit too: failed at any point, what its first rule committed is put back.
#[test]
fn a_host_trigger_failed_before_or_after_any_of_its_commitment_points_commits_nothing() {
    let w = package(DECK).instantiate(false).unwrap();
    strike_every_point("host trigger", &w, 2, |w| w.trigger_host_rules("bell", Value::map([])).map(|_| ()));
}

/// Addendum 01 E15: "Compare a reference rule evaluator with an optimized evaluator over the same inputs." The
/// reaction phase's optimized evaluator looks the rules an event triggers up in the event-type index built once from
/// the content; the reference evaluator (`WorldConfig::reference_rule_evaluator`) scans every rule of the content in
/// content order for each committed event. The same generated inputs (the 12 seeds of 120 units of the sequences above: commands,
/// cancellations, transfers, boundaries, host triggers, leases, leased commands, checkpoints, advances) run through
/// both give the same state and journal after every unit and the same rule traces: each rule fired, skipped by its
/// condition, its per-tick limit or its cooldown, or failed, for the same event in the same order. The fixture has
/// two rules on one event type (an event and a state-transition trigger), a rule per-tick limit, a cooldown, a
/// conditional rule, a reaction chain, an interval rule and host rules.
#[test]
fn the_indexed_reaction_lookup_equals_a_reference_scan_of_every_rule_over_generated_inputs() {
    let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 1..=12u64 {
        let p = package(DECK);
        let mut cfg = p.config();
        cfg.diagnostics_enabled = true;
        let mut indexed = p.instantiate_with(cfg.clone()).unwrap();
        cfg.reference_rule_evaluator = true;
        let mut reference = p.instantiate_with(cfg).unwrap();
        let mut g = Gen(seed);
        let (mut queued, mut windows, mut leases) = (Vec::new(), Vec::new(), Leases::new());
        for n in 0..120 {
            let unit = generate(&mut g, &indexed, n, &mut queued, &mut windows, &leases);
            if let Some(l) = apply(&mut indexed, &unit) {
                leases.insert(l.scope.clone(), (l.holder.clone(), l.epoch));
            }
            apply(&mut reference, &unit);
            assert_eq!((indexed.state_hash(), indexed.journal_hash()), (reference.state_hash(), reference.journal_hash()), "seed {seed}, unit {n} ({unit:?})");
            assert_eq!(indexed.rule_traces(), reference.rule_traces(), "seed {seed}, unit {n} ({unit:?}): the rule traces differ");
        }
        for t in indexed.rule_traces() {
            *outcomes.entry(format!("{}:{}", t.rule_id, t.outcome)).or_default() += 1;
        }
    }
    for k in ["gen:big:fired", "gen:big:condition_false", "gen:moved:fired", "gen:moved:skipped_cooldown", "gen:tally:fired", "gen:tally:skipped_limit", "gen:big_chain:fired"] {
        assert!(outcomes.get(k).copied().unwrap_or(0) > 0, "no {k} in any sequence: {outcomes:?}");
    }
}
