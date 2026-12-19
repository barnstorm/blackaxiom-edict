//! Relationship-dimension values found by label, from either end, and a decay that costs what moves
//! (work package EDICT-WP1).
//!
//! The rows of the two tables, `dimensions` and `relationship_dimensions`, stay the authority: nothing here is
//! saved, hashed, exported or compared as state. This is the second key of the same values: a value is found by
//! the labels of its dimension and its two ends ([`DimTable::rows`]), from either end, with the rows that decay
//! apart (`moving`), so a decay tick costs what moves and no reader walks the table.
//!
//! A label's number is never written to a record, an event, a receipt, a checkpoint, a hash, an error message or
//! any output, and it never decides an order that can be observed: order that can be observed is always the
//! order of the text.

use crate::table::{dimensions as D, relationship_dimensions as R, Row, Sorted, Trie};
use nexus::{Cell, Label, Labels, Value};
use std::cmp::Ordering;

/// One dimension's definition, as `core:define_dimension` writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DimDef {
    pub min: i64,
    pub max: i64,
    pub initial: i64,
    pub decay: i64,
}

/// `(dimension, one end, the other end)`.
pub type DimKey = (Label, Label, Label);

/// The second key over the two tables. `defs` holds each dimension's definition by the label of its name;
/// `rows` holds each value keyed `(dimension, from, to)`; `toward` indexes the same rows from the other end,
/// keyed `(dimension, to, from)`; `moving` holds exactly the rows whose dimension decays and whose value differs
/// from its initial, keyed by the row's id in the order of its text, which the decay tick walks. `stale` marks
/// a table that may no longer reflect the rows: the next use rebuilds it and names what differed.
#[derive(Clone, Default)]
pub struct DimTable {
    pub defs: Trie<DimDef>,
    pub rows: Sorted<DimKey, i64>,
    pub toward: Sorted<DimKey>,
    pub moving: Sorted<Label, DimKey>,
    pub stale: bool,
}

fn lowest(dimension: Label, end: Label) -> impl Fn(&DimKey) -> Ordering {
    move |k| (k.0, k.1, 1u8).cmp(&(dimension, end, 0u8))
}

impl DimTable {
    /// Brings the table up to date from the definition row just written. A row that does not name its dimension
    /// leaves the table marked `stale`.
    pub fn defined(&mut self, row: &Row) {
        let Some(name) = row.label(D::NAME) else {
            self.stale = true;
            return;
        };
        let d = DimDef {
            min: row.int(D::MIN).unwrap_or(-1000),
            max: row.int(D::MAX).unwrap_or(1000),
            initial: row.int(D::INITIAL).unwrap_or(0),
            decay: row.int(D::DECAY).unwrap_or(0),
        };
        self.defs.insert(name.raw(), d);
    }

    /// Brings the table up to date from the value row just written. Reads no other row. A row that does not
    /// carry the fields its table is written with leaves the table marked `stale`, so the next use rebuilds from
    /// the rows and names the difference, instead of quietly holding a row it cannot read. Returns the key when a
    /// reader of that value is now answered differently.
    pub fn applied(&mut self, row: &Row, labels: &Labels) -> Option<DimKey> {
        let (Some(dim), Some(from), Some(to), Some(value)) = (row.label(R::DIMENSION), row.label(R::FROM), row.label(R::TO), row.int(R::VALUE)) else {
            self.stale = true;
            return None;
        };
        let key = (dim, from, to);
        let before = self.rows.insert(key, value).unwrap_or(self.initial_of(dim));
        self.toward.insert((dim, to, from), ());
        let space = labels.read();
        let by_text = |a: &Label, b: &Label| space.cmp_text(*a, *b);
        if self.decays(dim) && value != self.initial_of(dim) {
            self.moving.insert_by(row.id, key, by_text);
        } else if !self.moving.is_empty() {
            self.moving.remove_by(&row.id, by_text);
        }
        (before != value).then_some(key)
    }

    /// Whether the dimension decays.
    fn decays(&self, dim: Label) -> bool {
        self.defs.get(dim.raw()).is_some_and(|d| d.decay > 0)
    }

    /// The dimension's initial value; 0 when no definition is held, which no written row can meet, since a
    /// row is only written for a dimension a definition defines.
    fn initial_of(&self, dim: Label) -> i64 {
        self.defs.get(dim.raw()).map_or(0, |d| d.initial)
    }

    /// The value held from `from` toward `to` in `dimension`; `None` when the pair holds nothing.
    pub fn held(&self, from: Label, to: Label, dimension: Label) -> Option<i64> {
        self.rows.get(&(dimension, from, to)).copied()
    }

    /// What a reader of one value sees: the value held, else the definition's initial, else unknown when the
    /// dimension was never defined.
    pub fn read(&self, from: Option<Label>, to: Option<Label>, dimension: Option<Label>) -> Cell {
        let Some(def) = dimension.and_then(|d| self.defs.get(d.raw())) else { return Cell::Unknown };
        match (from, to) {
            (Some(from), Some(to)) => Cell::Int(self.held(from, to, dimension.expect("defined")).unwrap_or(def.initial)),
            _ => Cell::Int(def.initial),
        }
    }

    /// `(to, value)` for everything held from `from` in `dimension`, ordered by `to` as text.
    pub fn from_rows(&self, from: &str, dimension: &str, labels: &Labels) -> Vec<(String, i64)> {
        self.edges(from, dimension, false, labels)
    }

    /// `(from, value)` for everything held toward `to` in `dimension`, ordered by `from` as text.
    pub fn toward_rows(&self, to: &str, dimension: &str, labels: &Labels) -> Vec<(String, i64)> {
        self.edges(to, dimension, true, labels)
    }

    /// One end of the index, walked over the label keys, named by text, sorted by text.
    fn edges(&self, who: &str, dimension: &str, backward: bool, labels: &Labels) -> Vec<(String, i64)> {
        let space = labels.read();
        let (Some(dn), Some(wn)) = (space.find(dimension), space.find(who)) else { return Vec::new() };
        let mut out: Vec<(String, i64)> = if backward {
            self.toward
                .from_with(lowest(dn, wn))
                .take_while(|(k, _)| k.0 == dn && k.1 == wn)
                .filter_map(|(k, _)| Some((space.name(k.2).to_string(), *self.rows.get(&(dn, k.2, wn))?)))
                .collect()
        } else {
            self.rows.from_with(lowest(dn, wn)).take_while(|(k, _)| k.0 == dn && k.1 == wn).map(|(k, v)| (space.name(k.2).to_string(), *v)).collect()
        };
        out.sort();
        out
    }

    /// Compares two tables: the same definitions, the same values from either end, the same moving rows. The
    /// first difference is named, in text.
    pub fn matches(&self, fresh: &DimTable, labels: &Labels) -> std::result::Result<(), String> {
        let space = labels.read();
        let n = |l: Label| space.name(l).to_string();
        if self.defs.len() != fresh.defs.len() {
            return Err(format!("the table holds {} dimension definitions, the records say {}", self.defs.len(), fresh.defs.len()));
        }
        for (dim, d) in fresh.defs.iter() {
            let name = n(Label::from_raw(dim));
            match self.defs.get(dim) {
                None => return Err(format!("the records define {name}, the table does not")),
                Some(mine) if mine != d => return Err(format!("the definition of {name} differs: the records say {d:?}, the table holds {mine:?}")),
                _ => {}
            }
        }
        if self.rows.len() != fresh.rows.len() {
            return Err(format!("the table holds {} values, the records say {}", self.rows.len(), fresh.rows.len()));
        }
        for (k, v) in fresh.rows.iter() {
            let (dim, from, to) = (n(k.0), n(k.1), n(k.2));
            match self.rows.get(k) {
                None => return Err(format!("the records hold {dim} from {from} toward {to}, the table does not")),
                Some(mine) if mine != v => return Err(format!("{dim} from {from} toward {to}: the records hold {v}, the table holds {mine}")),
                _ => {}
            }
        }
        if self.toward.len() != fresh.toward.len() {
            return Err(format!("the table holds {} opposite-end indexes, the records say {}", self.toward.len(), fresh.toward.len()));
        }
        for k in fresh.toward.keys() {
            if self.toward.get(k).is_none() || self.rows.get(&(k.0, k.2, k.1)).is_none() {
                return Err(format!("the records index {} toward {} from {}, the table does not", n(k.0), n(k.1), n(k.2)));
            }
        }
        if self.moving.len() != fresh.moving.len() {
            return Err(format!("the table holds {} moving rows, the records say {}", self.moving.len(), fresh.moving.len()));
        }
        for ((id, key), mine) in fresh.moving.iter().zip(self.moving.iter()) {
            if mine.0 != *id {
                return Err(format!("the records decay {}, the table does not", n(*id)));
            }
            if mine.1 != *key {
                return Err(format!("{} names a different row in the table than in the records", n(*id)));
            }
        }
        Ok(())
    }
}

/// A fresh table built from the rows alone: what a restore builds, and what `State::dims_match_records`
/// compares with the table it holds. Reads both tables once, definitions first so that every row finds
/// its definition.
pub fn table_from_records(s: &crate::state::State) -> DimTable {
    let mut t = DimTable::default();
    for row in s.table(D::T).rows() {
        t.defined(row);
    }
    for row in s.table(R::T).rows() {
        t.applied(row, &s.labels);
    }
    t.stale = false;
    t
}

/// The value of one edge, answered from the rows alone, for a reader whose table is stale: the row by its id
/// (`crate::domain::id_of`, the one place the id text is built), else the one definition's initial.
/// `None` when the dimension or the pair holds nothing.
pub fn held_from_records(s: &crate::state::State, from: &str, to: &str, dimension: &str) -> Option<i64> {
    s.rec("relationship_dimensions", &crate::domain::id_of(from, to, dimension))
        .and_then(|r| r.get("value"))
        .and_then(Value::as_int)
        .or_else(|| s.rec("dimensions", &format!("dimension:{dimension}")).and_then(|d| d.get("initial")).and_then(Value::as_int))
}

/// What a reader of one value sees, answered from the rows alone: the value held, else the definition's
/// initial, else unknown when the dimension was never defined.
pub fn value_from_records(s: &crate::state::State, from: &str, to: &str, dimension: &str) -> Value {
    match held_from_records(s, from, to, dimension) {
        Some(v) => Value::Int(v),
        None => Value::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;

    /// A write of one of the two collections straight through `collection_mut` leaves the table stale; while
    /// it is so the readers answer from the records, `dims_match_records` refuses, and `dims_refresh`
    /// brings the table back to the records.
    #[test]
    fn a_stale_table_is_never_read() {
        let mut s = State::new("t", 1);
        s.put_new(
            "dimensions",
            "dimension:d",
            "dimension",
            vec![("name", "d".into()), ("min", Value::Int(-1000)), ("max", Value::Int(1000)), ("initial", Value::Int(0)), ("decay", Value::Int(0))],
        );
        s.put_new(
            "relationship_dimensions",
            "dim:d:a>b",
            "relationship_dimension",
            vec![("from", "a".into()), ("to", "b".into()), ("dimension", "d".into()), ("value", Value::Int(5))],
        );
        s.collection_mut("relationship_dimensions").insert(
            "dim:d:c>b".to_string(),
            Value::map([("from", "c".into()), ("to", "b".into()), ("dimension", "d".into()), ("value", Value::Int(7))]),
        );
        assert!(s.dims.stale);
        assert_eq!(s.dim_value("c", "b", "d"), Value::Int(7));
        assert_eq!(s.dim_held("c", "b", "d"), Some(7));
        assert_eq!(s.dims_from("c", "d"), vec![("b".to_string(), 7)]);
        assert_eq!(s.dims_from("a", "d"), vec![("b".to_string(), 5)]);
        assert!(s.dims_match_records().is_err());
        s.dims_refresh();
        assert!(!s.dims.stale);
        assert!(s.dims_match_records().is_ok());
        assert_eq!(s.dim_value("c", "b", "d"), Value::Int(7));
    }
}
