//! Authoritative world state records and their canonical value forms.

mod availability;
use crate::table::{self, plain, Keyed, Kind, Sorted, Table, DECLS};
use nexus::message::{req, req_int, req_str};
use nexus::{Cell, ErrorCode, Intent, Label, LabelSpace, Labels, NexusError, Receipt, Result, Tick, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The checkpoint envelope's format. 3 adds `decision_leases` (Addendum 01 E12.3: "decision authority epochs"); a
/// version 1 or 2 checkpoint restores with none. 4 names a completed external task `completed` (spec 19), where
/// earlier formats wrote `resolved`; the migration renames the record.
pub const FORMAT_VERSION: i64 = 4;
/// Opt-in bounded-history envelope. Its logical state and state hash are still v4.
pub const RETAINED_FORMAT_VERSION: i64 = 5;
pub const ACK_FORMAT_VERSION: i64 = 6;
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

/// A name with a cell beside it, kept in the order of the names' numbers: an entity's attributes, a relationship's.
/// Found by halving, with no text compared.
pub type Attrs = Vec<(Label, Cell)>;

fn attr<'a>(attrs: &'a Attrs, key: Label) -> &'a Cell {
    static ABSENT: Cell = Cell::Absent;
    attrs.binary_search_by_key(&key, |(k, _)| *k).map_or(&ABSENT, |at| &attrs[at].1)
}

fn set_attr(attrs: &mut Attrs, key: Label, cell: Cell) -> Cell {
    match attrs.binary_search_by_key(&key, |(k, _)| *k) {
        Ok(at) => std::mem::replace(&mut attrs[at].1, cell),
        Err(at) => {
            attrs.insert(at, (key, cell));
            Cell::Absent
        }
    }
}

fn attrs_of(m: &BTreeMap<nexus::Text, Value>, space: &mut LabelSpace) -> Attrs {
    let mut attrs: Attrs = m.iter().map(|(k, v)| (space.intern(k), plain(v))).collect();
    attrs.sort_by_key(|(k, _)| *k);
    attrs
}

fn attrs_value(attrs: &Attrs, space: &LabelSpace) -> Value {
    Value::Map(attrs.iter().filter_map(|(k, c)| Some((space.name(*k).into(), c.to_value(space)?))).collect())
}

/// An entity: a row of the entity table. The attributes its type does not declare are cells beside the labels
/// of their names, label-sorted; the attributes its type declares live in the type population's columns, and
/// `row` is the entity's place among them (zero when its type declares none). A text among its own attributes
/// is kept as text (no entity type declares which of its attributes hold names).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entity {
    pub id: Label,
    pub etype: Label,
    pub attrs: Attrs,
    /// The entity's row in its type's population, when the type declares attributes.
    pub row: u32,
    pub active: bool,
    pub created_tick: Tick,
    pub updated_tick: Tick,
    pub revision: u64,
}

impl Entity {
    /// The attribute `key`: absent when the entity has none of that name.
    pub fn attr(&self, key: Label) -> &Cell {
        attr(&self.attrs, key)
    }

    /// Writes the attribute and returns what it held.
    pub fn set_attr(&mut self, key: Label, cell: Cell) -> Cell {
        set_attr(&mut self.attrs, key, cell)
    }
}

/// What an account holds of one resource type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub resource: Label,
    /// `None` until the balance is first written: an account's record names only the resources it has held.
    pub balance: Option<i64>,
    /// `None` until a quantity is first reserved.
    pub reserved: Option<i64>,
    /// The credits of a resource type with `expiry_ticks` that have not yet been spent or expired, as
    /// `(expires_tick, quantity)` in the order they expire (EDICT 12.1 "optional expiry rules"). A credit expires
    /// `expiry_ticks` after the tick it was made; a debit takes the credit that expires first. The quantities add up
    /// to the balance when it is positive, and to nothing otherwise. Empty for a type without expiry.
    pub expiring: Vec<(Tick, i64)>,
}

/// An account: a row of the account table, with a line for each resource type it has held, found by the label of
/// the resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: Label,
    pub owner: Label,
    pub lines: Vec<Line>,
    pub active: bool,
    pub created_tick: Tick,
    pub updated_tick: Tick,
    pub revision: u64,
}

impl Account {
    fn line(&self, resource: Label) -> Option<&Line> {
        self.lines.binary_search_by_key(&resource, |l| l.resource).ok().map(|at| &self.lines[at])
    }

    fn line_mut(&mut self, resource: Label) -> &mut Line {
        let at = match self.lines.binary_search_by_key(&resource, |l| l.resource) {
            Ok(at) => at,
            Err(at) => {
                self.lines.insert(at, Line { resource, balance: None, reserved: None, expiring: Vec::new() });
                at
            }
        };
        &mut self.lines[at]
    }

    pub fn balance(&self, resource: Label) -> i64 {
        self.line(resource).and_then(|l| l.balance).unwrap_or(0)
    }

    pub fn reserved(&self, resource: Label) -> i64 {
        self.line(resource).and_then(|l| l.reserved).unwrap_or(0)
    }

    pub fn available(&self, resource: Label) -> i64 {
        self.line(resource).map_or(0, |l| l.balance.unwrap_or(0) - l.reserved.unwrap_or(0))
    }

    pub fn set_reserved(&mut self, resource: Label, quantity: i64) {
        self.line_mut(resource).reserved = Some(quantity);
    }

    /// The credits of `resource` that have not expired, in the order they expire.
    pub fn expiring(&self, resource: Label) -> &[(Tick, i64)] {
        self.line(resource).map_or(&[], |l| &l.expiring)
    }

    /// Sets `resource`'s balance at `tick`. For a type that expires `expiry` ticks after a credit, an increase of
    /// the positive balance is a credit expiring at `tick + expiry`, and a decrease takes the credits that expire
    /// first (EDICT 12.1). A credit to a balance in debt pays the debt first; only what it leaves above zero can
    /// expire. For a type without expiry (`None`) only the balance changes.
    pub fn set_balance(&mut self, resource: Label, balance: i64, tick: Tick, expiry: Option<Tick>) {
        let line = self.line_mut(resource);
        line.balance = Some(balance);
        let Some(expiry) = expiry else { return };
        let credits = &mut line.expiring;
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
    }

    /// Removes, at `tick`, the quantity of `resource` whose credits have expired by then, and returns it. A reserved
    /// quantity does not expire while it is reserved: at most the available quantity is removed, and an expired
    /// credit held by a reservation stays due until the reservation is released.
    pub fn expire_due(&mut self, resource: Label, tick: Tick) -> i64 {
        let available = self.available(resource).max(0);
        let Ok(at) = self.lines.binary_search_by_key(&resource, |l| l.resource) else { return 0 };
        let line = &mut self.lines[at];
        let due: i64 = line.expiring.iter().take_while(|(t, _)| *t <= tick).map(|(_, q)| q).sum();
        let quantity = due.min(available);
        if quantity > 0 {
            take_oldest(&mut line.expiring, quantity);
            line.balance = Some(line.balance.unwrap_or(0) - quantity);
        }
        quantity
    }

    /// The tick after `now` at which some credit of this account can next expire: the earliest credit's expiry, or
    /// the next tick for an expired credit that is no longer held by a reservation. `None` when nothing can.
    pub fn next_expiry(&self, now: Tick) -> Option<Tick> {
        self.lines
            .iter()
            .filter_map(|l| match l.expiring.first() {
                Some((t, _)) if *t > now => Some(*t),
                Some(_) if l.balance.unwrap_or(0) - l.reserved.unwrap_or(0) > 0 => Some(now + 1),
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

/// A directed association between two entities: a row of the relationship table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relationship {
    pub id: Label,
    pub kind: Label,
    pub from: Label,
    pub to: Label,
    pub attrs: Attrs,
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
pub type ReceiptSegment = BTreeMap<String, Option<Arc<ReceiptEntry>>>;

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
/// backup a tick or a transaction takes, a checkpoint the world records), and a small head of recent writes, runs
/// of ids in order ([`Sorted`]) of which a write copies only the run it writes.
/// An operation id is text a host made up, and it is looked up as text: this is an edge, where a command arrives.
/// A write goes to the head. A full head is sealed into a segment, and a segment no larger than the one sealed after
/// it is merged with it into a new segment (the old ones stay with whatever copy shares them) up to a largest size,
/// so a world with n receipts has O(n / 65,536 + log n) segments and each receipt is copied a bounded number of times
/// over its life (at most 8 merges). A lookup reads the head,
/// then the segments from the newest. A receipt withdrawn while an older segment holds it is shadowed by an empty
/// entry, dropped when it reaches the oldest segment. Each receipt keeps its canonical JSON once made, so the state
/// hash ([`State::hash`]) streams it instead of encoding every receipt again.
#[derive(Clone, Default)]
pub struct Receipts {
    sealed: Vec<Arc<ReceiptSegment>>,
    head: Sorted<Arc<str>, Option<Arc<ReceiptEntry>>>,
    // Only explicitly acknowledged, terminal operations participate. A live
    // receipt always takes precedence over the closed part of its stream.
    closed: Arc<BTreeMap<String, i64>>,
    // Numbers allocated to a delayed sender before the watermark advanced.
    reserved: Arc<std::collections::BTreeSet<String>>,
    recent: Arc<std::collections::VecDeque<String>>,
    recent_ids: Arc<std::collections::BTreeSet<String>>,
    removed: usize,
    len: usize,
}

fn sought(id: &str) -> impl Fn(&Arc<str>) -> std::cmp::Ordering + '_ {
    move |k| (**k).cmp(id)
}

/// An ordered operation stream uses a stable prefix and a canonical decimal
/// sequence. Distinct spellings (e.g. job.03) never alias an acknowledged id.
pub fn receipt_sequence(id: &str) -> Option<(&str, i64)> {
    let prefix = id.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &id[prefix.len()..];
    if prefix.is_empty() || (digits.starts_with('0') && digits.len() > 1) { return None; }
    Some((prefix, digits.parse().ok()?))
}

impl Receipts {
    pub(crate) fn recent_len(&self) -> usize { self.recent.len() }

    pub(crate) fn acknowledged(&self) -> bool {
        !self.closed.is_empty() || !self.recent.is_empty()
    }

    pub(crate) fn retired(&self, id: &str) -> bool {
        receipt_sequence(id).is_some_and(|(p, n)| self.closed.get(p).is_some_and(|&last| n <= last))
            && !self.contains_key(id) && !self.reserved.contains(id)
    }

    pub(crate) fn acknowledge(&mut self, ids: &[String], keep: usize, pending: &[String]) {
        // Snapshot the exceptions before advancing. No later call can reopen
        // an expired number by presenting it as a delayed command.
        let mut reserved: std::collections::BTreeSet<_> = pending.iter()
            .filter(|id| !self.retired(id) && !self.contains_key(id)).cloned().collect();
        for id in ids {
            if Arc::make_mut(&mut self.recent_ids).insert(id.clone()) {
                Arc::make_mut(&mut self.recent).push_back(id.clone());
            }
        }
        while self.recent.len() > keep {
            let id = Arc::make_mut(&mut self.recent).pop_front().unwrap();
            Arc::make_mut(&mut self.recent_ids).remove(&id);
            let (prefix, n) = receipt_sequence(&id).unwrap();
            let last = Arc::make_mut(&mut self.closed).entry(prefix.to_owned()).or_default();
            *last = (*last).max(n);
            self.remove(&id);
        }
        reserved.retain(|id| receipt_sequence(id).is_some_and(|(p,n)| self.closed.get(p).is_some_and(|&last| n <= last)));
        self.reserved = Arc::new(reserved);
    }

    fn restore_acknowledgements(&mut self, v: &Value) -> Result<()> {
        for (key, n) in map_of(v, "closed")? {
            if key.is_empty() || key.ends_with(|c: char| c.is_ascii_digit()) {
                return Err(bad("invalid receipt prefix"));
            }
            Arc::make_mut(&mut self.closed).insert(key.to_string(), n.as_int().filter(|&n| n >= 0).ok_or_else(|| bad("invalid receipt sequence"))?);
        }
        for x in list_of(v, "reserved")? {
            let id = x.as_str().ok_or_else(|| bad("expected reserved receipt id"))?;
            if !receipt_sequence(id).is_some_and(|(p,n)| self.closed.get(p).is_some_and(|&last| n <= last))
                || !Arc::make_mut(&mut self.reserved).insert(id.to_owned()) {
                return Err(bad("invalid reserved receipt"));
            }
        }
        for x in list_of(v, "recent")? {
            let id = x.as_str().ok_or_else(|| bad("expected receipt id"))?;
            if receipt_sequence(id).is_none() || !self.get(id).is_some_and(|r| r.receipt.status.is_terminal())
                || !Arc::make_mut(&mut self.recent_ids).insert(id.to_owned()) {
                return Err(bad("invalid acknowledged receipt"));
            }
            Arc::make_mut(&mut self.recent).push_back(id.to_owned());
        }
        Ok(())
    }

    fn entry(&self, id: &str) -> Option<&Option<Arc<ReceiptEntry>>> {
        self.head.get_with(sought(id)).or_else(|| self.sealed.iter().rev().find_map(|seg| seg.get(id)))
    }

    pub fn get(&self, id: &str) -> Option<&StoredReceipt> {
        self.entry(id).and_then(|e| e.as_deref()).map(|e| &e.receipt)
    }

    pub fn contains_key(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// The receipt of `id`, writable: copied into the head first when a shared segment holds it.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut StoredReceipt> {
        if self.head.get_with(sought(id)).is_none() {
            let found = self.sealed.iter().rev().find_map(|seg| seg.get(id)).cloned().flatten()?;
            self.head.insert_with(id.into(), Some(found), sought(id));
        }
        let entry = Arc::make_mut(self.head.get_mut_with(sought(id))?.as_mut()?);
        entry.json = std::sync::OnceLock::new();
        Some(&mut entry.receipt)
    }

    pub fn insert(&mut self, id: String, receipt: StoredReceipt) {
        if !self.contains_key(&id) {
            self.len += 1;
        }
        self.head.insert_with(id.as_str().into(), Some(Arc::new(ReceiptEntry::new(receipt))), sought(&id));
        self.seal();
    }

    /// Forgets `id` (a withdrawn operation; NEXUS `WITHDRAW_REASON`) and returns what was stored for it.
    pub fn remove(&mut self, id: &str) -> Option<StoredReceipt> {
        let held = self.get(id).cloned()?;
        self.len -= 1;
        if self.sealed.iter().any(|seg| seg.contains_key(id)) {
            self.removed += 1;
            self.head.insert_with(id.into(), None, sought(id));
            self.seal();
        } else {
            self.head.remove_with(sought(id));
        }
        // Tombstones hide old immutable segments but cannot reclaim them.
        // Repack amortized, leaving existing history snapshots untouched.
        if self.removed >= self.len.max(RECEIPT_HEAD) {
            let mut live = ReceiptSegment::new();
            self.walk(|key, _| { live.insert(key.to_owned(), self.entry(key).unwrap().clone()); });
            self.sealed.clear();
            if !live.is_empty() { self.sealed.push(Arc::new(live)); }
            self.head.clear();
            self.removed = 0;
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
        self.sealed.push(Arc::new(self.head.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()));
        self.head.clear();
        while self.sealed.len() >= 2 && {
            let (older, newer) = (self.sealed[self.sealed.len() - 2].len(), self.sealed[self.sealed.len() - 1].len());
            older <= newer && older + newer <= RECEIPT_SEGMENT_MAX
        } {
            let newer = self.sealed.pop().unwrap();
            let older = self.sealed.pop().unwrap();
            let mut merged: ReceiptSegment = (*older).clone();
            merged.extend(newer.iter().map(|(k, v)| (k.to_string(), v.clone())));
            if self.sealed.is_empty() {
                merged.retain(|_, v| v.is_some());
            }
            self.sealed.push(Arc::new(merged));
        }
    }

    /// Calls `f` for every receipt in id order: a merge of the segments and the head, the newest holder of an id
    /// winning, a withdrawn id skipped.
    fn walk<'a>(&'a self, mut f: impl FnMut(&'a str, &'a ReceiptEntry)) {
        type Source<'a> = Box<dyn Iterator<Item = (&'a str, &'a Option<Arc<ReceiptEntry>>)> + 'a>;
        let mut sources: Vec<std::iter::Peekable<Source<'a>>> = self
            .sealed
            .iter()
            .map(|s| Box::new(s.iter().map(|(k, v)| (k.as_str(), v))) as Source<'a>)
            .chain(std::iter::once(Box::new(self.head.iter().map(|(k, v)| (&**k, v))) as Source<'a>))
            .map(Iterator::peekable)
            .collect();
        loop {
            let mut least: Option<&'a str> = None;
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
    pub fn iter(&self) -> std::vec::IntoIter<(&str, &StoredReceipt)> {
        let mut out = Vec::with_capacity(self.len);
        self.walk(|k, e| out.push((k, &e.receipt)));
        out.into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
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
    pub fn segments(&self) -> impl Iterator<Item = &Arc<ReceiptSegment>> {
        self.sealed.iter()
    }

    /// The canonical JSON bytes of a segment's entries (a withdrawn entry counts as its id).
    pub fn segment_bytes(seg: &ReceiptSegment) -> usize {
        Self::entry_bytes(seg.iter().map(|(k, v)| (k.as_str(), v)))
    }

    fn entry_bytes<'a>(entries: impl IntoIterator<Item = (&'a str, &'a Option<Arc<ReceiptEntry>>)>) -> usize {
        entries.into_iter().map(|(k, v)| v.as_ref().map_or(k.len(), |e| e.json(k).len())).sum()
    }

    pub fn head_bytes(&self) -> usize {
        Self::entry_bytes(self.head.iter().map(|(k, v)| (&**k, v)))
    }
}

impl<'a> IntoIterator for &'a Receipts {
    type Item = (&'a str, &'a StoredReceipt);
    type IntoIter = std::vec::IntoIter<(&'a str, &'a StoredReceipt)>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

fn receipt_value(r: &StoredReceipt) -> Value {
    Value::map([("hash", r.payload_hash.as_str().into()), ("receipt", r.receipt.to_value())])
}

// The key already names the operation. Only ordinary successful receipts have
// three variable fields left. Keep the full object for all other cases, including
// queued work, errors, external tasks, and successful operations with details.
fn saved_receipt(id: &str, entry: &StoredReceipt) -> Value {
    let r = &entry.receipt;
    if r.operation_id != id || r.status != nexus::Status::Completed || r.code.is_some()
        || !r.message.is_empty() || r.details != Value::Null || r.external_task_id.is_some() {
        return receipt_value(entry);
    }
    Value::List(vec![
        entry.payload_hash.as_str().into(),
        r.authority_revision.as_deref().map_or(Value::Null, Value::from),
        Value::List(r.event_refs.iter().map(|s| s.as_str().into()).collect()),
    ])
}

/// Expand the checkpoint representation before the canonical state hash check.
pub(crate) fn expand_receipts(value: &mut Value) -> Result<()> {
    let Value::Map(state) = value else { return Err(bad("state must be an object")) };
    let Some(Value::Map(index)) = state.get_mut("receipts") else { return Err(bad("missing receipt index")) };
    for (id, v) in index.iter_mut() {
        let Value::List(row) = v else { continue };
        let [Value::Str(hash), revision, Value::List(events)] = row.as_slice() else {
            return Err(bad("invalid compact receipt"));
        };
        let mut r = Receipt::new(id.as_str(), nexus::Status::Completed);
        r.authority_revision = match revision {
            Value::Null => None,
            Value::Str(s) => Some(s.to_string()),
            _ => return Err(bad("invalid compact receipt revision")),
        };
        r.event_refs = events.iter().map(|v| v.as_str().map(str::to_owned)
            .ok_or_else(|| bad("invalid compact receipt event"))).collect::<Result<_>>()?;
        *v = receipt_value(&StoredReceipt { payload_hash: hash.to_string(), receipt: r });
    }
    Ok(())
}

/// Derived indexes share the lifetime of the account rows, including
/// transaction rollback and the inner savepoint of a multi-leg transfer.
/// Totals track actual balance writes independently of proposed events.
#[derive(Clone, Default)]
pub struct Accounts {
    rows: Keyed<Account>,
    totals: crate::table::Trie<i128>,
    due: Sorted<(Tick, Label)>,
}

impl std::ops::Deref for Accounts {
    type Target = Keyed<Account>;
    fn deref(&self) -> &Self::Target { &self.rows }
}

impl Accounts {
    fn expiry(a: &Account) -> Option<Tick> {
        // Held credits cannot expire. A release makes them eligible again
        // even when their original deadline has already passed.
        a.lines.iter().filter(|line| line.balance.unwrap_or(0) > line.reserved.unwrap_or(0))
            .filter_map(|line| line.expiring.first().map(|pair| pair.0)).min()
    }

    pub(crate) fn insert(&mut self, space: &LabelSpace, id: Label, a: Account) {
        if let Some(when) = Self::expiry(&a) { self.due.insert((when,id), ()); }
        for line in &a.lines {
            self.add(line.resource, i128::from(line.balance.unwrap_or(0)));
        }
        self.rows.insert(space, id, a);
    }

    fn add(&mut self, resource: Label, delta: i128) {
        if delta != 0 {
            let value = self.total(resource) + delta;
            self.totals.insert(resource.raw(), value);
        }
    }

    pub(crate) fn total(&self, resource: Label) -> i128 {
        self.totals.get(resource.raw()).copied().unwrap_or(0)
    }

    /// Change the one resource line and update the two independent indexes.
    pub(crate) fn change<T>(&mut self, id: Label, resource: Label, f: impl FnOnce(&mut Account) -> T) -> T {
        let a = self.rows.get_mut(id).expect("validated account");
        let before = a.balance(resource);
        let old = Self::expiry(a);
        let result = f(a);
        let new = Self::expiry(a);
        let delta = i128::from(a.balance(resource)) - i128::from(before);
        if old != new {
            if let Some(t) = old { self.due.remove(&(t,id)); }
            if let Some(t) = new { self.due.insert((t,id), ()); }
        }
        self.add(resource, delta);
        result
    }

    pub(crate) fn deactivate(&mut self, id: Label, tick: Tick) {
        let a = self.rows.get_mut(id).expect("validated account");
        a.active = false;
        a.updated_tick = tick;
        a.revision += 1;
    }

    pub(crate) fn next_due(&self) -> Option<Tick> {
        self.due.first().map(|((t,_),_)| *t)
    }

    pub(crate) fn due_at(&self, tick: Tick) -> Vec<Label> {
        self.due.keys().take_while(|(t,_)| *t <= tick).map(|(_,id)| *id).collect()
    }
}

static ABSENT_CELL: Cell = Cell::Absent;

/// The rows a chunk of a column holds. A write copies one chunk, so what a write costs does not grow with the
/// population (EDICT 26).
const COLUMN_CHUNK: usize = 128;

/// One declared attribute of a population: the cells of the entities of the type, in chunks of rows, indexed by
/// the entity's row. Shared with every copy of the state; a write copies the one chunk it writes.
#[derive(Clone, Default)]
struct Column {
    chunks: Vec<std::sync::Arc<Vec<Cell>>>,
}

impl Column {
    fn cell(&self, row: u32) -> &Cell {
        self.chunks.get(row as usize / COLUMN_CHUNK).and_then(|c| c.get(row as usize % COLUMN_CHUNK)).unwrap_or(&ABSENT_CELL)
    }

    fn set(&mut self, row: u32, cell: Cell) {
        let (chunk, at) = (row as usize / COLUMN_CHUNK, row as usize % COLUMN_CHUNK);
        while self.chunks.len() <= chunk {
            self.chunks.push(std::sync::Arc::new(Vec::new()));
        }
        let cells = std::sync::Arc::make_mut(&mut self.chunks[chunk]);
        while cells.len() <= at {
            cells.push(Cell::Absent);
        }
        cells[at] = cell;
    }
}

/// The population of one declared entity type: one column per declared attribute, in declaration order, and the
/// next row a new entity of the type takes. The declared attributes of an entity are the one authoritative copy
/// in these columns (the entity's own pairs hold only what the type does not declare); the value form of an
/// entity carries its attributes, so a restore rebuilds the population from them. State, but never saved as
/// columns: shared through every copy-on-write backup, copied a chunk at a time.
#[derive(Clone, Default)]
struct Population {
    columns: Vec<Column>,
    next: u32,
}

impl Population {
    fn cell(&self, col: usize, row: u32) -> &Cell {
        self.columns.get(col).map_or(&ABSENT_CELL, |c| c.cell(row))
    }

    fn set(&mut self, col: usize, row: u32, cell: Cell) {
        if let Some(c) = self.columns.get_mut(col) {
            c.set(row, cell);
        }
    }

    /// Takes the next row, holding `cells` (one per column) at it.
    fn take_row(&mut self, cells: &[Cell]) -> u32 {
        let row = self.next;
        self.next += 1;
        for (c, cell) in self.columns.iter_mut().zip(cells) {
            c.set(row, cell.clone());
        }
        row
    }
}

/// The declared layout of the content's entity types: for each declared type, its attribute names' labels in
/// column order, and where each name's column is. Built once when a world is made from the content
/// (`Content::entity_types`), shared by every copy of the state, never saved and not hashed: the columns are
/// state, the layout is content.
#[derive(Default)]
pub struct EntityLayout {
    types: table::Trie<(Vec<Label>, table::Trie<usize>)>,
}

/// The world's state: its own tables, and the label space their names are numbers of.
#[derive(Clone)]
pub struct State {
    pub world_id: String,
    pub tick: Tick,
    pub revision: u64,
    pub seed: u64,
    pub next_id: u64,
    pub next_event_seq: u64,
    pub next_sched: u64,
    /// The label space (NEXUS): a number for every name this state holds. A copy of the state shares it, and a
    /// composition gives every engine the same one (`World::create_in`). A name is added and never taken back, so a
    /// rollback leaves it as it is.
    pub labels: Labels,
    /// Entities, accounts and relationships: rows found by the label of their id (`crate::table`). A copy of the
    /// state shares them whole, and a write copies the row written and the path to it. Every tick and every
    /// transaction keeps a copy to roll back to, so what a transaction costs is what it writes, not what the world
    /// holds (EDICT 17, 26).
    pub entities: Keyed<Entity>,
    pub(crate) availability: availability::Availability,
    pub(crate) relations: availability::Relations,
    /// The entities of each entity type, in canonical order: derived, kept by entity creation and restore, never
    /// saved. What a stabilization rule's or an invariant's entity-type walk reads, instead of asking every
    /// entity.
    entity_types: table::Trie<Sorted<Label>>,
    /// The populations of the declared entity types: one column of cells per declared attribute, the one
    /// authoritative copy of the declared attributes.
    populations: table::Trie<Population>,
    /// The declared layout of the content's entity types (EntityLayout): attached when a world is made from its
    /// content, and when a state is restored into one. A state without it (one built by from_value alone) holds
    /// every attribute on the entity's own pairs, as it always did.
    entity_layout: std::sync::Arc<EntityLayout>,
    /// The entity attribute cells changed since the last stabilization quiescence: (entity, attribute). What a
    /// write makes, what a created or restored entity's every attribute makes, what a failed transaction's
    /// rollback un-makes. Derived, never saved: the stabilization watcher routes it (crate::world).
    pub(crate) changed_cells: Vec<(Label, Label)>,
    pub accounts: Accounts,
    pub relationships: Keyed<Relationship>,
    pub rng: BTreeMap<String, RngStream>,
    /// Commands waiting for their tick: a queue of due work, in the order (tick, sequence) (EDICT 17).
    pub scheduled: Sorted<(Tick, u64), Arc<Intent>>,
    /// Phase-aware scheduled work ordered by (due_tick, phase, priority, sequence) (spec 17, AT-20).
    pub phase_work: Sorted<(Tick, u8, i64, u64), Arc<Intent>>,
    pub receipts: Receipts,
    /// Committed events whose reactions were deferred by a limit.
    pub deferred: Vec<String>,
    /// The record collections (individuals, places, institutions, ...): one table each, the engine's own first in
    /// the order `crate::table::DECLS` declares them, then any other in the order first written.
    tables: Arc<Vec<Table>>,
    /// The second key over the two relationship-dimension tables (crate::dims): the values found by label,
    /// from either end, and the rows that decay. Derived, not state: never saved, hashed, exported or compared
    /// as state; a rollback, which puts back an earlier state whole, puts it back with the rows it belongs to.
    pub dims: crate::dims::DimTable,
    /// For each resource the content declares `conserved` or with a `conserved_total`: what its accounts held in all,
    /// and how much of it had expired, at the last commitment (EDICT 12.2; BA-CAR-001 ED-03.T1). Derived, not state:
    /// never hashed or exported; rebuilt from the accounts and the journal by a restore. It is a field of the state so
    /// that a rollback, which puts back an earlier state, puts it back too. The transaction manager compares each
    /// commitment's change of these totals with the ledger events it commits (`World::commit`).
    pub ledger_totals: BTreeMap<String, (i64, i64)>,
    /// The programs of the conditions goals carry, by the goal's label, each with the condition it was compiled
    /// from. Derived, not state: a condition is content a command put in a record, compiled when first met
    /// (`Self::goal_program`). Never saved, hashed or compared.
    goal_programs: table::Trie<(Arc<Value>, Option<Arc<crate::compiled::Program>>)>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State").field("world_id", &self.world_id).field("tick", &self.tick).field("revision", &self.revision).finish_non_exhaustive()
    }
}

/// A record collection, writable: what [`State::collection_mut`] gives.
pub struct Collection<'a> {
    table: &'a mut Table,
    labels: &'a Labels,
}

impl Collection<'_> {
    /// Puts the record `id`, given as its text form (a map of its fields), in place of any record of that id.
    pub fn insert(&mut self, id: String, record: impl std::borrow::Borrow<Value>) {
        self.table.put(self.labels, &id, record.borrow());
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.labels.find(id).is_some_and(|l| self.table.remove(self.labels, l).is_some())
    }

    pub fn clear(&mut self) {
        self.table.clear();
    }
}

impl State {
    pub fn new(world_id: &str, seed: u64) -> State {
        Self::new_in(world_id, seed, Labels::default())
    }

    /// A new state whose names are numbered in `labels`: the space a composition shares between its engines.
    pub fn new_in(world_id: &str, seed: u64, labels: Labels) -> State {
        State {
            world_id: world_id.into(),
            tick: 0,
            revision: 0,
            seed,
            next_id: 1,
            next_event_seq: 1,
            next_sched: 1,
            entities: Keyed::default(),
            availability: Default::default(),
            relations: Default::default(),
            entity_types: Default::default(),
            populations: Default::default(),
            entity_layout: Default::default(),
            changed_cells: Vec::new(),
            accounts: Accounts::default(),
            relationships: Keyed::default(),
            rng: BTreeMap::new(),
            scheduled: Sorted::new(),
            phase_work: Sorted::new(),
            receipts: Receipts::default(),
            deferred: Vec::new(),
            tables: Arc::new(DECLS.iter().map(|d| Table::new(d.name, &labels)).collect()),
            dims: Default::default(),
            ledger_totals: BTreeMap::new(),
            goal_programs: Default::default(),
            labels,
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

    // ------------------------------------------------------------------------------------ names

    /// The label of `name`, when this state has met it. Adds nothing.
    pub fn label(&self, name: &str) -> Option<Label> {
        self.labels.find(name)
    }

    /// The label of `name`, given now if it had none.
    pub fn intern(&self, name: &str) -> Label {
        self.labels.intern(name)
    }

    /// The text of `label`.
    pub fn name(&self, label: Label) -> Arc<str> {
        self.labels.name(label)
    }

    // ------------------------------------------------------------------------------------ rows by text (edges)

    pub fn entity(&self, id: &str) -> Option<&Entity> {
        self.entities.get(self.label(id)?)
    }

    /// The population of the declared type `etype`, made with `columns` columns when it does not exist yet.
    fn population_mut(&mut self, etype: Label, columns: usize) -> &mut Population {
        if self.populations.get(etype.raw()).is_none() {
            self.populations.insert(etype.raw(), Population { columns: vec![Column::default(); columns], next: 0 });
        }
        self.populations.get_mut(etype.raw()).expect("made above")
    }

    /// The cell of the entity `e`'s attribute `key`: its type's population column at the entity's row when the
    /// type declares it, the entity's own pairs otherwise.
    pub(crate) fn attr_cell<'a>(&'a self, e: &'a Entity, key: Label) -> &'a Cell {
        if let Some((_, slots)) = self.entity_layout.types.get(e.etype.raw()) {
            if let Some(col) = slots.get(key.raw()) {
                if let Some(pop) = self.populations.get(e.etype.raw()) {
                    return pop.cell(*col, e.row);
                }
            }
        }
        e.attr(key)
    }

    /// Writes the entity `id`'s attribute `key` -- its type's population column when the type declares it, the
    /// entity's own pairs otherwise -- and returns what it held.
    pub(crate) fn set_attr_cell(&mut self, id: Label, key: Label, cell: Cell) -> Cell {
        let Some(e) = self.entities.get(id) else { return Cell::Absent };
        let (etype, row) = (e.etype, e.row);
        let column = self.entity_layout.types.get(etype.raw()).and_then(|(_, slots)| slots.get(key.raw()).copied());
        if let Some(col) = column {
            let columns = self.entity_layout.types.get(etype.raw()).map_or(0, |(c, _)| c.len());
            let old = self.population_mut(etype, columns).cell(col, row).clone();
            if old != cell {
                self.changed_cells.push((id, key));
            }
            self.population_mut(etype, columns).set(col, row, cell);
            return old;
        }
        match self.entities.get_mut(id) {
            Some(e) => {
                let old = e.set_attr(key, cell.clone());
                if old != cell {
                    self.changed_cells.push((id, key));
                }
                old
            }
            None => Cell::Absent,
        }
    }

    /// Attaches the declared layout of the content's entity types and lays every entity of a declared type into
    /// its type's population columns: when a world is made from its content, when a state is restored into one,
    /// and when a state is re-bound to another label space. Entities are taken in the order of their ids' text,
    /// so the rows a restore assigns are the same every time.
    pub(crate) fn lay_out(&mut self, defs: &[std::sync::Arc<crate::rules::EntityTypeDef>]) {
        let mut layout = EntityLayout::default();
        self.labels.write(|space| {
            for def in defs {
                let t = space.intern(&def.id);
                let mut cols = Vec::new();
                let mut slots = table::Trie::new();
                for (name, _) in &def.attributes {
                    let l = space.intern(name);
                    slots.insert(l.raw(), cols.len());
                    cols.push(l);
                }
                layout.types.insert(t.raw(), (cols, slots));
            }
        });
        self.entity_layout = std::sync::Arc::new(layout);
        self.rebuild_populations();
    }

    /// Moves the declared attributes of every entity of a declared type from its own pairs to its type's
    /// population columns, assigning rows in the order of the ids' text.
    fn rebuild_populations(&mut self) {
        self.populations = table::Trie::new();
        let ids: Vec<Label> = self.entities.ids().collect();
        for id in ids {
            let Some((etype, attrs)) = self.entities.get(id).map(|e| (e.etype, e.attrs.clone())) else { continue };
            let Some((cols, slots)) = self.entity_layout.types.get(etype.raw()).cloned() else { continue };
            let mut cells = vec![Cell::Absent; cols.len()];
            let mut rest: Attrs = Vec::new();
            for (k, c) in attrs {
                match slots.get(k.raw()) {
                    Some(col) => cells[*col] = c,
                    None => rest.push((k, c)),
                }
            }
            let pop = self.population_mut(etype, cols.len());
            let row = pop.take_row(&cells);
            if let Some(e) = self.entities.get_mut(id) {
                e.attrs = rest;
                e.row = row;
            }
        }
    }

    /// Puts an entity row in place of any row of its id, keeping the type index with it: a row recreated with
    /// another type leaves the first type's list. A declared type's declared attributes become the new row's
    /// cells in the type's population columns; what the type does not declare stays on the entity's own pairs.
    pub(crate) fn put_entity(&mut self, space: &LabelSpace, e: Entity) {
        let (id, etype) = (e.id, e.etype);
        if let Some(old) = self.entities.get(id) {
            if old.etype != etype {
                if let Some(ids) = self.entity_types.get_mut(old.etype.raw()) {
                    ids.remove_by(&id, |a, b| space.cmp_text(*a, *b));
                }
            }
        }
        let mut e = e;
        // A new entity's every attribute is a changed cell: the watcher must give each stabilization rule that
        // watches one of them its first evaluation of the entity (an attribute never written still decides a
        // condition, so the columns are marked whether or not the entity came with values for them).
        let mut marked: Vec<Label> = Vec::new();
        for (k, _) in e.attrs.iter() {
            marked.push(*k);
        }
        let split = self.entity_layout.types.get(etype.raw()).map(|(cols, slots)| {
            let mut cells = vec![Cell::Absent; cols.len()];
            let mut rest: Attrs = Vec::new();
            for (k, c) in e.attrs.iter() {
                match slots.get(k.raw()) {
                    Some(col) => cells[*col] = c.clone(),
                    None => rest.push((*k, c.clone())),
                }
            }
            (cells, rest)
        });
        if let Some((cells, rest)) = split {
            let columns = self.entity_layout.types.get(etype.raw()).map_or(0, |(c, _)| c.len());
            if let Some((cols, _)) = self.entity_layout.types.get(etype.raw()) {
                marked.extend(cols.iter().copied());
            }
            let row = self.population_mut(etype, columns).take_row(&cells);
            e.attrs = rest;
            e.row = row;
        }
        for key in marked {
            self.changed_cells.push((id, key));
        }
        self.entities.insert(space, id, e);
        match self.entity_types.get_mut(etype.raw()) {
            Some(ids) => {
                ids.insert_by(id, (), |a, b| space.cmp_text(*a, *b));
            }
            None => {
                let mut ids = Sorted::new();
                ids.insert_by(id, (), |a, b| space.cmp_text(*a, *b));
                self.entity_types.insert(etype.raw(), ids);
            }
        }
    }

    /// The cell at column `col` of the entity's type's population: a binding attribute read, where the caller
    /// knows the entity is of a type that declares the column.
    pub(crate) fn binding_cell(&self, e: &Entity, col: usize) -> &Cell {
        self.populations.get(e.etype.raw()).map_or(&ABSENT_CELL, |p| p.cell(col, e.row))
    }

    /// The entities of type `t`, in canonical order, read off the entity-type index: not by asking every entity.
    pub(crate) fn entities_of(&self, t: Label) -> Vec<&Entity> {
        self.entity_types.get(t.raw()).map_or(Vec::new(), |ids| ids.keys().filter_map(|id| self.entities.get(*id)).collect())
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.get(self.label(id)?)
    }

    pub fn relationship(&self, id: &str) -> Option<&Relationship> {
        self.relationships.get(self.label(id)?)
    }

    /// The attribute `key` of the entity `id`, as a value: `None` when the entity or the attribute is not there.
    /// A declared attribute is read from its population's column (crate::rules).
    pub fn attr(&self, id: &str, key: &str) -> Option<Value> {
        let space = self.labels.read();
        let e = self.entities.get(space.find(id)?)?;
        self.attr_cell(e, space.find(key)?).to_value(&space)
    }

    /// The attribute `key` of the entity `id`. Panics when either is not there: for a test that knows they are.
    pub fn attr_of(&self, id: &str, key: &str) -> Value {
        self.attr(id, key).unwrap_or_else(|| panic!("{id} has no attribute {key}"))
    }

    /// Every attribute of the entity `id`, by name: its type's declared columns and its own pairs alike.
    pub fn attrs(&self, id: &str) -> Option<BTreeMap<nexus::Text, Value>> {
        let space = self.labels.read();
        let e = self.entities.get(space.find(id)?)?;
        Some(self.attrs_map(e, &space))
    }

    /// The entity's attributes as their map form: its type's population columns and its own pairs alike, as the
    /// value form always held them.
    pub(crate) fn attrs_map(&self, e: &Entity, space: &LabelSpace) -> BTreeMap<nexus::Text, Value> {
        let mut m: BTreeMap<nexus::Text, Value> = e.attrs.iter().filter_map(|(k, c)| Some((space.name(*k).into(), c.to_value(space)?))).collect();
        if let Some((cols, _)) = self.entity_layout.types.get(e.etype.raw()) {
            if let Some(pop) = self.populations.get(e.etype.raw()) {
                for (col, key) in cols.iter().enumerate() {
                    if let Some(v) = pop.cell(col, e.row).to_value(space) {
                        m.insert(space.name(*key).into(), v);
                    }
                }
            }
        }
        m
    }

    /// What the account `id` holds of `resource`. Panics when there is no such account: for a test that knows it.
    pub fn balance(&self, id: &str, resource: &str) -> i64 {
        let a = self.account(id).unwrap_or_else(|| panic!("no account {id}"));
        self.label(resource).map_or(0, |r| a.balance(r))
    }

    /// What the account `id` holds of `resource` that is not reserved. Panics when there is no such account.
    pub fn available(&self, id: &str, resource: &str) -> i64 {
        let a = self.account(id).unwrap_or_else(|| panic!("no account {id}"));
        self.label(resource).map_or(0, |r| a.available(r))
    }

    /// What the account `id` has reserved of `resource`; `None` when it never reserved any (or is not there).
    pub fn reserved(&self, id: &str, resource: &str) -> Option<i64> {
        let r = self.label(resource)?;
        self.account(id)?.lines.iter().find(|l| l.resource == r)?.reserved
    }

    /// The credits of `resource` in the account `id` that have not expired, in the order they expire.
    pub fn expiring(&self, id: &str, resource: &str) -> Vec<(Tick, i64)> {
        match (self.account(id), self.label(resource)) {
            (Some(a), Some(r)) => a.expiring(r).to_vec(),
            _ => Vec::new(),
        }
    }

    /// The program of the condition `condition` of the goal `goal`: compiled the first time this condition is met,
    /// and found by the goal's label after that. `None` when the condition is not an expression. The condition is
    /// kept with its program, so the two are known to belong together by being the same allocation.
    pub fn goal_program(&mut self, goal: Label, condition: &Arc<Value>) -> Option<Arc<crate::compiled::Program>> {
        if let Some((of, program)) = self.goal_programs.get(goal.raw()) {
            if Arc::ptr_eq(of, condition) {
                return program.clone();
            }
        }
        let program = crate::rules::Expr::parse(condition).ok().map(|e| Arc::new(crate::compiled::Program::compile(&e, &self.labels)));
        self.goal_programs.insert(goal.raw(), (condition.clone(), program.clone()));
        program
    }

    // ------------------------------------------------------------------------------------ tables

    /// The table of place `t` (`crate::table::<collection>::T` for one of the engine's own).
    pub fn table(&self, t: usize) -> &Table {
        &self.tables[t]
    }

    /// The table of place `t`, writable: this copy's own afterwards.
    pub fn table_mut(&mut self, t: usize) -> &mut Table {
        &mut Arc::make_mut(&mut self.tables)[t]
    }

    /// The place of the collection `coll` among the tables.
    pub fn table_no(&self, coll: &str) -> Option<usize> {
        // The engine's own collections have their numbers; another is found among the tables added after them.
        table::number(coll).or_else(|| self.tables[DECLS.len()..].iter().position(|t| t.name() == coll).map(|at| DECLS.len() + at))
    }

    /// The table of the collection `coll`, when the state has one.
    pub fn table_of(&self, coll: &str) -> Option<&Table> {
        self.table_no(coll).map(|t| &self.tables[t])
    }

    fn table_no_or_new(&mut self, coll: &str) -> usize {
        match self.table_no(coll) {
            Some(t) => t,
            None => {
                let table = Table::new(coll, &self.labels);
                let tables = Arc::make_mut(&mut self.tables);
                tables.push(table);
                tables.len() - 1
            }
        }
    }

    /// Whether the collection `coll` has ever been written: it is then part of the state, whatever it holds.
    pub fn has_collection(&self, coll: &str) -> bool {
        self.table_of(coll).is_some_and(Table::exists)
    }

    /// The collections that have been written, in no particular order.
    pub fn collections(&self) -> impl Iterator<Item = &Table> {
        self.tables.iter().filter(|t| t.exists())
    }

    /// Whether the collection `coll` of this state and of `other` are one and the same rows: neither state has
    /// written it since one was copied from the other.
    pub fn collection_shares_with(&self, coll: &str, other: &State) -> bool {
        match (self.table_of(coll), other.table_of(coll)) {
            (Some(a), Some(b)) => a.shares_with(b),
            _ => false,
        }
    }

    // ------------------------------------------------------------------------------------ records as text (edges)

    /// The record `id` of the collection `coll`, as its text form.
    pub fn rec(&self, coll: &str, id: &str) -> Option<&Value> {
        let table = self.table_of(coll)?;
        let row = table.get(self.label(id)?)?;
        Some(table.value(row, &self.labels))
    }

    /// The records of `coll` with their ids, as their text forms, in the order of the ids.
    pub fn recs(&self, coll: &str) -> impl Iterator<Item = (&str, &Value)> {
        let labels = &self.labels;
        self.table_of(coll).into_iter().flat_map(move |table| table.rows().map(move |row| (row.text(), table.value(row, labels))))
    }

    /// The ids of the rows of the collection at place `t` that are due at or before `tick` (their declared due
    /// column at most `tick`, their status one of the declared live ones), by the text of their ids: read off the
    /// table's due index, not by asking every row.
    pub fn due(&self, t: usize, tick: i64) -> Vec<String> {
        let space = self.labels.read();
        self.tables[t].due_at(&space, tick).iter().map(|l| self.name(*l).to_string()).collect()
    }

    /// The earliest tick a row of the collection at place `t` is due at, when one is.
    pub fn next_due(&self, t: usize) -> Option<i64> {
        self.tables[t].next_due()
    }

    /// The records of `coll` whose `field` is the text `said`, in id order.
    pub fn recs_saying(&self, coll: &str, field: &str, said: &str) -> Vec<(&str, &Value)> {
        let Some(table) = self.table_of(coll) else { return Vec::new() };
        let Some(col) = table.schema().col(field) else { return Vec::new() };
        let rows = match table.schema().cols[col].kind {
            Kind::Name => self.label(said).map_or(Vec::new(), |l| table.saying(col, l)),
            Kind::Any => table.rows().filter(|row| row.cell(col).as_data().and_then(Value::as_str) == Some(said)).collect(),
        };
        rows.into_iter().map(|row| (row.text(), table.value(row, &self.labels))).collect()
    }

    /// The collection `coll`, writable, created when it does not exist. A write copies the row written and the path
    /// to it when a backup (a [`State::clone`]) shares them.
    pub fn collection_mut(&mut self, coll: &str) -> Collection<'_> {
        // Bulk replacement can remove arbitrary individuals. Require a fresh baseline.
        if coll == "individuals" { self.availability = Default::default(); }
        if coll == "dimensions" || coll == "relationship_dimensions" {
            // Nothing in src/ writes these two collections through this door today: they are written by
            // `put_new` and `update`, which bring the dimension table up to date themselves. A write through
            // this door would leave the table behind, so the next use of the table rebuilds it from the records
            // and names the difference, instead of holding on to what the records no longer say.
            self.dims.stale = true;
            self.relations = Default::default();
        }
        let t = self.table_no_or_new(coll);
        let table = &mut Arc::make_mut(&mut self.tables)[t];
        table.touch();
        Collection { table, labels: &self.labels }
    }

    /// Brings the dimension table up to date from the row `id` of table `t`, just written.
    fn dims_follow(&mut self, t: usize, id: Label) {
        if t != table::dimensions::T && t != table::relationship_dimensions::T {
            return;
        }
        let Some(row) = self.tables[t].get(id) else { return };
        if t == table::dimensions::T {
            self.dims.defined(row);
            // The definition answers for every pair that holds no value of its own.
            self.relations = Default::default();
        } else if let Some(key) = self.dims.applied(row, &self.labels) {
            self.relations.wrote(key);
        }
        // A stale table cannot say what a reader saw before the write.
        if self.dims.stale {
            self.relations = Default::default();
        }
    }

    /// Inserts a new record carrying the standard metadata (id, type, ticks, revision, extensions).
    pub fn put_new(&mut self, coll: &str, id: &str, rtype: &str, fields: Vec<(&str, Value)>) {
        let t = self.table_no_or_new(coll);
        let tick = self.tick;
        let mut m: BTreeMap<nexus::Text, Value> = fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
        m.insert("id".into(), id.into());
        m.insert("type".into(), rtype.into());
        m.insert("created_tick".into(), tick.into());
        m.insert("updated_tick".into(), tick.into());
        m.insert("revision".into(), 1.into());
        m.entry("extensions".into()).or_insert_with(|| Value::Map(BTreeMap::new().into()));
        let table = &mut Arc::make_mut(&mut self.tables)[t];
        table.put(&self.labels, id, &Value::Map(m.into()));
        if let Some(label) = self.label(id) {
            if t == table::individuals::T { self.availability.wrote(label); }
            self.dims_follow(t, label);
        }
    }

    /// Sets fields on an existing record and bumps its revision. A record that does not exist is not created.
    pub fn update(&mut self, coll: &str, id: &str, mut fields: Vec<(&str, Value)>) {
        let t = self.table_no_or_new(coll);
        let tick = self.tick;
        let table = &mut Arc::make_mut(&mut self.tables)[t];
        table.touch();
        let Some(label) = self.labels.find(id) else { return };
        let Some(row) = table.get(label) else { return };
        let revision = row.int(table::REVISION).unwrap_or(0);
        fields.push(("updated_tick", tick.into()));
        fields.push(("revision", (revision + 1).into()));
        if t == table::individuals::T && fields.iter().any(|(k, _)| *k == "status") {
            self.availability.wrote(label);
        }
        table.write_fields(&self.labels, label, fields);
        self.dims_follow(t, label);
    }

    /// Everything held from `from` toward others in `dimension`: `(to, value)`, ordered by `to` as text.
    /// A name never seen returns an empty list.
    pub fn dims_from(&self, from: &str, dimension: &str) -> Vec<(String, i64)> {
        if self.dims.stale {
            return crate::dims::table_from_records(self).from_rows(from, dimension, &self.labels);
        }
        self.dims.from_rows(from, dimension, &self.labels)
    }

    /// Everything held toward `to` in `dimension`: `(from, value)`, ordered by `from` as text. A name never
    /// seen returns an empty list.
    pub fn dims_toward(&self, to: &str, dimension: &str) -> Vec<(String, i64)> {
        if self.dims.stale {
            return crate::dims::table_from_records(self).toward_rows(to, dimension, &self.labels);
        }
        self.dims.toward_rows(to, dimension, &self.labels)
    }

    /// The table held and the table the records say are one and the same: the same definitions, the same values
    /// from either end, the same moving rows. Names the first difference, and fails while the table is stale.
    pub fn dims_match_records(&self) -> std::result::Result<(), String> {
        if self.dims.stale {
            return Err("the table is stale: the records changed outside the writes the table follows".to_string());
        }
        let fresh = crate::dims::table_from_records(self);
        self.dims.matches(&fresh, &self.labels)
    }

    /// The value held from `from` toward `to` in `dimension`, by text: from the table, or from the records
    /// when the table is stale. `None` when the dimension or the pair holds nothing.
    pub fn dim_held(&self, from: &str, to: &str, dimension: &str) -> Option<i64> {
        if self.dims.stale {
            crate::dims::held_from_records(self, from, to, dimension)
        } else {
            let space = self.labels.read();
            self.dims.held(space.find(from)?, space.find(to)?, space.find(dimension)?)
        }
    }

    /// What a reader of one value sees, by text: the value held, else the definition's initial, else unknown
    /// when the dimension was never defined -- from the table, or from the records when the table is stale.
    pub fn dim_value(&self, from: &str, to: &str, dimension: &str) -> Value {
        if self.dims.stale {
            crate::dims::value_from_records(self, from, to, dimension)
        } else {
            let space = self.labels.read();
            self.dims.read(space.find(from), space.find(to), space.find(dimension)).value_or_unknown(&space)
        }
    }

    /// Sets the value of the relationship-dimension row `id` and bumps its revision: the write decay makes, by
    /// label, with no text in it.
    pub fn write_dimension(&mut self, id: Label, value: i64) {
        let t = table::relationship_dimensions::T;
        let tick = self.tick;
        let table = &mut Arc::make_mut(&mut self.tables)[t];
        let Some(row) = table.get(id) else { return };
        let revision = row.int(table::REVISION).unwrap_or(0);
        table.write(&self.labels, id, table::relationship_dimensions::VALUE, Cell::Int(value));
        table.write(&self.labels, id, table::UPDATED, Cell::Int(tick));
        table.write(&self.labels, id, table::REVISION, Cell::Int(revision + 1));
        self.dims_follow(t, id);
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

    pub(crate) fn retained_value(&self) -> Value {
        let mut value = self.to_value_without_receipts();
        if let Value::Map(m) = &mut value {
            m.insert("receipts".into(), Value::Map(self.receipts.iter()
                .map(|(id, r)| (id.into(), saved_receipt(id, r))).collect()));
        }
        value
    }

    /// The record collections as their text form: each collection that has been written, by name, with its records
    /// by id.
    pub fn records_value(&self) -> Value {
        let labels = &self.labels;
        Value::Map(self.collections().map(|t| (t.name().into(), Value::Map(t.rows().map(|row| (row.text().into(), t.value(row, labels).clone())).collect()))).collect())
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
        {
            let space = self.labels.read();
            m.insert("entities".into(), Value::Map(self.entities.iter().map(|e| (space.name(e.id).into(), self.entity_value(e, &space))).collect()));
            m.insert("accounts".into(), Value::Map(self.accounts.iter().map(|a| (space.name(a.id).into(), account_value(a, &space))).collect()));
            m.insert("relationships".into(), Value::Map(self.relationships.iter().map(|r| (space.name(r.id).into(), relationship_value(r, &space))).collect()));
        }
        m.insert(
            "rng".into(),
            Value::Map(self.rng.iter().map(|(k, r)| (k.into(), Value::map([("state", (r.state as i64).into()), ("draws", (r.draws as i64).into())]))).collect()),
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
        if self.receipts.acknowledged() {
            m.insert("receipt_ack".into(), Value::map([
                ("closed", Value::Map(self.receipts.closed.iter().map(|(p, n)| (p.into(), Value::Int(*n))).collect())),
                ("reserved", Value::List(self.receipts.reserved.iter().map(|id| id.as_str().into()).collect())),
                ("recent", Value::List(self.receipts.recent.iter().map(|id| id.as_str().into()).collect())),
            ]));
        }
        if with_receipts {
            m.insert("receipts".into(), Value::Map(self.receipts.iter().map(|(k, r)| (k.into(), receipt_value(r))).collect()));
        }
        m.insert("deferred".into(), Value::List(self.deferred.iter().map(|s| s.as_str().into()).collect()));
        m.insert("records".into(), self.records_value());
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
        Self::from_value_in(v, defs, Labels::default())
    }

    /// As [`Self::from_value_with_defs`], the state's names numbered in `labels`.
    pub fn from_value_in(v: &Value, defs: &BTreeMap<String, crate::rules::ResourceDef>, labels: Labels) -> Result<State> {
        let u = |k: &str| -> Result<u64> { u64::try_from(req_int(v, k)?).map_err(|_| bad(&format!("{k} out of range"))) };
        let mut s = State::new_in(&req_str(v, "world_id")?, req_int(v, "seed")? as u64, labels.clone());
        s.tick = req_int(v, "tick")?;
        s.revision = u("revision")?;
        s.next_id = u("next_id")?;
        s.next_event_seq = u("next_event_seq")?;
        s.next_sched = u("next_sched")?;
        labels.write(|space| -> Result<()> {
            for (k, x) in map_of(v, "entities")? {
                let e = entity_from(space.intern(k), x, space)?;
                s.put_entity(space, e);
            }
            for (k, x) in map_of(v, "accounts")? {
                let a = account_from(space.intern(k), x, space)?;
                s.accounts.insert(space, a.id, a);
            }
            for (k, x) in map_of(v, "relationships")? {
                let r = relationship_from(space.intern(k), x, space)?;
                s.relationships.insert(space, r.id, r);
            }
            Ok(())
        })?;
        for (k, x) in map_of(v, "rng")? {
            s.rng.insert(k.to_string(), RngStream { state: req_int(x, "state")? as u64, draws: req_int(x, "draws")? as u64 });
        }
        for x in list_of(v, "scheduled")? {
            s.scheduled.insert((req_int(x, "tick")?, req_int(x, "seq")? as u64), Arc::new(Intent::from_value(req(x, "intent")?)?));
        }
        if let Some(pw) = v.get("phase_work") {
            for x in pw.as_list().ok_or_else(|| bad("phase_work must be a list"))? {
                let t = req_int(x, "tick")?;
                let ph = u8::try_from(req_int(x, "phase")?).map_err(|_| bad("phase out of range"))?;
                let pr = req_int(x, "priority")?;
                let seq = req_int(x, "seq")? as u64;
                s.phase_work.insert((t, ph, pr, seq), Arc::new(Intent::from_value(req(x, "intent")?)?));
            }
        }
        for (k, x) in map_of(v, "receipts")? {
            s.receipts.insert(k.to_string(), StoredReceipt { payload_hash: req_str(x, "hash")?, receipt: Receipt::from_value(req(x, "receipt")?)? });
        }
        if let Some(ack) = v.get("receipt_ack") { s.receipts.restore_acknowledgements(ack)?; }
        for x in list_of(v, "deferred")? {
            s.deferred.push(x.as_str().ok_or_else(|| bad("deferred must hold strings"))?.to_string());
        }
        for (k, x) in map_of(v, "records")? {
            let coll = x.as_map().ok_or_else(|| bad("collection must be an object"))?;
            let t = s.table_no_or_new(k);
            let table = &mut Arc::make_mut(&mut s.tables)[t];
            table.touch();
            for (i, r) in coll {
                if r.as_map().is_none() {
                    return Err(bad(&format!("record {i} of {k} must be an object")));
                }
                table.put(&labels, i, r);
            }
        }
        // A restore fills the tables without `put_new`: the dimension table is built from them before the
        // state is handed out, so no reader of `&self` meets it stale.
        s.dims = crate::dims::table_from_records(&s);
        s.validate_references_with_defs(defs)?;
        Ok(s)
    }

    /// Checks cross-record invariants. Used after restore.
    pub fn validate_references(&self) -> Result<()> {
        self.validate_references_with_defs(&BTreeMap::new())
    }

    pub fn validate_references_with_defs(&self, defs: &BTreeMap<String, crate::rules::ResourceDef>) -> Result<()> {
        let name = |l: Label| self.name(l);
        for a in self.accounts.iter() {
            if !self.entities.contains(a.owner) {
                return Err(unknown(&name(a.owner)));
            }
            for l in &a.lines {
                let r = name(l.resource);
                let def = defs.get(&*r);
                let (balance, reserved) = (l.balance.unwrap_or(0), l.reserved.unwrap_or(0));
                if reserved < 0 {
                    return Err(bad("negative reservation"));
                }
                if !def.map_or(false, |d| d.allow_debt) && balance < 0 {
                    return Err(bad("negative balance"));
                }
                if reserved > balance.max(0) {
                    return Err(bad("reservation exceeds balance"));
                }
                if l.expiring.is_empty() {
                    continue;
                }
                let credits = &l.expiring;
                if credits.iter().any(|(_, q)| *q <= 0) || credits.windows(2).any(|w| w[0].0 > w[1].0) {
                    return Err(bad(&format!("expiring credits of {r} in {} must be positive and in the order they expire", name(a.id))));
                }
                if credits.iter().map(|(_, q)| q).sum::<i64>() != balance.max(0) {
                    return Err(bad(&format!("expiring credits of {r} in {} do not add up to its balance {balance}", name(a.id))));
                }
                if def.is_some_and(|d| d.expiry_ticks.is_none()) {
                    return Err(bad(&format!("{} holds expiring credits of {r}, which does not expire", name(a.id))));
                }
            }
        }
        for r in self.relationships.iter() {
            for e in [r.from, r.to] {
                if !self.entities.get(e).map_or(false, |x| x.active) {
                    return Err(unknown(&name(e)));
                }
            }
        }
        let known = |coll: &str, id: &Value| -> bool { id.as_str().map_or(true, |i| self.rec(coll, i).is_some()) };
        for (id, v) in self.recs("individuals") {
            if self.entity(id).is_none() {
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

fn map_of<'a>(v: &'a Value, k: &str) -> Result<&'a BTreeMap<nexus::Text, Value>> {
    req(v, k)?.as_map().ok_or_else(|| bad(&format!("{k} must be an object")))
}

fn list_of<'a>(v: &'a Value, k: &str) -> Result<&'a [Value]> {
    req(v, k)?.as_list().ok_or_else(|| bad(&format!("{k} must be a list")))
}

/// An entity as its text form (EDICT 6.4, 8.1): what a checkpoint, the state hash and a query's answer hold.
/// The state's own method (`State::entity_value`) reads a declared type's population columns as well; this, the
/// pairs alone, is for a state with no layout.
pub fn entity_value(e: &Entity, space: &LabelSpace) -> Value {
    Value::map([
        ("id", space.name(e.id).into()),
        ("type", space.name(e.etype).into()),
        ("attrs", attrs_value(&e.attrs, space)),
        ("active", e.active.into()),
        ("created_tick", e.created_tick.into()),
        ("updated_tick", e.updated_tick.into()),
        ("revision", (e.revision as i64).into()),
    ])
}

impl State {
    /// An entity as its text form, its type's population columns and its own pairs alike: what a checkpoint,
    /// the state hash and a query's answer hold, the same form as before any type was declared.
    pub fn entity_value(&self, e: &Entity, space: &LabelSpace) -> Value {
        Value::map([
            ("id", space.name(e.id).into()),
            ("type", space.name(e.etype).into()),
            ("attrs", Value::Map(self.attrs_map(e, space).into())),
            ("active", e.active.into()),
            ("created_tick", e.created_tick.into()),
            ("updated_tick", e.updated_tick.into()),
            ("revision", (e.revision as i64).into()),
        ])
    }

    /// An entity as an observer may read it: its text form, without the attributes named `private.` for one who
    /// is not privileged.
    pub fn entity_projection(&self, e: &Entity, space: &LabelSpace, privileged: bool) -> Value {
        let mut v = self.entity_value(e, space);
        if !privileged {
            if let Value::Map(m) = &mut v {
                if let Some(Value::Map(a)) = m.get_mut("attrs") {
                    a.retain(|k, _| !k.starts_with("private."));
                }
            }
        }
        v
    }
}

fn entity_from(id: Label, v: &Value, space: &mut LabelSpace) -> Result<Entity> {
    if req_str(v, "id")? != space.name(id) {
        return Err(bad("an entity is kept under its own id"));
    }
    // The row is set when the state is laid out into its populations (State::lay_out).
    Ok(Entity {
        id,
        etype: space.intern(&req_str(v, "type")?),
        attrs: attrs_of(map_of(v, "attrs")?, space),
        row: 0,
        active: req(v, "active")?.as_bool().ok_or_else(|| bad("active must be bool"))?,
        created_tick: req_int(v, "created_tick")?,
        updated_tick: req_int(v, "updated_tick")?,
        revision: req_int(v, "revision")? as u64,
    })
}

/// An account as its text form (EDICT 12.1).
pub fn account_value(a: &Account, space: &LabelSpace) -> Value {
    let ints = |of: fn(&Line) -> Option<i64>| Value::Map(a.lines.iter().filter_map(|l| Some((space.name(l.resource).into(), Value::Int(of(l)?)))).collect());
    let mut v = Value::map([
        ("id", space.name(a.id).into()),
        ("owner", space.name(a.owner).into()),
        ("balances", ints(|l| l.balance)),
        ("reserved", ints(|l| l.reserved)),
        ("active", a.active.into()),
        ("created_tick", a.created_tick.into()),
        ("updated_tick", a.updated_tick.into()),
        ("revision", (a.revision as i64).into()),
    ]);
    // Only an account holding credits of a type that expires has the field, so the record (and the state hash)
    // of every other account is what it was before expiry existed.
    if a.lines.iter().any(|l| !l.expiring.is_empty()) {
        let credits = a.lines.iter().filter(|l| !l.expiring.is_empty()).map(|l| {
            let list = l.expiring.iter().map(|(t, q)| Value::map([("expires_tick", (*t).into()), ("quantity", (*q).into())]));
            (space.name(l.resource).into(), Value::List(list.collect()))
        });
        if let Value::Map(m) = &mut v {
            m.insert("expiring".into(), Value::Map(credits.collect()));
        }
    }
    v
}

fn account_from(id: Label, v: &Value, space: &mut LabelSpace) -> Result<Account> {
    if req_str(v, "id")? != space.name(id) {
        return Err(bad("an account is kept under its own id"));
    }
    let mut a = Account {
        id,
        owner: space.intern(&req_str(v, "owner")?),
        lines: Vec::new(),
        active: req(v, "active")?.as_bool().ok_or_else(|| bad("active must be bool"))?,
        created_tick: req_int(v, "created_tick")?,
        updated_tick: req_int(v, "updated_tick")?,
        revision: req_int(v, "revision")? as u64,
    };
    for (r, x) in map_of(v, "balances")? {
        a.line_mut(space.intern(r)).balance = Some(x.as_int().ok_or_else(|| bad("expected integer"))?);
    }
    for (r, x) in map_of(v, "reserved")? {
        a.line_mut(space.intern(r)).reserved = Some(x.as_int().ok_or_else(|| bad("expected integer"))?);
    }
    if let Some(m) = v.get("expiring") {
        for (r, l) in m.as_map().ok_or_else(|| bad("expiring must be an object of resource to credits"))? {
            let l = l.as_list().ok_or_else(|| bad("expiring credits must be a list"))?;
            a.line_mut(space.intern(r)).expiring = l.iter().map(|c| Ok((req_int(c, "expires_tick")?, req_int(c, "quantity")?))).collect::<Result<Vec<_>>>()?;
        }
    }
    Ok(a)
}

/// A relationship as its text form (EDICT 11.1).
pub fn relationship_value(r: &Relationship, space: &LabelSpace) -> Value {
    Value::map([
        ("id", space.name(r.id).into()),
        ("kind", space.name(r.kind).into()),
        ("from", space.name(r.from).into()),
        ("to", space.name(r.to).into()),
        ("attrs", attrs_value(&r.attrs, space)),
        ("created_tick", r.created_tick.into()),
    ])
}

fn relationship_from(id: Label, v: &Value, space: &mut LabelSpace) -> Result<Relationship> {
    if req_str(v, "id")? != space.name(id) {
        return Err(bad("a relationship is kept under its own id"));
    }
    Ok(Relationship {
        id,
        kind: space.intern(&req_str(v, "kind")?),
        from: space.intern(&req_str(v, "from")?),
        to: space.intern(&req_str(v, "to")?),
        attrs: attrs_of(map_of(v, "attrs")?, space),
        created_tick: req_int(v, "created_tick")?,
    })
}

/// An entity as an observer may read it, its pairs alone: the state's own method
/// (`State::entity_projection`) reads a declared type's population columns as well.
pub fn entity_projection(e: &Entity, space: &LabelSpace, privileged: bool) -> Value {
    let mut v = entity_value(e, space);
    if !privileged {
        if let Value::Map(m) = &mut v {
            if let Some(Value::Map(a)) = m.get_mut("attrs") {
                a.retain(|k, _| !k.starts_with("private."));
            }
        }
    }
    v
}

pub fn account_projection(a: &Account, space: &LabelSpace) -> Value {
    account_value(a, space)
}

pub fn relationship_projection(r: &Relationship, space: &LabelSpace) -> Value {
    relationship_value(r, space)
}
