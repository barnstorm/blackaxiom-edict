//! Authoritative world state records and their canonical value forms.

use crate::records::Records;
use nexus::message::{req, req_int, req_str};
use nexus::{ErrorCode, Intent, NexusError, Receipt, Result, SharedMap, Tick, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The checkpoint envelope's format. 3 adds `decision_leases` (Addendum 01 E12.3: "decision authority epochs"); a
/// version 1 or 2 checkpoint restores with none. 4 names a completed external task `completed` (spec 19), where
/// earlier formats wrote `resolved`; the migration renames the record.
pub const FORMAT_VERSION: i64 = 4;
pub const ENGINE_VERSION: &str = "0.1.0";

/// Default tick phases (spec 17).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Phase {
    Clock = 1,
    Commands = 2,
    Scheduled = 3,
    Periodic = 4,
    Information = 5,
    Decision = 6,
    Resolution = 7,
    Reactions = 8,
    Projections = 9,
    Commit = 10,
}

impl Phase {
    pub fn from_u8(v: u8) -> Option<Phase> {
        match v {
            1 => Some(Phase::Clock),
            2 => Some(Phase::Commands),
            3 => Some(Phase::Scheduled),
            4 => Some(Phase::Periodic),
            5 => Some(Phase::Information),
            6 => Some(Phase::Decision),
            7 => Some(Phase::Resolution),
            8 => Some(Phase::Reactions),
            9 => Some(Phase::Projections),
            10 => Some(Phase::Commit),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entity {
    pub id: String,
    pub etype: String,
    pub attrs: BTreeMap<nexus::Text, Value>,
    pub active: bool,
    pub created_tick: Tick,
    pub updated_tick: Tick,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub owner: String,
    pub balances: BTreeMap<String, i64>,
    pub reserved: BTreeMap<String, i64>,
    /// The credits of each resource type with `expiry_ticks` that have not yet been spent or expired, as
    /// `(expires_tick, quantity)` in the order they expire (EDICT 12.1 "optional expiry rules"). A credit expires
    /// `expiry_ticks` after the tick it was made; a debit takes the credit that expires first. The quantities add up
    /// to the balance when it is positive, and to nothing otherwise. Empty for a type without expiry.
    pub expiring: BTreeMap<String, Vec<(Tick, i64)>>,
    pub active: bool,
    pub created_tick: Tick,
    pub updated_tick: Tick,
    pub revision: u64,
}

impl Account {
    pub fn balance(&self, resource: &str) -> i64 {
        self.balances.get(resource).copied().unwrap_or(0)
    }

    pub fn available(&self, resource: &str) -> i64 {
        self.balance(resource) - self.reserved.get(resource).copied().unwrap_or(0)
    }

    /// Sets `resource`'s balance at `tick`. For a type that expires `expiry` ticks after a credit, an increase of
    /// the positive balance is a credit expiring at `tick + expiry`, and a decrease takes the credits that expire
    /// first (EDICT 12.1). A credit to a balance in debt pays the debt first; only what it leaves above zero can
    /// expire. For a type without expiry (`None`) only the balance changes.
    pub fn set_balance(&mut self, resource: &str, balance: i64, tick: Tick, expiry: Option<Tick>) {
        self.balances.insert(resource.to_string(), balance);
        let Some(expiry) = expiry else { return };
        let credits = self.expiring.entry(resource.to_string()).or_default();
        let held: i64 = credits.iter().map(|(_, q)| q).sum();
        let target = balance.max(0);
        if target < held {
            take_oldest(credits, held - target);
        } else if target > held {
            let due = tick.saturating_add(expiry);
            let at = credits.partition_point(|(t, _)| *t <= due);
            match credits.get_mut(at.wrapping_sub(1)) {
                Some((t, q)) if *t == due => *q += target - held,
                _ => credits.insert(at, (due, target - held)),
            }
        }
        if credits.is_empty() {
            self.expiring.remove(resource);
        }
    }

    /// Removes, at `tick`, the quantity of `resource` whose credits have expired by then, and returns it. A reserved
    /// quantity does not expire while it is reserved: at most the available quantity is removed, and an expired
    /// credit held by a reservation stays due until the reservation is released.
    pub fn expire_due(&mut self, resource: &str, tick: Tick) -> i64 {
        let available = self.available(resource).max(0);
        let Some(credits) = self.expiring.get_mut(resource) else { return 0 };
        let due: i64 = credits.iter().take_while(|(t, _)| *t <= tick).map(|(_, q)| q).sum();
        let quantity = due.min(available);
        if quantity > 0 {
            take_oldest(credits, quantity);
            if credits.is_empty() {
                self.expiring.remove(resource);
            }
            let b = self.balance(resource) - quantity;
            self.balances.insert(resource.to_string(), b);
        }
        quantity
    }

    /// The tick after `now` at which some credit of this account can next expire: the earliest credit's expiry, or
    /// the next tick for an expired credit that is no longer held by a reservation. `None` when nothing can.
    pub fn next_expiry(&self, now: Tick) -> Option<Tick> {
        self.expiring
            .iter()
            .filter_map(|(r, credits)| match credits.first() {
                Some((t, _)) if *t > now => Some(*t),
                Some(_) if self.available(r) > 0 => Some(now + 1),
                _ => None,
            })
            .min()
    }
}

/// Removes `quantity` from the credits that expire first.
fn take_oldest(credits: &mut Vec<(Tick, i64)>, mut quantity: i64) {
    while quantity > 0 {
        let Some(first) = credits.first_mut() else { return };
        let q = first.1.min(quantity);
        first.1 -= q;
        quantity -= q;
        if first.1 == 0 {
            credits.remove(0);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relationship {
    pub id: String,
    pub kind: String,
    pub from: String,
    pub to: String,
    pub attrs: BTreeMap<nexus::Text, Value>,
    pub created_tick: Tick,
}

/// Named deterministic stream (SplitMix64). State and draw count persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RngStream {
    pub state: u64,
    pub draws: u64,
}

impl RngStream {
    pub fn seeded(world_seed: u64, name: &str) -> RngStream {
        let mut h = Sha256::new();
        h.update(b"edict.rng.v1");
        h.update(world_seed.to_le_bytes());
        h.update(name.as_bytes());
        let d = h.finalize();
        RngStream { state: u64::from_le_bytes(d[..8].try_into().unwrap()), draws: 0 }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.draws += 1;
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..bound` using rejection sampling (no modulo bias).
    pub fn below(&mut self, bound: u64) -> u64 {
        let zone = u64::MAX - (u64::MAX % bound);
        loop {
            let x = self.next_u64();
            if x < zone {
                return x % bound;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredReceipt {
    pub payload_hash: String,
    pub receipt: Receipt,
}

/// A receipt in the receipt index, with its canonical JSON as a member of the index's object (`"id":{"hash":...,
/// "receipt":...}`) made once when first needed, so that hashing a state whose segments are shared does not encode
/// the same receipts again. An entry is only ever stored under its own id.
#[derive(Clone, Debug)]
pub struct ReceiptEntry {
    receipt: StoredReceipt,
    json: std::sync::OnceLock<String>,
}

impl ReceiptEntry {
    fn new(receipt: StoredReceipt) -> Self {
        ReceiptEntry { receipt, json: std::sync::OnceLock::new() }
    }

    fn json(&self, id: &str) -> &str {
        self.json.get_or_init(|| {
            let mut out = nexus::json::encode(&Value::Str(id.into()));
            out.push(':');
            out.push_str(&nexus::json::encode(&receipt_value(&self.receipt)));
            out
        })
    }
}

/// One segment of the receipt index: an id and its receipt, or `None` where a newer segment withdrew it.
pub type ReceiptSegment = BTreeMap<String, Option<std::sync::Arc<ReceiptEntry>>>;

/// How many recent writes the receipt index keeps in its own head before it seals them into a shared segment.
const RECEIPT_HEAD: usize = 256;

/// The largest segment a merge makes. A segment this size is never merged again: every copy made after it shares it,
/// so what a world's recorded checkpoints retain of the receipts grows linearly with the receipts, not with their
/// number times the merges since (BA-CAR-001 ED-04.T3).
const RECEIPT_SEGMENT_MAX: usize = 65_536;

/// The receipt index of spec 21.1 ("Use `command_id` as an idempotency key. Store its canonical payload hash and
/// receipt"): every operation id the world has answered, with its payload hash and its receipt. It behaves as a map
/// from id to [`StoredReceipt`] in id order, and is stored so that a copy costs what the last few writes cost, not
/// what the world's age does (BA-CAR-001 ED-01, ED-04.T3): sealed segments, immutable and shared by every copy (the
/// backup a tick or a transaction takes, a checkpoint the world records), and a small head of recent writes, a
/// [`SharedMap`], of which a write copies only the path to what it writes.
/// A write goes to the head. A full head is sealed into a segment, and a segment no larger than the one sealed after
/// it is merged with it into a new segment (the old ones stay with whatever copy shares them) up to a largest size,
/// so a world with n receipts has O(n / 65,536 + log n) segments and each receipt is copied a bounded number of times
/// over its life (at most 8 merges). A lookup reads the head,
/// then the segments from the newest. A receipt withdrawn while an older segment holds it is shadowed by an empty
/// entry, dropped when it reaches the oldest segment. Each receipt keeps its canonical JSON once made, so the state
/// hash ([`State::hash`]) streams it instead of encoding every receipt again.
#[derive(Clone, Debug, Default)]
pub struct Receipts {
    sealed: Vec<std::sync::Arc<ReceiptSegment>>,
    head: SharedMap<String, Option<std::sync::Arc<ReceiptEntry>>>,
    len: usize,
}

impl Receipts {
    fn entry(&self, id: &str) -> Option<&Option<std::sync::Arc<ReceiptEntry>>> {
        self.head.get(id).or_else(|| self.sealed.iter().rev().find_map(|seg| seg.get(id)))
    }

    pub fn get(&self, id: &str) -> Option<&StoredReceipt> {
        self.entry(id).and_then(|e| e.as_deref()).map(|e| &e.receipt)
    }

    pub fn contains_key(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// The receipt of `id`, writable: copied into the head first when a shared segment holds it.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut StoredReceipt> {
        if !self.head.contains_key(id) {
            let found = self.sealed.iter().rev().find_map(|seg| seg.get(id)).cloned().flatten()?;
            self.head.insert(id.into(), Some(found));
        }
        let entry = std::sync::Arc::make_mut(self.head.get_mut(id)?.as_mut()?);
        entry.json = std::sync::OnceLock::new();
        Some(&mut entry.receipt)
    }

    pub fn insert(&mut self, id: String, receipt: StoredReceipt) {
        if !self.contains_key(&id) {
            self.len += 1;
        }
        self.head.insert(id, Some(std::sync::Arc::new(ReceiptEntry::new(receipt))));
        self.seal();
    }

    /// Forgets `id` (a withdrawn operation; NEXUS `WITHDRAW_REASON`) and returns what was stored for it.
    pub fn remove(&mut self, id: &str) -> Option<StoredReceipt> {
        let held = self.get(id).cloned()?;
        self.len -= 1;
        if self.sealed.iter().any(|seg| seg.contains_key(id)) {
            self.head.insert(id.into(), None);
            self.seal();
        } else {
            self.head.remove(id);
        }
        Some(held)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn seal(&mut self) {
        if self.head.len() < RECEIPT_HEAD {
            return;
        }
        self.sealed.push(std::sync::Arc::new(self.head.iter().map(|(k, v)| (k.clone(), v.clone())).collect()));
        self.head.clear();
        while self.sealed.len() >= 2 && {
            let (older, newer) = (self.sealed[self.sealed.len() - 2].len(), self.sealed[self.sealed.len() - 1].len());
            older <= newer && older + newer <= RECEIPT_SEGMENT_MAX
        } {
            let newer = self.sealed.pop().unwrap();
            let older = self.sealed.pop().unwrap();
            let mut merged: ReceiptSegment = (*older).clone();
            merged.extend(newer.iter().map(|(k, v)| (k.clone(), v.clone())));
            if self.sealed.is_empty() {
                merged.retain(|_, v| v.is_some());
            }
            self.sealed.push(std::sync::Arc::new(merged));
        }
    }

    /// Calls `f` for every receipt in id order: a merge of the segments and the head, the newest holder of an id
    /// winning, a withdrawn id skipped.
    fn walk<'a>(&'a self, mut f: impl FnMut(&'a String, &'a ReceiptEntry)) {
        type Source<'a> = Box<dyn Iterator<Item = (&'a String, &'a Option<std::sync::Arc<ReceiptEntry>>)> + 'a>;
        let mut sources: Vec<std::iter::Peekable<Source<'a>>> = self
            .sealed
            .iter()
            .map(|s| Box::new(s.iter()) as Source<'a>)
            .chain(std::iter::once(Box::new(self.head.iter()) as Source<'a>))
            .map(Iterator::peekable)
            .collect();
        loop {
            let mut least: Option<&'a String> = None;
            for src in sources.iter_mut() {
                if let Some((k, _)) = src.peek() {
                    if least.map_or(true, |l| *k < l) {
                        least = Some(*k);
                    }
                }
            }
            let Some(key) = least else { break };
            // Sources run oldest to newest: the last one holding the key has its current entry.
            let mut current = None;
            for src in sources.iter_mut() {
                if src.peek().is_some_and(|(k, _)| *k == key) {
                    current = src.next().map(|(_, v)| v);
                }
            }
            if let Some(Some(e)) = current {
                f(key, e);
            }
        }
    }

    /// Every receipt, in id order.
    pub fn iter(&self) -> std::vec::IntoIter<(&String, &StoredReceipt)> {
        let mut out = Vec::with_capacity(self.len);
        self.walk(|k, e| out.push((k, &e.receipt)));
        out.into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &StoredReceipt> {
        self.iter().map(|(_, v)| v)
    }

    /// The canonical JSON of the index as a map from id to `{"hash", "receipt"}`, fed to `hasher` piece by piece: what
    /// `nexus::json::encode` writes for the `receipts` value of [`State::to_value`].
    fn hash_into(&self, hasher: &mut Sha256) {
        hasher.update(b"{");
        let mut first = true;
        self.walk(|k, e| {
            if !first {
                hasher.update(b",");
            }
            first = false;
            hasher.update(e.json(k).as_bytes());
        });
        hasher.update(b"}");
    }

    /// The segments this index shares with its copies, each once, with the head: what a measure of retained bytes
    /// counts once however many copies share a segment (`World::history_footprint`).
    pub fn segments(&self) -> impl Iterator<Item = &std::sync::Arc<ReceiptSegment>> {
        self.sealed.iter()
    }

    /// The canonical JSON bytes of a segment's entries (a withdrawn entry counts as its id).
    pub fn segment_bytes(seg: &ReceiptSegment) -> usize {
        Self::entry_bytes(seg)
    }

    fn entry_bytes<'a>(entries: impl IntoIterator<Item = (&'a String, &'a Option<std::sync::Arc<ReceiptEntry>>)>) -> usize {
        entries.into_iter().map(|(k, v)| v.as_ref().map_or(k.len(), |e| e.json(k).len())).sum()
    }

    pub fn head_bytes(&self) -> usize {
        Self::entry_bytes(&self.head)
    }
}

impl<'a> IntoIterator for &'a Receipts {
    type Item = (&'a String, &'a StoredReceipt);
    type IntoIter = std::vec::IntoIter<(&'a String, &'a StoredReceipt)>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

fn receipt_value(r: &StoredReceipt) -> Value {
    Value::map([("hash", r.payload_hash.as_str().into()), ("receipt", r.receipt.to_value())])
}

#[derive(Clone, Debug)]
pub struct State {
    pub world_id: String,
    pub tick: Tick,
    pub revision: u64,
    pub seed: u64,
    pub next_id: u64,
    pub next_event_seq: u64,
    pub next_sched: u64,
    /// The maps that grow with the world are [`SharedMap`]s: a copy of the state shares them whole, and a write copies
    /// the entry written and the path to it. Every tick and every transaction keeps a copy to roll back to, so what a
    /// transaction costs is what it writes, not what the world holds (EDICT 17, 26).
    pub entities: SharedMap<String, Entity>,
    pub accounts: SharedMap<String, Account>,
    pub relationships: SharedMap<String, Relationship>,
    pub rng: BTreeMap<String, RngStream>,
    pub scheduled: SharedMap<(Tick, u64), Intent>,
    /// Phase-aware scheduled work ordered by (due_tick, phase, priority, sequence) (spec 17, AT-20).
    pub phase_work: SharedMap<(Tick, u8, i64, u64), Intent>,
    pub receipts: Receipts,
    /// Committed events whose reactions were deferred by a limit.
    pub deferred: Vec<String>,
    /// Domain records by collection (individuals, places, institutions, ...), shared like the maps above: a world
    /// whose beliefs are its actors' (NEXUS §7) holds many times the records, and neither a tick nor a transaction
    /// may copy them all (EDICT §17: an equivalent recoverable transaction).
    pub records: SharedMap<String, Records>,
    /// The index over the two relationship-dimension collections (crate::dims): the values found by number,
    /// from either end, and the rows that decay. Derived, not state: never saved, hashed, exported or compared
    /// as state; a rollback, which puts back an earlier state whole, puts it back with the records it belongs to.
    pub dims: crate::dims::DimTable,
    /// For each resource the content declares `conserved` or with a `conserved_total`: what its accounts held in all,
    /// and how much of it had expired, at the last commitment (EDICT 12.2; BA-CAR-001 ED-03.T1). Derived, not state:
    /// never hashed or exported; rebuilt from the accounts and the journal by a restore. It is a field of the state so
    /// that a rollback, which puts back an earlier state, puts it back too. The transaction manager compares each
    /// commitment's change of these totals with the ledger events it commits (`World::commit`).
    pub ledger_totals: BTreeMap<String, (i64, i64)>,
}

impl State {
    pub fn new(world_id: &str, seed: u64) -> State {
        State {
            world_id: world_id.into(),
            tick: 0,
            revision: 0,
            seed,
            next_id: 1,
            next_event_seq: 1,
            next_sched: 1,
            entities: SharedMap::new(),
            accounts: SharedMap::new(),
            relationships: SharedMap::new(),
            rng: BTreeMap::new(),
            scheduled: SharedMap::new(),
            phase_work: SharedMap::new(),
            receipts: Receipts::default(),
            deferred: Vec::new(),
            records: SharedMap::new(),
            dims: Default::default(),
            ledger_totals: BTreeMap::new(),
        }
    }

    pub fn alloc_id(&mut self, kind: &str) -> String {
        let id = format!("{kind}:{}", self.next_id);
        self.next_id += 1;
        id
    }

    pub fn stream(&mut self, name: &str) -> &mut RngStream {
        let seed = self.seed;
        self.rng.entry(name.to_string()).or_insert_with(|| RngStream::seeded(seed, name))
    }

    pub fn rec(&self, coll: &str, id: &str) -> Option<&Value> {
        self.records.get(coll).and_then(|c| c.get(id))
    }

    pub fn recs(&self, coll: &str) -> impl Iterator<Item = (&String, &Value)> {
        self.records.get(coll).into_iter().flat_map(|c| c.iter())
    }

    /// The records of `coll` whose `field` is the text `said`, in id order.
    pub fn recs_saying(&self, coll: &str, field: &str, said: &str) -> Vec<(&String, &Value)> {
        self.records.get(coll).map(|c| c.saying(field, said)).unwrap_or_default()
    }

    /// The collection `coll`, writable, created when it does not exist. Every write to a collection goes through here;
    /// a write copies the record written and the path to it when a backup (a [`State::clone`]) shares them.
    pub fn collection_mut(&mut self, coll: &str) -> &mut Records {
        if coll == "dimensions" || coll == "relationship_dimensions" {
            // Nothing in src/ writes these two collections through this door today: they are written by
            // `put_new` and `update`, which bring the dimension table up to date themselves. A write through
            // this door would leave the table behind, so the next use of the table rebuilds it from the records
            // and names the difference, instead of holding on to what the records no longer say.
            self.dims.stale = true;
        }
        self.collection_write(coll)
    }

    /// The collection, writable, without marking the dimension table stale: the door `put_new` and `update`
    /// use, because they bring the table up to date from the record they wrote.
    fn collection_write(&mut self, coll: &str) -> &mut Records {
        if !self.records.contains_key(coll) {
            self.records.insert(coll.to_string(), Records::of(coll));
        }
        self.records.get_mut(coll).expect("held, or created above")
    }

    /// The record `id` of collection `coll`, writable: a copy of the record alone when the tick's backup shares it.
    /// `None` when the record does not exist; nothing is created.
    pub fn record_mut(&mut self, coll: &str, id: &str) -> Option<&mut Value> {
        self.collection_mut(coll).get_mut(id)
    }

    /// Inserts a new record carrying the standard metadata (id, type, ticks, revision, extensions).
    pub fn put_new(&mut self, coll: &str, id: &str, rtype: &str, fields: Vec<(&str, Value)>) {
        let mut m: BTreeMap<nexus::Text, Value> = fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
        m.insert("id".into(), id.into());
        m.insert("type".into(), rtype.into());
        m.insert("created_tick".into(), self.tick.into());
        m.insert("updated_tick".into(), self.tick.into());
        m.insert("revision".into(), 1.into());
        m.entry("extensions".into()).or_insert_with(|| Value::Map(BTreeMap::new().into()));
        self.collection_write(coll).insert(id.to_string(), Value::Map(m.into()));
        if coll == "dimensions" || coll == "relationship_dimensions" {
            let written = self.records.get(coll).and_then(|c| c.get_shared(id));
            if let Some(r) = written {
                self.dims.applied(coll, id, &r);
            }
        }
    }

    /// Sets fields on an existing record and bumps its revision. A record that does not exist is not created.
    pub fn update(&mut self, coll: &str, id: &str, fields: Vec<(&str, Value)>) {
        let tick = self.tick;
        if let Some(Value::Map(m)) = self.collection_write(coll).get_mut_for(id, &fields) {
            let m = &mut **m;
            let r = m.get("revision").and_then(Value::as_int).unwrap_or(0);
            for (k, v) in fields.into_iter().chain([("updated_tick", tick.into()), ("revision", (r + 1).into())]) {
                // A field that is there keeps its name, which need not be made again.
                match m.get_mut(k) {
                    Some(held) => *held = v,
                    None => drop(m.insert(k.into(), v)),
                }
            }
        }
        if coll == "dimensions" || coll == "relationship_dimensions" {
            let written = self.records.get(coll).and_then(|c| c.get_shared(id));
            if let Some(r) = written {
                self.dims.applied(coll, id, &r);
            }
        }
    }

    /// Everything held from `from` toward others in `dimension`: `(to, value)`, ordered by `to` as text.
    /// A name never seen returns an empty list.
    pub fn dims_from(&self, from: &str, dimension: &str) -> Vec<(String, i64)> {
        if self.dims.stale {
            return crate::dims::table_from_records(self).from_rows(from, dimension);
        }
        self.dims.from_rows(from, dimension)
    }

    /// Everything held toward `to` in `dimension`: `(from, value)`, ordered by `from` as text. A name never
    /// seen returns an empty list.
    pub fn dims_toward(&self, to: &str, dimension: &str) -> Vec<(String, i64)> {
        if self.dims.stale {
            return crate::dims::table_from_records(self).toward_rows(to, dimension);
        }
        self.dims.toward_rows(to, dimension)
    }

    /// The table held and the table the records say are one and the same: the same definitions, the same values
    /// from either end, the same moving rows, compared by text. Names the first difference, and fails while the
    /// table is stale.
    pub fn dims_match_records(&self) -> std::result::Result<(), String> {
        if self.dims.stale {
            return Err("the table is stale: the records changed outside the writes the table follows".to_string());
        }
        let fresh = crate::dims::table_from_records(self);
        self.dims.matches(&fresh)
    }

    /// The value held from `from` toward `to` in `dimension`, by text: from the table, or from the records
    /// when the table is stale. `None` when the dimension or the pair holds nothing.
    pub fn dim_held(&self, from: &str, to: &str, dimension: &str) -> Option<i64> {
        if self.dims.stale {
            crate::dims::held_from_records(self, from, to, dimension)
        } else {
            self.dims.held(from, to, dimension)
        }
    }

    /// What a reader of one value sees, by text: the value held, else the definition's initial, else unknown
    /// when the dimension was never defined -- from the table, or from the records when the table is stale.
    pub fn dim_value(&self, from: &str, to: &str, dimension: &str) -> Value {
        if self.dims.stale {
            crate::dims::value_from_records(self, from, to, dimension)
        } else {
            self.dims.read(from, to, dimension)
        }
    }

    /// Rebuilds the table from the records when it is stale; otherwise nothing. The first statement of the
    /// `&mut` doors a write through `collection_mut` could have walked through (`domain::apply`,
    /// `domain::decay`, `World::step`), so no reader after them answers from a table the records have
    /// left behind.
    pub fn dims_refresh(&mut self) {
        if self.dims.stale {
            self.dims = crate::dims::table_from_records(self);
        }
    }

    pub fn to_value(&self) -> Value {
        self.value(true)
    }

    /// The canonical value of everything but the receipt index: what a measure of retained bytes counts per copy,
    /// the receipts' shared segments being counted once (`World::history_footprint`).
    pub fn to_value_without_receipts(&self) -> Value {
        self.value(false)
    }

    fn value(&self, with_receipts: bool) -> Value {
        let mut m = BTreeMap::new();
        m.insert("world_id".into(), self.world_id.as_str().into());
        m.insert("tick".into(), self.tick.into());
        m.insert("revision".into(), (self.revision as i64).into());
        m.insert("seed".into(), (self.seed as i64).into());
        m.insert("next_id".into(), (self.next_id as i64).into());
        m.insert("next_event_seq".into(), (self.next_event_seq as i64).into());
        m.insert("next_sched".into(), (self.next_sched as i64).into());
        m.insert("entities".into(), map_values(&self.entities, entity_value));
        m.insert("accounts".into(), map_values(&self.accounts, account_value));
        m.insert("relationships".into(), map_values(&self.relationships, relationship_value));
        m.insert(
            "rng".into(),
            map_values(&self.rng, |r| Value::map([("state", (r.state as i64).into()), ("draws", (r.draws as i64).into())])),
        );
        m.insert(
            "scheduled".into(),
            Value::List(
                self.scheduled
                    .iter()
                    .map(|((t, s), i)| Value::map([("tick", (*t).into()), ("seq", (*s as i64).into()), ("intent", i.to_value())]))
                    .collect(),
            ),
        );
        if !self.phase_work.is_empty() {
            m.insert(
                "phase_work".into(),
                Value::List(
                    self.phase_work
                        .iter()
                        .map(|((t, ph, pr, s), i)| {
                            Value::map([
                                ("tick", (*t).into()),
                                ("phase", (*ph as i64).into()),
                                ("priority", (*pr).into()),
                                ("seq", (*s as i64).into()),
                                ("intent", i.to_value()),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        if with_receipts {
            m.insert("receipts".into(), Value::Map(self.receipts.iter().map(|(k, r)| (k.into(), receipt_value(r))).collect()));
        }
        m.insert("deferred".into(), Value::List(self.deferred.iter().map(|s| s.as_str().into()).collect()));
        m.insert("records".into(), Value::Map(self.records.iter().map(|(k, v)| (k.into(), Value::Map(v.iter().map(|(i, r)| (i.into(), r.clone())).collect()))).collect()));
        Value::Map(m.into())
    }

    /// The canonical state hash: SHA-256 of the canonical JSON of [`Self::to_value`] (`nexus::json::hash`), computed
    /// without building the receipt index's value: the state's other fields are encoded as a value, split where the
    /// `receipts` key falls in canonical order, and the receipts are streamed between the two halves from the JSON
    /// each keeps ([`Receipts`]). The same bytes, so the same hash.
    pub fn hash(&self) -> String {
        let Value::Map(mut rest) = self.to_value_without_receipts() else { unreachable!("a state is an object") };
        let after: BTreeMap<nexus::Text, Value> = rest.split_off("receipts");
        let (head, tail) = (nexus::json::encode(&Value::Map(rest)), nexus::json::encode(&Value::Map(after.into())));
        let mut h = Sha256::new();
        h.update(&head.as_bytes()[..head.len() - 1]);
        if head.len() > 2 {
            h.update(b",");
        }
        h.update(b"\"receipts\":");
        self.receipts.hash_into(&mut h);
        if tail.len() > 2 {
            h.update(b",");
            h.update(&tail.as_bytes()[1..]);
        } else {
            h.update(b"}");
        }
        nexus::json::hex(&h.finalize())
    }

    pub fn from_value(v: &Value) -> Result<State> {
        Self::from_value_with_defs(v, &BTreeMap::new())
    }

    /// Restores state and checks its resource records against the same definitions the live world uses.
    pub fn from_value_with_defs(v: &Value, defs: &BTreeMap<String, crate::rules::ResourceDef>) -> Result<State> {
        let u = |k: &str| -> Result<u64> {
            u64::try_from(req_int(v, k)?).map_err(|_| bad(&format!("{k} out of range")))
        };
        let mut s = State::new(&req_str(v, "world_id")?, req_int(v, "seed")? as u64);
        s.tick = req_int(v, "tick")?;
        s.revision = u("revision")?;
        s.next_id = u("next_id")?;
        s.next_event_seq = u("next_event_seq")?;
        s.next_sched = u("next_sched")?;
        for (k, x) in map_of(v, "entities")? {
            s.entities.insert(k.to_string(), entity_from(x)?);
        }
        for (k, x) in map_of(v, "accounts")? {
            s.accounts.insert(k.to_string(), account_from(x)?);
        }
        for (k, x) in map_of(v, "relationships")? {
            s.relationships.insert(k.to_string(), relationship_from(x)?);
        }
        for (k, x) in map_of(v, "rng")? {
            s.rng.insert(k.to_string(), RngStream { state: req_int(x, "state")? as u64, draws: req_int(x, "draws")? as u64 });
        }
        for x in list_of(v, "scheduled")? {
            s.scheduled.insert((req_int(x, "tick")?, req_int(x, "seq")? as u64), Intent::from_value(req(x, "intent")?)?);
        }
        if let Some(pw) = v.get("phase_work") {
            for x in pw.as_list().ok_or_else(|| bad("phase_work must be a list"))? {
                let t = req_int(x, "tick")?;
                let ph = u8::try_from(req_int(x, "phase")?).map_err(|_| bad("phase out of range"))?;
                let pr = req_int(x, "priority")?;
                let seq = req_int(x, "seq")? as u64;
                s.phase_work.insert((t, ph, pr, seq), Intent::from_value(req(x, "intent")?)?);
            }
        }
        for (k, x) in map_of(v, "receipts")? {
            s.receipts.insert(
                k.to_string(),
                StoredReceipt { payload_hash: req_str(x, "hash")?, receipt: Receipt::from_value(req(x, "receipt")?)? },
            );
        }
        for x in list_of(v, "deferred")? {
            s.deferred.push(x.as_str().ok_or_else(|| bad("deferred must hold strings"))?.to_string());
        }
        for (k, x) in map_of(v, "records")? {
            let coll = x.as_map().ok_or_else(|| bad("collection must be an object"))?;
            let records = s.records.get_or_insert_with(k.to_string(), || Records::of(k));
            coll.iter().for_each(|(i, r)| records.insert(i.to_string(), r.clone()));
        }
        // A restore fills the records without `put_new`: the table is marked stale and rebuilt before the
        // state is handed out, so no reader of `&self` meets it stale.
        s.dims.stale = true;
        s.dims = crate::dims::table_from_records(&s);
        s.dims.stale = false;
        s.validate_references_with_defs(defs)?;
        Ok(s)
    }

    /// Checks cross-record invariants. Used after restore.
    pub fn validate_references(&self) -> Result<()> {
        self.validate_references_with_defs(&BTreeMap::new())
    }

    pub fn validate_references_with_defs(&self, defs: &BTreeMap<String, crate::rules::ResourceDef>) -> Result<()> {
        for a in self.accounts.values() {
            if !self.entities.contains_key(&a.owner) {
                return Err(unknown(&a.owner));
            }
            if a.reserved.values().any(|q| *q < 0) {
                return Err(bad("negative reservation"));
            }
            for (r, q) in &a.balances {
                let allow_debt = defs.get(r).map_or(false, |d| d.allow_debt);
                if !allow_debt && *q < 0 {
                    return Err(bad("negative balance"));
                }
            }
            for (r, q) in &a.reserved {
                if *q > a.balance(r).max(0) {
                    return Err(bad("reservation exceeds balance"));
                }
            }
            for (r, credits) in &a.expiring {
                if credits.iter().any(|(_, q)| *q <= 0) || credits.windows(2).any(|w| w[0].0 > w[1].0) {
                    return Err(bad(&format!("expiring credits of {r} in {} must be positive and in the order they expire", a.id)));
                }
                if credits.iter().map(|(_, q)| q).sum::<i64>() != a.balance(r).max(0) {
                    return Err(bad(&format!("expiring credits of {r} in {} do not add up to its balance {}", a.id, a.balance(r))));
                }
                if defs.get(r).is_some_and(|d| d.expiry_ticks.is_none()) {
                    return Err(bad(&format!("{} holds expiring credits of {r}, which does not expire", a.id)));
                }
            }
        }
        for r in self.relationships.values() {
            for e in [&r.from, &r.to] {
                if !self.entities.get(e).map_or(false, |x| x.active) {
                    return Err(unknown(e));
                }
            }
        }
        let known = |coll: &str, id: &Value| -> bool { id.as_str().map_or(true, |i| self.rec(coll, i).is_some()) };
        for (id, v) in self.recs("individuals") {
            if !self.entities.contains_key(id) {
                return Err(unknown(id));
            }
            if !v.get("place_id").map_or(true, |p| known("places", p)) {
                return Err(bad("individual references an unknown place"));
            }
        }
        for (_, v) in self.recs("place_links") {
            if !(v.get("from").map_or(false, |p| known("places", p)) && v.get("to").map_or(false, |p| known("places", p))) {
                return Err(bad("place link references an unknown place"));
            }
        }
        for (_, v) in self.recs("memberships") {
            if !(v.get("institution").map_or(false, |p| known("institutions", p)) && v.get("individual").map_or(false, |p| known("individuals", p))) {
                return Err(bad("membership references an unknown record"));
            }
        }
        for (_, v) in self.recs("offices") {
            if !v.get("institution").map_or(false, |p| known("institutions", p)) || !v.get("holder").map_or(true, |p| known("individuals", p)) {
                return Err(bad("office references an unknown record"));
            }
        }
        for (_, v) in self.recs("commitments") {
            if !(v.get("debtor").map_or(false, |p| known("individuals", p)) && v.get("creditor").map_or(false, |p| known("individuals", p))) {
                return Err(bad("commitment references an unknown individual"));
            }
        }
        for (_, v) in self.recs("beliefs") {
            if !v.get("confidence").and_then(Value::as_int).map_or(false, |c| (0..=1000).contains(&c)) {
                return Err(bad("belief confidence outside 0..1000"));
            }
        }
        Ok(())
    }
}

pub fn bad(m: &str) -> NexusError {
    NexusError::new(ErrorCode::InvalidSchema, m)
}

pub fn unknown(id: &str) -> NexusError {
    NexusError::new(ErrorCode::UnknownReference, format!("unknown reference {id}"))
}

fn map_values<'a, T: 'a>(m: impl IntoIterator<Item = (&'a String, &'a T)>, f: impl Fn(&T) -> Value) -> Value {
    Value::Map(m.into_iter().map(|(k, v)| (k.into(), f(v))).collect())
}

fn map_of<'a>(v: &'a Value, k: &str) -> Result<&'a BTreeMap<nexus::Text, Value>> {
    req(v, k)?.as_map().ok_or_else(|| bad(&format!("{k} must be an object")))
}

fn list_of<'a>(v: &'a Value, k: &str) -> Result<&'a [Value]> {
    req(v, k)?.as_list().ok_or_else(|| bad(&format!("{k} must be a list")))
}

fn ints(m: &BTreeMap<String, i64>) -> Value {
    Value::Map(m.iter().map(|(k, v)| (k.into(), Value::Int(*v))).collect())
}

fn ints_from(v: &Value, k: &str) -> Result<BTreeMap<String, i64>> {
    map_of(v, k)?.iter().map(|(k, x)| Ok((k.into(), x.as_int().ok_or_else(|| bad("expected integer"))?))).collect()
}

fn entity_value(e: &Entity) -> Value {
    Value::map([
        ("id", e.id.as_str().into()),
        ("type", e.etype.as_str().into()),
        ("attrs", Value::Map(e.attrs.clone().into())),
        ("active", e.active.into()),
        ("created_tick", e.created_tick.into()),
        ("updated_tick", e.updated_tick.into()),
        ("revision", (e.revision as i64).into()),
    ])
}

fn entity_from(v: &Value) -> Result<Entity> {
    Ok(Entity {
        id: req_str(v, "id")?,
        etype: req_str(v, "type")?,
        attrs: map_of(v, "attrs")?.clone(),
        active: req(v, "active")?.as_bool().ok_or_else(|| bad("active must be bool"))?,
        created_tick: req_int(v, "created_tick")?,
        updated_tick: req_int(v, "updated_tick")?,
        revision: req_int(v, "revision")? as u64,
    })
}

fn account_value(a: &Account) -> Value {
    let mut v = Value::map([
        ("id", a.id.as_str().into()),
        ("owner", a.owner.as_str().into()),
        ("balances", ints(&a.balances)),
        ("reserved", ints(&a.reserved)),
        ("active", a.active.into()),
        ("created_tick", a.created_tick.into()),
        ("updated_tick", a.updated_tick.into()),
        ("revision", (a.revision as i64).into()),
    ]);
    // Only an account holding credits of a type that expires has the field, so the record (and the state hash)
    // of every other account is what it was before expiry existed.
    if !a.expiring.is_empty() {
        let credits = a.expiring.iter().map(|(r, l)| {
            let l = l.iter().map(|(t, q)| Value::map([("expires_tick", (*t).into()), ("quantity", (*q).into())]));
            (r.into(), Value::List(l.collect()))
        });
        if let Value::Map(m) = &mut v {
            m.insert("expiring".into(), Value::Map(credits.collect()));
        }
    }
    v
}

fn expiring_from(v: &Value) -> Result<BTreeMap<String, Vec<(Tick, i64)>>> {
    let Some(m) = v.get("expiring") else { return Ok(BTreeMap::new()) };
    let m = m.as_map().ok_or_else(|| bad("expiring must be an object of resource to credits"))?;
    m.iter()
        .map(|(r, l)| {
            let l = l.as_list().ok_or_else(|| bad("expiring credits must be a list"))?;
            let credits = l.iter().map(|c| Ok((req_int(c, "expires_tick")?, req_int(c, "quantity")?))).collect::<Result<Vec<_>>>()?;
            Ok((r.into(), credits))
        })
        .collect()
}

fn account_from(v: &Value) -> Result<Account> {
    Ok(Account {
        id: req_str(v, "id")?,
        owner: req_str(v, "owner")?,
        balances: ints_from(v, "balances")?,
        reserved: ints_from(v, "reserved")?,
        expiring: expiring_from(v)?,
        active: req(v, "active")?.as_bool().ok_or_else(|| bad("active must be bool"))?,
        created_tick: req_int(v, "created_tick")?,
        updated_tick: req_int(v, "updated_tick")?,
        revision: req_int(v, "revision")? as u64,
    })
}

fn relationship_value(r: &Relationship) -> Value {
    Value::map([
        ("id", r.id.as_str().into()),
        ("kind", r.kind.as_str().into()),
        ("from", r.from.as_str().into()),
        ("to", r.to.as_str().into()),
        ("attrs", Value::Map(r.attrs.clone().into())),
        ("created_tick", r.created_tick.into()),
    ])
}

fn relationship_from(v: &Value) -> Result<Relationship> {
    Ok(Relationship {
        id: req_str(v, "id")?,
        kind: req_str(v, "kind")?,
        from: req_str(v, "from")?,
        to: req_str(v, "to")?,
        attrs: map_of(v, "attrs")?.clone(),
        created_tick: req_int(v, "created_tick")?,
    })
}

pub fn entity_projection(e: &Entity, privileged: bool) -> Value {
    let mut v = entity_value(e);
    if !privileged {
        if let Value::Map(m) = &mut v {
            if let Some(Value::Map(a)) = m.get_mut("attrs") {
                a.retain(|k, _| !k.starts_with("private."));
            }
        }
    }
    v
}

pub fn account_projection(a: &Account) -> Value {
    account_value(a)
}

pub fn relationship_projection(r: &Relationship) -> Value {
    relationship_value(r)
}
