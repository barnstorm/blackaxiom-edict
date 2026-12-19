//! EDICT's own tables: where the world's state is kept.
//!
//! - A name is a [`Label`] (the label space is NEXUS's, shared with whatever else loaded the same content). A row is
//!   found by the label of its id: a few array steps ([`Trie`]), no text compared and nothing hashed.
//! - A table's columns are laid out when the world is made, from what the engine declares for the collection
//!   ([`DECLS`]); a field nobody declared takes the next column the first time it is written. A row is its cells in
//!   column order ([`Cell`]: a number, a truth value, a label, or data kept whole).
//! - Canonical order (EDICT 6.2: the order of the identifiers' text) is kept beside the rows as the labels in text
//!   order ([`Sorted`], compared by rank: two numbers), so walking a table in order compares no text either.
//! - A column the engine looks rows up by keeps, for each value, the rows that say it ([`Table::saying`]).
//! - A copy of a table shares everything with the table it was made of, and a write copies the row written and the
//!   path to it. A transaction keeps a copy to roll back to (EDICT 17), and a recorded checkpoint keeps one for
//!   good, so a copy must cost nothing and a write what it writes.
//!
//! The text form of a record (a map from field name to value) exists at the edges: loading and saving, the state
//! hash, a query's answer, an event's payload. A row makes it when one of those asks and keeps it until the row is
//! written ([`Table::value`]).

use nexus::{Cell, Label, LabelSpace, Labels, Text, Value};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

// ------------------------------------------------------------------------------------------------ Trie

const BITS: u32 = 5;
const FAN: usize = 1 << BITS;

enum Node<V> {
    Branch([Option<Arc<Node<V>>>; FAN]),
    Leaf([Option<Arc<V>>; FAN]),
}

impl<V> Clone for Node<V> {
    fn clone(&self) -> Self {
        match self {
            Node::Branch(kids) => Node::Branch(std::array::from_fn(|i| kids[i].clone())),
            Node::Leaf(slots) => Node::Leaf(std::array::from_fn(|i| slots[i].clone())),
        }
    }
}

impl<V> Node<V> {
    fn empty(shift: u32) -> Node<V> {
        if shift == 0 {
            Node::Leaf(std::array::from_fn(|_| None))
        } else {
            Node::Branch(std::array::from_fn(|_| None))
        }
    }
}

/// Rows by number. A copy shares every row with the original; a write copies the row and the path to it.
pub struct Trie<V> {
    root: Option<Arc<Node<V>>>,
    /// The bit the root's digit starts at: 0 when the root is a leaf.
    shift: u32,
    len: usize,
}

impl<V> Clone for Trie<V> {
    fn clone(&self) -> Self {
        Trie { root: self.root.clone(), shift: self.shift, len: self.len }
    }
}

impl<V> Default for Trie<V> {
    fn default() -> Self {
        Trie { root: None, shift: 0, len: 0 }
    }
}

fn digit(key: u32, shift: u32) -> usize {
    ((key >> shift) as usize) & (FAN - 1)
}

impl<V> Trie<V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether the two hold the very same rows: neither was written since one was copied from the other.
    pub fn shares_with(&self, other: &Self) -> bool {
        match (&self.root, &other.root) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn covers(&self, key: u32) -> bool {
        u64::from(key) >> (self.shift + BITS) == 0
    }

    pub fn slot(&self, key: u32) -> Option<&Arc<V>> {
        let mut node = self.root.as_deref()?;
        if !self.covers(key) {
            return None;
        }
        let mut shift = self.shift;
        loop {
            match node {
                Node::Branch(kids) => {
                    node = kids[digit(key, shift)].as_deref()?;
                    shift -= BITS;
                }
                Node::Leaf(slots) => return slots[digit(key, 0)].as_ref(),
            }
        }
    }

    pub fn get(&self, key: u32) -> Option<&V> {
        self.slot(key).map(|v| &**v)
    }

    pub fn contains(&self, key: u32) -> bool {
        self.slot(key).is_some()
    }

    /// The slot of `key`, writable: the path to it is this copy's own afterwards.
    fn slot_mut(&mut self, key: u32, make: bool) -> Option<&mut Option<Arc<V>>> {
        if !make && self.slot(key).is_none() {
            return None;
        }
        if self.root.is_none() {
            self.root = Some(Arc::new(Node::empty(0)));
            self.shift = 0;
        }
        while !self.covers(key) {
            let mut kids: [Option<Arc<Node<V>>>; FAN] = std::array::from_fn(|_| None);
            kids[0] = self.root.take();
            self.root = Some(Arc::new(Node::Branch(kids)));
            self.shift += BITS;
        }
        let mut shift = self.shift;
        let mut node = Arc::make_mut(self.root.as_mut().expect("made above"));
        loop {
            match node {
                Node::Branch(kids) => {
                    let kid = &mut kids[digit(key, shift)];
                    shift -= BITS;
                    node = Arc::make_mut(kid.get_or_insert_with(|| Arc::new(Node::empty(shift))));
                }
                Node::Leaf(slots) => return Some(&mut slots[digit(key, 0)]),
            }
        }
    }

    pub fn insert(&mut self, key: u32, value: impl Into<Arc<V>>) -> Option<Arc<V>> {
        let old = self.slot_mut(key, true).expect("made").replace(value.into());
        if old.is_none() {
            self.len += 1;
        }
        old
    }

    pub fn remove(&mut self, key: u32) -> Option<Arc<V>> {
        let old = self.slot_mut(key, false)?.take();
        if old.is_some() {
            self.len -= 1;
        }
        old
    }

    /// Every row with its number, in the order of the numbers. That order means nothing (a label's number is the
    /// order it was first met in): use it only where order cannot be observed.
    pub fn iter(&self) -> TrieIter<'_, V> {
        TrieIter { stack: self.root.as_deref().map(|n| (n, 0usize, 0u32, self.shift)).into_iter().collect() }
    }
}

impl<V: Clone> Trie<V> {
    /// The row of `key`, writable: a copy of the row alone when another copy of the table shares it.
    pub fn get_mut(&mut self, key: u32) -> Option<&mut V> {
        self.slot_mut(key, false)?.as_mut().map(Arc::make_mut)
    }
}

pub struct TrieIter<'a, V> {
    /// (node, next index in it, the key bits above it, its shift)
    stack: Vec<(&'a Node<V>, usize, u32, u32)>,
}

impl<'a, V> Iterator for TrieIter<'a, V> {
    type Item = (u32, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (node, i, base, shift) = {
                let top = self.stack.last_mut()?;
                if top.1 == FAN {
                    self.stack.pop();
                    continue;
                }
                top.1 += 1;
                (top.0, top.1 - 1, top.2, top.3)
            };
            match node {
                Node::Branch(kids) => {
                    if let Some(kid) = kids[i].as_deref() {
                        self.stack.push((kid, 0, base | ((i as u32) << shift), shift - BITS));
                    }
                }
                Node::Leaf(slots) => {
                    if let Some(v) = slots[i].as_deref() {
                        return Some((base | i as u32, v));
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------ Sorted

/// The most entries a run holds before it is split in two.
const RUN: usize = 96;

/// Keys in order, each with a value: runs of neighbours, shared with every copy until one is written. What keeps a
/// table's canonical order (labels, ordered by rank), what an index keeps for each value, and a queue of due work
/// (ordered by tick). The order is the caller's: every operation that searches takes the comparison.
pub struct Sorted<K, V = ()> {
    runs: Arc<Vec<Arc<Vec<(K, V)>>>>,
    len: usize,
}

impl<K, V> Clone for Sorted<K, V> {
    fn clone(&self) -> Self {
        Sorted { runs: self.runs.clone(), len: self.len }
    }
}

impl<K, V> Default for Sorted<K, V> {
    fn default() -> Self {
        Sorted { runs: Arc::new(Vec::new()), len: 0 }
    }
}

impl<K: Clone, V: Clone> Sorted<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn shares_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.runs, &other.runs)
    }

    /// The run the key sought belongs in and where in it (`Ok` when it is there). `probe` says how an entry's key
    /// stands to the key sought.
    fn locate(&self, probe: &impl Fn(&K) -> Ordering) -> (usize, Result<usize, usize>) {
        let run = self.runs.partition_point(|r| probe(&r[0].0) != Ordering::Greater).saturating_sub(1);
        match self.runs.get(run) {
            None => (0, Err(0)),
            Some(r) => (run, r.binary_search_by(|e| probe(&e.0))),
        }
    }

    pub fn get_with(&self, probe: impl Fn(&K) -> Ordering) -> Option<&V> {
        match self.locate(&probe) {
            (run, Ok(at)) => Some(&self.runs[run][at].1),
            _ => None,
        }
    }

    /// The value of the key sought, writable.
    pub fn get_mut_with(&mut self, probe: impl Fn(&K) -> Ordering) -> Option<&mut V> {
        let (run, Ok(at)) = self.locate(&probe) else { return None };
        Some(&mut Arc::make_mut(&mut Arc::make_mut(&mut self.runs)[run])[at].1)
    }

    pub fn insert_with(&mut self, key: K, value: V, probe: impl Fn(&K) -> Ordering) -> Option<V> {
        let (run, at) = self.locate(&probe);
        let runs = Arc::make_mut(&mut self.runs);
        if runs.is_empty() {
            runs.push(Arc::new(Vec::new()));
        }
        let r = Arc::make_mut(&mut runs[run]);
        match at {
            Ok(at) => Some(std::mem::replace(&mut r[at].1, value)),
            Err(at) => {
                r.insert(at, (key, value));
                self.len += 1;
                if r.len() > RUN {
                    let tail = r.split_off(r.len() / 2);
                    runs.insert(run + 1, Arc::new(tail));
                }
                None
            }
        }
    }

    pub fn remove_with(&mut self, probe: impl Fn(&K) -> Ordering) -> Option<V> {
        let (run, Ok(at)) = self.locate(&probe) else { return None };
        let runs = Arc::make_mut(&mut self.runs);
        let r = Arc::make_mut(&mut runs[run]);
        let (_, v) = r.remove(at);
        if r.is_empty() {
            runs.remove(run);
        }
        self.len -= 1;
        Some(v)
    }

    pub fn get_by(&self, key: &K, cmp: impl Fn(&K, &K) -> Ordering) -> Option<&V> {
        self.get_with(|k| cmp(k, key))
    }

    pub fn insert_by(&mut self, key: K, value: V, cmp: impl Fn(&K, &K) -> Ordering) -> Option<V> {
        let sought = key.clone();
        self.insert_with(key, value, |k| cmp(k, &sought))
    }

    pub fn remove_by(&mut self, key: &K, cmp: impl Fn(&K, &K) -> Ordering) -> Option<V> {
        self.remove_with(|k| cmp(k, key))
    }

    pub fn iter(&self) -> impl Iterator<Item = &(K, V)> + Clone {
        self.runs.iter().flat_map(|r| r.iter())
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> + Clone {
        self.iter().map(|(k, _)| k)
    }

    pub fn first(&self) -> Option<&(K, V)> {
        self.runs.first().and_then(|r| r.first())
    }

    /// The entries from the first that is not before the key sought, in order.
    pub fn from_with(&self, probe: impl Fn(&K) -> Ordering) -> impl Iterator<Item = &(K, V)> {
        let (run, at) = self.locate(&probe);
        let at = at.unwrap_or_else(|at| at);
        self.runs.iter().skip(run).enumerate().flat_map(move |(i, r)| r[if i == 0 { at.min(r.len()) } else { 0 }..].iter())
    }

    /// Takes out the entries at the front for which `due` holds, in order: what a queue of due work gives up at a tick.
    pub fn take_front(&mut self, due: impl Fn(&K) -> bool) -> Vec<(K, V)> {
        let mut out = Vec::new();
        if !self.first().is_some_and(|(k, _)| due(k)) {
            return out;
        }
        let runs = Arc::make_mut(&mut self.runs);
        while let Some(first) = runs.first_mut() {
            let n = first.partition_point(|(k, _)| due(k));
            if n == first.len() {
                out.extend(runs.remove(0).iter().cloned());
            } else {
                if n > 0 {
                    out.extend(Arc::make_mut(first).drain(..n));
                }
                break;
            }
        }
        self.len -= out.len();
        out
    }
}

impl<K: Ord + Clone, V: Clone> Sorted<K, V> {
    pub fn get(&self, key: &K) -> Option<&V> {
        self.get_by(key, K::cmp)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.insert_by(key, value, K::cmp)
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.remove_by(key, K::cmp)
    }

    pub fn from<'a>(&'a self, key: &'a K) -> impl Iterator<Item = &'a (K, V)> {
        self.from_with(move |k| k.cmp(key))
    }
}

/// Canonical order between two labels: the order of their text, read off their ranks.
fn by_text(space: &LabelSpace) -> impl Fn(&Label, &Label) -> Ordering + '_ {
    move |a, b| space.cmp_text(*a, *b)
}

// ------------------------------------------------------------------------------------------------ Keyed

/// Rows found by the label of their id, with the ids in canonical order beside them.
pub struct Keyed<T> {
    rows: Trie<T>,
    order: Sorted<Label>,
}

impl<T> Clone for Keyed<T> {
    fn clone(&self) -> Self {
        Keyed { rows: self.rows.clone(), order: self.order.clone() }
    }
}

impl<T> Default for Keyed<T> {
    fn default() -> Self {
        Keyed { rows: Trie::new(), order: Sorted::new() }
    }
}

impl<T> Keyed<T> {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: Label) -> Option<&T> {
        self.rows.get(id.raw())
    }

    pub fn shared(&self, id: Label) -> Option<&Arc<T>> {
        self.rows.slot(id.raw())
    }

    pub fn contains(&self, id: Label) -> bool {
        self.rows.contains(id.raw())
    }

    pub fn insert(&mut self, space: &LabelSpace, id: Label, row: impl Into<Arc<T>>) -> Option<Arc<T>> {
        let old = self.rows.insert(id.raw(), row);
        if old.is_none() {
            self.order.insert_by(id, (), by_text(space));
        }
        old
    }

    pub fn remove(&mut self, space: &LabelSpace, id: Label) -> Option<Arc<T>> {
        let old = self.rows.remove(id.raw())?;
        self.order.remove_by(&id, by_text(space));
        Some(old)
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.order.clear();
    }

    /// The ids in canonical order.
    pub fn ids(&self) -> impl Iterator<Item = Label> + Clone + '_ {
        self.order.keys().copied()
    }

    /// The rows in canonical order.
    pub fn iter(&self) -> impl Iterator<Item = &T> + Clone {
        self.order.keys().filter_map(|id| self.rows.get(id.raw()))
    }

    /// The rows in no order that means anything: for a sum, a count or a search whose answer does not depend on order.
    pub fn unordered(&self) -> impl Iterator<Item = &T> {
        self.rows.iter().map(|(_, row)| row)
    }

    pub fn shares_with(&self, other: &Self) -> bool {
        self.rows.shares_with(&other.rows)
    }
}

impl<T: Clone> Keyed<T> {
    pub fn get_mut(&mut self, id: Label) -> Option<&mut T> {
        self.rows.get_mut(id.raw())
    }
}

// ------------------------------------------------------------------------------------------------ Schema

/// What a text written to a column is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A name: an id, a status, a kind. Kept as its label.
    Name,
    /// Anything: a text here is kept as text and never grows the label space.
    Any,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: Text,
    pub label: Label,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default)]
pub struct Schema {
    pub cols: Vec<Column>,
}

impl Schema {
    pub fn col(&self, field: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.name.as_str() == field)
    }

    /// The column of the field whose name has `label`: found by comparing numbers.
    pub fn col_of(&self, label: Label) -> Option<usize> {
        self.cols.iter().position(|c| c.label == label)
    }
}

/// The table number of one of the engine's own collections.
pub fn number(collection: &str) -> Option<usize> {
    DECLS.iter().position(|d| d.name == collection)
}

/// The column of a metadata field, the same in every table.
pub fn meta_col(field: &str) -> Option<usize> {
    META_COLS.iter().position(|(name, _)| *name == field)
}

/// The columns every table starts with: the standard metadata of a record (EDICT 6.4).
pub const ID: usize = 0;
pub const TYPE: usize = 1;
pub const CREATED: usize = 2;
pub const UPDATED: usize = 3;
pub const REVISION: usize = 4;
pub const EXTENSIONS: usize = 5;
/// The first column after the metadata.
pub const META: usize = 6;
const META_COLS: [(&str, Kind); META] =
    [("id", Kind::Name), ("type", Kind::Name), ("created_tick", Kind::Any), ("updated_tick", Kind::Any), ("revision", Kind::Any), ("extensions", Kind::Any)];

/// What the engine declares of one of its collections: the fields it reads by position, in column order after the
/// metadata, the columns it looks rows up by, and the column that files each row by when it is due.
pub struct Decl {
    pub name: &'static str,
    pub cols: &'static [(&'static str, Kind)],
    pub indexed: &'static [usize],
    /// Files the rows of the collection by the tick each is due at, so what is due at a tick is read off the
    /// front of an index and not found by walking the table: the column that says when, and, when not empty, the
    /// column whose value says whether the row is still one whose due tick matters, with the values that keep it
    /// so. Derived, like the value indexes: kept by the writes, never saved, not hashed.
    pub due: Option<(&'static str, &'static str, &'static [&'static str])>,
}

macro_rules! table_decls {
    ($( $tmod:ident = $tname:literal { $( $col:ident = $cname:literal : $kind:ident ),* $(,)? } [ $( $ix:ident ),* ] $( due ($dt:literal, $ds:literal, [ $( $live:literal ),* ]) )? ; )*) => {
        #[allow(non_camel_case_types, dead_code)]
        #[repr(usize)]
        enum TableNo { $( $tmod ),* }
        $(
            /// A collection's place among the tables (`T`) and the columns the engine reads by position.
            #[allow(dead_code)]
            pub mod $tmod {
                #[allow(non_camel_case_types, dead_code)]
                #[repr(usize)]
                enum ColNo { $( $col, )* End }
                pub const T: usize = super::TableNo::$tmod as usize;
                $( pub const $col: usize = super::META + ColNo::$col as usize; )*
            }
        )*
        /// The engine's own collections, in table order. The due declaration names its columns by field: the tick,
        /// the status (`""` when the collection has none: every row with a due tick is one whose due tick matters),
        /// and the statuses that keep a row live.
        pub const DECLS: &[Decl] = &[ $(
            Decl { name: $tname, cols: &[ $( ($cname, Kind::$kind) ),* ], indexed: &[ $( $tmod::$ix ),* ],
                due: due_decl!( $( $dt, $ds, [ $( $live ),* ] )? ) }
        ),* ];
    };
}

macro_rules! due_decl {
    () => { None };
    ($dt:literal, $ds:literal, [ $( $live:literal ),* ]) => { Some(($dt, $ds, &[ $( $live ),* ])) };
}

table_decls! {
    individuals = "individuals" { STATUS = "status": Name, PLACE_ID = "place_id": Name, CAPABILITIES = "capabilities": Any } [PLACE_ID];
    goals = "goals" { INDIVIDUAL = "individual": Name, STATUS = "status": Name, DEADLINE = "deadline_tick": Any, CONDITION = "condition": Any } [STATUS] due ("deadline_tick", "status", ["active"]);
    offer_slots = "offer_slots" { OFFER = "offer": Name, INDIVIDUAL = "individual": Name } [OFFER, INDIVIDUAL];
    offers = "offers" { ACTION = "action": Name, PLACE = "place": Name } [ACTION];
    place_links = "place_links" { FROM = "from": Name, TO = "to": Name } [FROM];
    places = "places" { PARENT = "parent": Name } [];
    beliefs = "beliefs" { HOLDER = "holder": Name, FACT = "fact": Name, CONFIDENCE = "confidence": Any } [];
    dimensions = "dimensions" { NAME = "name": Name, MIN = "min": Any, MAX = "max": Any, INITIAL = "initial": Any, DECAY = "decay": Any } [];
    relationship_dimensions = "relationship_dimensions" { FROM = "from": Name, TO = "to": Name, DIMENSION = "dimension": Name, VALUE = "value": Any } [];
    projections = "projections" { VALUE = "value": Any, TICK = "tick": Any } [];
    conditions = "conditions" { MET = "met": Any, SINCE = "since": Any } [];
    rule_cooldowns = "rule_cooldowns" { LAST_TICK = "last_tick": Any } [];
    holds = "holds" { } [];
    scheduled_actions = "scheduled_actions" { STATUS = "status": Name, DUE_TICK = "due_tick": Any } [STATUS] due ("due_tick", "status", ["running"]);
    deferred_intents = "deferred_intents" { } [];
    reservations = "reservations" { EXPIRY_TICK = "expiry_tick": Any } [] due ("expiry_tick", "", []);
    external_tasks = "external_tasks" { STATUS = "status": Name, EXPIRES_TICK = "expires_tick": Any, SUBJECT = "subject": Name } [SUBJECT] due ("expires_tick", "status", ["pending", "accepted"]);
    commitments = "commitments" { STATUS = "status": Name, DUE_TICK = "due_tick": Any } [] due ("due_tick", "status", ["proposed", "accepted"]);
    pending_deliveries = "pending_deliveries" { STATUS = "status": Name, DELIVERY_TICK = "delivery_tick": Any } [] due ("delivery_tick", "status", ["pending"]);
    offices = "offices" { INSTITUTION = "institution": Name, HOLDER = "holder": Name } [HOLDER];
    memberships = "memberships" { INSTITUTION = "institution": Name, INDIVIDUAL = "individual": Name } [INDIVIDUAL, INSTITUTION];
    facts = "facts" { SUBJECT = "subject": Name, PREDICATE = "predicate": Name } [];
    institutions = "institutions" { } [];
    appointments = "appointments" { } [];
    authority_grants = "authority_grants" { SUBJECT = "subject": Name } [SUBJECT];
    fact_definitions = "fact_definitions" { } [];
    channels = "channels" { } [];
    collections = "collections" { } [];
    incarnations = "incarnations" { } [];
    windows = "windows" { STATUS = "status": Name, DEADLINE = "deadline_tick": Any } [] due ("deadline_tick", "status", ["open"]);
    pending_ops = "pending_ops" { } [];
}

// ------------------------------------------------------------------------------------------------ Row and Table

static ABSENT: Cell = Cell::Absent;

/// The cell of a value that holds no name: a text stays text.
pub fn plain(value: &Value) -> Cell {
    Cell::plain(value)
}

/// One record: its id and its cells in column order. A row shorter than its table's columns has nothing in the rest.
pub struct Row {
    pub id: Label,
    text: Arc<str>,
    cells: Vec<Cell>,
    /// The record as its text form, made when an edge asks for it and dropped when the row is written.
    edge: OnceLock<Value>,
}

impl Clone for Row {
    /// A row is copied to be written: the copy has no text form yet.
    fn clone(&self) -> Self {
        Row { id: self.id, text: self.text.clone(), cells: self.cells.clone(), edge: OnceLock::new() }
    }
}

impl Row {
    /// The text of the row's id.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cell(&self, col: usize) -> &Cell {
        self.cells.get(col).unwrap_or(&ABSENT)
    }

    pub fn int(&self, col: usize) -> Option<i64> {
        self.cell(col).as_int()
    }

    pub fn label(&self, col: usize) -> Option<Label> {
        self.cell(col).as_label()
    }

    /// Whether the column holds the name `label`.
    pub fn is(&self, col: usize, label: Label) -> bool {
        matches!(self.cell(col), Cell::Label(l) if *l == label)
    }

    fn set(&mut self, col: usize, cell: Cell) -> Cell {
        if self.cells.len() <= col {
            if cell.is_absent() {
                return Cell::Absent;
            }
            self.cells.resize(col + 1, Cell::Absent);
        }
        self.edge = OnceLock::new();
        std::mem::replace(&mut self.cells[col], cell)
    }
}

/// For one column, the rows that say each value, in canonical order, and beside them the rows that say no
/// value: absent or null (a column an engine looks up by an absent value, like an office with no holder).
#[derive(Clone)]
struct Index {
    col: usize,
    by: Trie<Sorted<Label>>,
    none: Sorted<Label>,
}

impl Index {
    fn add(&mut self, space: &LabelSpace, value: &Cell, id: Label) {
        match value {
            Cell::Label(v) => match self.by.get_mut(v.raw()) {
                Some(ids) => drop(ids.insert_by(id, (), by_text(space))),
                None => {
                    let mut ids = Sorted::new();
                    ids.insert_by(id, (), by_text(space));
                    self.by.insert(v.raw(), ids);
                }
            },
            Cell::Absent | Cell::Null => {
                self.none.insert_by(id, (), by_text(space));
            }
            _ => {}
        }
    }

    fn drop(&mut self, space: &LabelSpace, value: &Cell, id: Label) {
        match value {
            Cell::Label(v) => {
                if let Some(ids) = self.by.get_mut(v.raw()) {
                    ids.remove_by(&id, by_text(space));
                    if ids.is_empty() {
                        self.by.remove(v.raw());
                    }
                }
            }
            Cell::Absent | Cell::Null => {
                self.none.remove_by(&id, by_text(space));
            }
            _ => {}
        }
    }
}

/// The rows of one collection filed by the tick each is due at: `(due tick, id)`, a row present only while its
/// status is one of the declared live ones (every row with a due tick, when the collection declares none). What is
/// due at a tick is the front of this, and the earliest due tick is its first key. Derived: kept by the writes,
/// shared with every copy of the table, never saved.
#[derive(Clone)]
struct Due {
    tick: usize,
    status: Option<usize>,
    live: &'static [&'static str],
    by: Sorted<(i64, Label)>,
}

impl Due {
    /// Whether a write to column `col` can change this row's entry.
    fn watches(&self, col: usize) -> bool {
        self.tick == col || self.status == Some(col)
    }

    /// The due tick of `row` while it is one whose due tick matters, else nothing.
    fn key_of(&self, row: &Row, space: &LabelSpace) -> Option<i64> {
        let tick = row.cell(self.tick).as_int()?;
        let live = match self.status.map(|col| row.cell(col)) {
            None => true,
            Some(Cell::Label(said)) => space.get(*said).is_some_and(|name| self.live.iter().any(|l| *l == name.as_ref() as &str)),
            Some(_) => false,
        };
        live.then_some(tick)
    }
}

/// One collection of records.
#[derive(Clone)]
pub struct Table {
    name: Text,
    schema: Arc<Schema>,
    rows: Keyed<Row>,
    indexes: Vec<Index>,
    due: Option<Due>,
    /// Whether the collection has been written: one that has is part of the state even when it holds nothing.
    exists: bool,
}

impl Table {
    /// The table of the collection `name`, with the metadata columns, then the declared ones.
    pub fn new(name: &str, labels: &Labels) -> Table {
        let decl = DECLS.iter().find(|d| d.name == name);
        let declared = decl.map_or(&[][..], |d| d.cols);
        let cols: Vec<Column> = labels.write(|space| {
            META_COLS.iter().chain(declared).map(|(field, kind)| Column { name: (*field).into(), label: space.intern(field), kind: *kind }).collect()
        });
        let indexes = decl.map_or(&[][..], |d| d.indexed).iter().map(|col| Index { col: *col, by: Trie::new(), none: Sorted::new() }).collect();
        let due = decl.and_then(|d| d.due).map(|(tick, status, live)| Due {
            tick: cols.iter().position(|c| c.name.as_str() == tick).unwrap_or(usize::MAX),
            status: if status.is_empty() { None } else { cols.iter().position(|c| c.name.as_str() == status) },
            live,
            by: Sorted::new(),
        });
        Table { name: name.into(), schema: Arc::new(Schema { cols }), rows: Keyed::default(), indexes, due, exists: false }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    pub fn exists(&self) -> bool {
        self.exists
    }

    /// Marks the collection written (EDICT 7: a collection the world has, whatever it holds).
    pub fn touch(&mut self) {
        self.exists = true;
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, id: Label) -> Option<&Row> {
        self.rows.get(id)
    }

    pub fn contains(&self, id: Label) -> bool {
        self.rows.contains(id)
    }

    /// The cell of `col` in the row `id`: absent when there is no such row.
    pub fn cell(&self, id: Label, col: usize) -> &Cell {
        self.rows.get(id).map_or(&ABSENT, |row| row.cell(col))
    }

    /// The rows in canonical order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> + Clone {
        self.rows.iter()
    }

    /// The rows in no order that means anything.
    pub fn unordered(&self) -> impl Iterator<Item = &Row> {
        self.rows.unordered()
    }

    pub fn shares_with(&self, other: &Table) -> bool {
        self.rows.shares_with(&other.rows)
    }

    /// The record as its text form: every field that is there, by name.
    pub fn value<'a>(&'a self, row: &'a Row, labels: &Labels) -> &'a Value {
        row.edge.get_or_init(|| {
            let space = labels.read();
            let fields: BTreeMap<Text, Value> =
                self.schema.cols.iter().zip(&row.cells).filter_map(|(col, cell)| Some((col.name.clone(), cell.to_value(&space)?))).collect();
            Value::Map(fields.into())
        })
    }

    /// The rows whose `col` holds the name `said`, in canonical order: read off the column's index when it has one.
    pub fn saying(&self, col: usize, said: Label) -> Vec<&Row> {
        match self.indexes.iter().find(|ix| ix.col == col) {
            Some(ix) => ix.by.get(said.raw()).into_iter().flat_map(|ids| ids.keys()).filter_map(|id| self.rows.get(*id)).collect(),
            None => self.rows.iter().filter(|row| row.is(col, said)).collect(),
        }
    }

    /// The rows that say no value in `col` -- absent or null -- in canonical order: an office with no holder.
    pub fn saying_none(&self, col: usize) -> Vec<&Row> {
        match self.indexes.iter().find(|ix| ix.col == col) {
            Some(ix) => ix.none.keys().filter_map(|id| self.rows.get(*id)).collect(),
            None => self.rows.iter().filter(|row| matches!(row.cell(col), Cell::Absent | Cell::Null)).collect(),
        }
    }

    /// How many rows say `said` in `col`.
    pub fn count_saying(&self, col: usize, said: Label) -> usize {
        match self.indexes.iter().find(|ix| ix.col == col) {
            Some(ix) => ix.by.get(said.raw()).map_or(0, |ids| ids.len()),
            None => self.rows.unordered().filter(|row| row.is(col, said)).count(),
        }
    }

    /// The column of `field`, given the next one when the field has none yet.
    pub fn col_for(&mut self, field: &str, labels: &Labels) -> usize {
        if let Some(col) = self.schema.col(field) {
            return col;
        }
        let label = labels.intern(field);
        let schema = Arc::make_mut(&mut self.schema);
        schema.cols.push(Column { name: field.into(), label, kind: Kind::Any });
        schema.cols.len() - 1
    }

    /// Whether writing `value` to a column of `kind` makes a label of it.
    fn names(kind: Kind, value: &Value) -> bool {
        kind == Kind::Name && matches!(value, Value::Str(_))
    }

    /// The cells of a record given as its text form (a map), in column order.
    fn cells_of(&mut self, record: &Value, labels: &Labels) -> Vec<Cell> {
        let Some(fields) = record.as_map() else { return Vec::new() };
        let cols: Vec<usize> = fields.keys().map(|field| self.col_for(field, labels)).collect();
        let mut cells = vec![Cell::Absent; cols.iter().max().map_or(0, |c| c + 1)];
        let schema = &self.schema;
        let mut named = Vec::new();
        for (col, value) in cols.into_iter().zip(fields.values()) {
            if Self::names(schema.cols[col].kind, value) {
                named.push((col, value));
            } else {
                cells[col] = plain(value);
            }
        }
        if !named.is_empty() {
            labels.write(|space| {
                for (col, value) in named {
                    cells[col] = Cell::named(value, space);
                }
            });
        }
        cells
    }

    /// Puts the record `id`, given as its text form, in place of any row of that id.
    pub fn put(&mut self, labels: &Labels, id: &str, record: &Value) {
        let cells = self.cells_of(record, labels);
        let label = labels.intern(id);
        self.put_cells(labels, label, cells);
    }

    /// Puts a row of `cells` under `id`, in place of any row of that id.
    pub fn put_cells(&mut self, labels: &Labels, id: Label, cells: Vec<Cell>) {
        self.exists = true;
        let space = labels.read();
        let text = space.get(id).cloned().unwrap_or_else(|| Arc::from(""));
        let row = Row { id, text, cells, edge: OnceLock::new() };
        for ix in &mut self.indexes {
            ix.add(&space, row.cell(ix.col), id);
        }
        if let Some(old) = self.rows.insert(&space, id, row) {
            for ix in &mut self.indexes {
                ix.drop_unless_same(&space, &old, self.rows.get(id).expect("just put"), id);
            }
            if let Some(d) = &mut self.due {
                if let Some(t) = d.key_of(&old, &space) {
                    d.by.remove(&(t, id));
                }
            }
        }
        if let Some(d) = &mut self.due {
            if let Some(t) = d.key_of(self.rows.get(id).expect("just put"), &space) {
                d.by.insert((t, id), ());
            }
        }
    }

    /// Writes one cell of the row `id` and returns what it held; nothing happens when there is no such row.
    pub fn write(&mut self, labels: &Labels, id: Label, col: usize, cell: Cell) -> Option<Cell> {
        self.exists = true;
        // A write that changes nothing copies nothing: the row stays shared with whatever copy holds it.
        if *self.rows.get(id)?.cell(col) == cell {
            return Some(cell);
        }
        let due_old = match (&self.due, self.rows.get(id)) {
            (Some(d), Some(row)) if d.watches(col) => {
                let space = labels.read();
                d.key_of(row, &space)
            }
            _ => None,
        };
        let old = self.rows.get_mut(id)?.set(col, cell);
        if let Some(ix) = self.indexes.iter_mut().find(|ix| ix.col == col) {
            let space = labels.read();
            let new = self.rows.get(id).expect("written above").cell(col).clone();
            ix.drop(&space, &old, id);
            ix.add(&space, &new, id);
        }
        if self.due.as_ref().is_some_and(|d| d.watches(col)) {
            let space = labels.read();
            let d = self.due.as_mut().expect("watching");
            if let Some(t) = due_old {
                d.by.remove(&(t, id));
            }
            if let Some(t) = d.key_of(self.rows.get(id).expect("written above"), &space) {
                d.by.insert((t, id), ());
            }
        }
        Some(old)
    }

    /// Writes fields of the row `id` given by name, as their text form. Nothing happens when there is no such row.
    pub fn write_fields(&mut self, labels: &Labels, id: Label, fields: Vec<(&str, Value)>) {
        self.exists = true;
        if !self.rows.contains(id) {
            return;
        }
        for (field, value) in fields {
            let col = self.col_for(field, labels);
            let cell = if Self::names(self.schema.cols[col].kind, &value) { labels.write(|space| Cell::named(&value, space)) } else { plain(&value) };
            self.write(labels, id, col, cell);
        }
    }

    pub fn remove(&mut self, labels: &Labels, id: Label) -> Option<Arc<Row>> {
        self.exists = true;
        if !self.rows.contains(id) {
            return None;
        }
        let space = labels.read();
        let old = self.rows.remove(&space, id)?;
        for ix in &mut self.indexes {
            ix.drop(&space, old.cell(ix.col), id);
        }
        if let Some(d) = &mut self.due {
            if let Some(t) = d.key_of(&old, &space) {
                d.by.remove(&(t, id));
            }
        }
        Some(old)
    }

    /// Empties the collection; it is still one the world has.
    pub fn clear(&mut self) {
        self.exists = true;
        self.rows.clear();
        for ix in &mut self.indexes {
            ix.by.clear();
            ix.none.clear();
        }
        if let Some(d) = &mut self.due {
            d.by.clear();
        }
    }

    /// The rows due at or before `tick` (their due column at most `tick`, their status one of the live ones), by
    /// the text of their ids: what the walks that asked every row for this used to find.
    pub fn due_at(&self, space: &LabelSpace, tick: i64) -> Vec<Label> {
        let Some(d) = &self.due else { return Vec::new() };
        let mut ids: Vec<Label> = d.by.keys().take_while(|(t, _)| *t <= tick).map(|(_, id)| *id).collect();
        ids.sort_by_key(|l| space.rank(*l));
        ids
    }

    /// The earliest tick a row of the collection is due at, when one is.
    pub fn next_due(&self) -> Option<i64> {
        self.due.as_ref().and_then(|d| d.by.first().map(|((t, _), _)| *t))
    }
}

impl Index {
    /// After a row was put in place of `old`: the old row's entry goes, unless the new row says the same. Two
    /// no-values (absent and null) say the same: both are the rows that say no value.
    fn drop_unless_same(&mut self, space: &LabelSpace, old: &Row, new: &Row, id: Label) {
        let (a, b) = (old.cell(self.col), new.cell(self.col));
        let same = match (a, b) {
            (Cell::Absent | Cell::Null, Cell::Absent | Cell::Null) => true,
            _ => a == b,
        };
        if !same {
            self.drop(space, a, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draws(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut seed = seed;
        move |n| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        }
    }

    /// A trie holds what a map holds, through any order of writes and copies, and a copy is not written by a write
    /// to the original.
    #[test]
    fn a_trie_holds_what_a_map_holds_and_a_copy_keeps_what_it_held() {
        let mut draw = draws(11);
        let (mut trie, mut map) = (Trie::<u64>::new(), BTreeMap::new());
        let mut kept: Vec<(Trie<u64>, BTreeMap<u32, u64>)> = Vec::new();
        for step in 0..20_000u64 {
            let key = if draw(4) == 0 { draw(5_000_000) as u32 } else { draw(300) as u32 };
            match draw(5) {
                0 | 1 => assert_eq!(trie.insert(key, step).map(|v| *v), map.insert(key, step), "step {step}"),
                2 => assert_eq!(trie.remove(key).map(|v| *v), map.remove(&key), "step {step}"),
                3 => {
                    if let Some(v) = trie.get_mut(key) {
                        *v += 1;
                        *map.get_mut(&key).unwrap() += 1;
                    } else {
                        assert!(!map.contains_key(&key));
                    }
                }
                _ => {
                    if kept.len() < 8 {
                        kept.push((trie.clone(), map.clone()));
                    }
                }
            }
            assert_eq!(trie.len(), map.len());
            assert_eq!(trie.get(key), map.get(&key));
        }
        for (t, m) in kept.iter().chain([&(trie, map)]) {
            assert_eq!(t.iter().map(|(k, v)| (k, *v)).collect::<Vec<_>>(), m.iter().map(|(k, v)| (*k, *v)).collect::<Vec<_>>());
        }
    }

    /// A sorted run holds what an ordered map holds, gives up its front like one, and a copy keeps what it held.
    #[test]
    fn a_sorted_run_holds_what_an_ordered_map_holds() {
        let mut draw = draws(5);
        let (mut sorted, mut map) = (Sorted::<(i64, u64), u64>::new(), BTreeMap::new());
        let mut kept = Vec::new();
        for step in 0..20_000u64 {
            let key = (draw(50) as i64, draw(40));
            match draw(8) {
                0..=3 => assert_eq!(sorted.insert(key, step), map.insert(key, step)),
                4 | 5 => assert_eq!(sorted.remove(&key), map.remove(&key)),
                6 => {
                    let tick = draw(50) as i64;
                    let taken = sorted.take_front(|k| k.0 <= tick);
                    let rest = map.split_off(&(tick + 1, 0));
                    assert_eq!(taken, std::mem::replace(&mut map, rest).into_iter().collect::<Vec<_>>());
                }
                _ => {
                    if kept.len() < 8 {
                        kept.push((sorted.clone(), map.clone()));
                    }
                }
            }
            assert_eq!(sorted.len(), map.len());
            assert_eq!(sorted.get(&key), map.get(&key));
            assert_eq!(sorted.from(&key).next().map(|(k, _)| *k), map.range(key..).next().map(|(k, _)| *k), "step {step}");
        }
        for (s, m) in kept.iter().chain([&(sorted, map)]) {
            assert_eq!(s.iter().cloned().collect::<Vec<_>>(), m.iter().map(|(k, v)| (*k, *v)).collect::<Vec<_>>());
        }
    }

    /// A table gives back the records it was given, in the order of their ids' text, finds by an indexed column
    /// what reading every record finds, and a copy keeps what it held.
    #[test]
    fn a_table_gives_back_its_records_in_text_order_and_finds_them_by_an_indexed_column() {
        let labels = Labels::default();
        let mut draw = draws(3);
        let mut table = Table::new("offer_slots", &labels);
        let mut map: BTreeMap<String, Value> = BTreeMap::new();
        let mut kept = Vec::new();
        for step in 0..3000 {
            let id = format!("slot:{}", draw(60));
            let record = Value::map([("offer", format!("offer:{}", draw(5)).into()), ("individual", format!("p{}", draw(7)).into()), ("n", (draw(3) as i64).into())]);
            match draw(7) {
                0..=2 => {
                    table.put(&labels, &id, &record);
                    map.insert(id, record);
                }
                3 => {
                    table.remove(&labels, labels.intern(&id));
                    map.remove(&id);
                }
                4 | 5 => {
                    let offer = format!("offer:{}", draw(5));
                    table.write_fields(&labels, labels.intern(&id), vec![("offer", offer.as_str().into()), ("note", "x".into())]);
                    if let Some(Value::Map(m)) = map.get_mut(&id) {
                        m.insert("offer".into(), offer.as_str().into());
                        m.insert("note".into(), "x".into());
                    }
                }
                _ => {
                    if kept.len() < 6 {
                        kept.push((table.clone(), map.clone()));
                    }
                }
            }
            for (t, m) in kept.last().into_iter().chain([&(table.clone(), map.clone())]) {
                let held: Vec<(String, Value)> = t.rows().map(|r| (r.text().to_string(), t.value(r, &labels).clone())).collect();
                assert_eq!(held, m.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>(), "step {step}");
                for offer in 0..5 {
                    let said = format!("offer:{offer}");
                    let read: Vec<&String> = m.iter().filter(|(_, r)| r.get("offer").and_then(Value::as_str) == Some(said.as_str())).map(|(k, _)| k).collect();
                    let found: Vec<&str> = labels.find(&said).map_or(Vec::new(), |l| t.saying(offer_slots::OFFER, l).into_iter().map(Row::text).collect());
                    assert_eq!(found, read, "step {step}");
                }
            }
        }
    }
}
