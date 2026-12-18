//! Relationship-dimension values found by number, from either end, and a decay that costs what moves
//! (work package EDICT-WP1).
//!
//! The records of the two collections, `dimensions` and `relationship_dimensions`, stay the authority: they are
//! written exactly as before, and nothing here is saved, hashed, exported or compared as state. This module adds
//! a second way to find the same values. Every distinct text is given a number, in the order first seen
//! ([`Names`]), and [`DimTable`] keeps the values keyed by those numbers, from either end, with the rows that
//! decay apart (`moving`), so a decay tick costs what moves and no reader walks the records.
//!
//! A number is never written to a record, an event, a receipt, a checkpoint, a hash, an error message or any
//! output, and it never decides an order that can be observed: order that can be observed is always the order of
//! the text. Two tables built in different orders intern different numbers for the same texts, so tables are
//! compared by text ([`DimTable::matches`]).

use nexus::{SharedMap, Value};

/// One dimension's definition, as `core:define_dimension` writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DimDef {
    pub min: i64,
    pub max: i64,
    pub initial: i64,
    pub decay: i64,
}

/// Gives each distinct text a number, in the order first seen, and gives the text back. Cheap to clone: the
/// maps are shared whole, and a write copies the path to what it writes.
#[derive(Clone, Debug, Default)]
pub struct Names {
    by_text: SharedMap<String, u32>,
    by_number: SharedMap<u32, String>,
}

impl Names {
    /// The number of `text`, given one on first sight.
    pub fn intern(&mut self, text: &str) -> u32 {
        if let Some(n) = self.by_text.get(text) {
            return *n;
        }
        let n = self.by_text.len() as u32;
        self.by_text.insert(text.to_string(), n);
        self.by_number.insert(n, text.to_string());
        n
    }

    /// The number of a text already seen.
    pub fn number(&self, text: &str) -> Option<u32> {
        self.by_text.get(text).copied()
    }

    /// The text of a number already seen.
    pub fn text(&self, n: u32) -> Option<&String> {
        self.by_number.get(&n)
    }
}

/// The table over the two collections. `defs` holds each dimension's definition keyed by the number of its
/// name; `rows` holds each value keyed `(dimension, from, to)`; `toward` indexes the same rows from the
/// other end, keyed `(dimension, to, from)`; `moving` holds exactly the rows whose dimension decays and
/// whose value differs from its initial, keyed by the record's id text, which the decay tick walks in key
/// order -- the order of the records themselves. `stale` marks a table that may no longer reflect the
/// records: the next use rebuilds it and names what differed.
#[derive(Clone, Debug, Default)]
pub struct DimTable {
    pub names: Names,
    pub defs: SharedMap<u32, DimDef>,
    pub rows: SharedMap<(u32, u32, u32), i64>,
    pub toward: SharedMap<(u32, u32, u32), ()>,
    pub moving: SharedMap<String, (u32, u32, u32)>,
    pub stale: bool,
}

impl DimTable {
    /// Brings the table up to date from the record just written, by `put_new` or `update`. Reads no other
    /// record. A record that does not carry the fields its collection is written with leaves the table marked
    /// `stale`, so the next use rebuilds from the records and names the difference, instead of quietly
    /// holding a row it cannot read.
    pub fn applied(&mut self, coll: &str, id: &str, r: &Value) {
        if coll == "dimensions" {
            let Some(name) = r.get("name").and_then(Value::as_str) else {
                self.stale = true;
                return;
            };
            let n = self.names.intern(name);
            let d = DimDef {
                min: r.get("min").and_then(Value::as_int).unwrap_or(-1000),
                max: r.get("max").and_then(Value::as_int).unwrap_or(1000),
                initial: r.get("initial").and_then(Value::as_int).unwrap_or(0),
                decay: r.get("decay").and_then(Value::as_int).unwrap_or(0),
            };
            self.defs.insert(n, d);
            return;
        }
        if coll == "relationship_dimensions" {
            let (Some(dim), Some(from), Some(to), Some(value)) = (
                r.get("dimension").and_then(Value::as_str),
                r.get("from").and_then(Value::as_str),
                r.get("to").and_then(Value::as_str),
                r.get("value").and_then(Value::as_int),
            ) else {
                self.stale = true;
                return;
            };
            let key = (self.names.intern(dim), self.names.intern(from), self.names.intern(to));
            self.rows.insert(key, value);
            self.toward.insert((key.0, key.2, key.1), ());
            self.moving.remove(id);
            if self.decays(key.0) && value != self.initial_of(key.0) {
                self.moving.insert(id.to_string(), key);
            }
        }
    }

    /// Whether the dimension decays.
    fn decays(&self, dn: u32) -> bool {
        self.defs.get(&dn).is_some_and(|d| d.decay > 0)
    }

    /// The dimension's initial value; 0 when no definition is held, which no written row can meet, since a
    /// row is only written for a dimension a definition defines.
    fn initial_of(&self, dn: u32) -> i64 {
        self.defs.get(&dn).map_or(0, |d| d.initial)
    }

    /// The value held from `from` toward `to` in `dimension`, all by text; `None` when the dimension
    /// or the pair holds nothing.
    pub fn held(&self, from: &str, to: &str, dimension: &str) -> Option<i64> {
        let dn = self.names.number(dimension)?;
        let fn_ = self.names.number(from)?;
        let tn = self.names.number(to)?;
        self.rows.get(&(dn, fn_, tn)).copied()
    }

    /// What a reader of one value sees: the value held, else the definition's initial, else unknown when the
    /// dimension was never defined.
    pub fn read(&self, from: &str, to: &str, dimension: &str) -> Value {
        let Some(dn) = self.names.number(dimension) else { return Value::Unknown };
        match self.held(from, to, dimension) {
            Some(v) => Value::Int(v),
            None => self.defs.get(&dn).map_or(Value::Unknown, |d| Value::Int(d.initial)),
        }
    }

    /// `(to, value)` for everything held from `from` in `dimension`, ordered by `to` as text.
    pub fn from_rows(&self, from: &str, dimension: &str) -> Vec<(String, i64)> {
        self.edges(from, dimension, false)
    }

    /// `(from, value)` for everything held toward `to` in `dimension`, ordered by `from` as text.
    pub fn toward_rows(&self, to: &str, dimension: &str) -> Vec<(String, i64)> {
        self.edges(to, dimension, true)
    }

    /// One end of the index, walked by range over the number keys, named by text, sorted by text.
    fn edges(&self, who: &str, dimension: &str, backward: bool) -> Vec<(String, i64)> {
        let Some(dn) = self.names.number(dimension) else { return Vec::new() };
        let Some(wn) = self.names.number(who) else { return Vec::new() };
        let mut out: Vec<(String, i64)> = Vec::new();
        if backward {
            for ((_, _, fn_), ()) in self.toward.range((dn, wn, 0)..).take_while(|(k, _)| k.0 == dn && k.1 == wn) {
                if let (Some(text), Some(v)) = (self.names.text(*fn_), self.rows.get(&(dn, *fn_, wn))) {
                    out.push((text.clone(), *v));
                }
            }
        } else {
            for ((_, _, tn), v) in self.rows.range((dn, wn, 0)..).take_while(|(k, _)| k.0 == dn && k.1 == wn) {
                if let Some(text) = self.names.text(*tn) {
                    out.push((text.clone(), *v));
                }
            }
        }
        out.sort();
        out
    }

    /// Compares two tables by text: the same definitions, the same values from either end, the same moving
    /// rows. The first difference is named. Numbers are never compared or shown.
    pub fn matches(&self, fresh: &DimTable) -> std::result::Result<(), String> {
        fn own<'a>(t: &'a DimTable, n: u32) -> &'a str {
            t.names.text(n).expect("a table knows the texts of its own numbers").as_str()
        }
        if self.defs.len() != fresh.defs.len() {
            return Err(format!("the table holds {} dimension definitions, the records say {}", self.defs.len(), fresh.defs.len()));
        }
        for (n, d) in fresh.defs.iter() {
            let name = own(fresh, *n);
            match self.names.number(name).and_then(|mine| self.defs.get(&mine)) {
                None => return Err(format!("the records define {name}, the table does not")),
                Some(mine) if mine != d => {
                    return Err(format!("the definition of {name} differs: the records say {d:?}, the table holds {mine:?}"))
                }
                _ => {}
            }
        }
        if self.rows.len() != fresh.rows.len() {
            return Err(format!("the table holds {} values, the records say {}", self.rows.len(), fresh.rows.len()));
        }
        for (k, v) in fresh.rows.iter() {
            let (dim, from, to) = (own(fresh, k.0), own(fresh, k.1), own(fresh, k.2));
            match self.held(from, to, dim) {
                None => return Err(format!("the records hold {dim} from {from} toward {to}, the table does not")),
                Some(mine) if mine != *v => {
                    return Err(format!("{dim} from {from} toward {to}: the records hold {v}, the table holds {mine}"))
                }
                _ => {}
            }
        }
        if self.toward.len() != fresh.toward.len() {
            return Err(format!("the table holds {} opposite-end indexes, the records say {}", self.toward.len(), fresh.toward.len()));
        }
        for k in fresh.toward.keys() {
            let (dim, to, from) = (own(fresh, k.0), own(fresh, k.1), own(fresh, k.2));
            let mine = self.names.number(dim).and_then(|dn| {
                self.names
                    .number(to)
                    .and_then(|tn| self.names.number(from).map(|fn_| (dn, tn, fn_)))
                    .map(|key| (dn, key))
            });
            match mine {
                Some((dn, key)) if self.toward.contains_key(&key) && self.rows.contains_key(&(dn, key.2, key.1)) => {}
                _ => return Err(format!("the records index {dim} toward {to} from {from}, the table does not")),
            }
        }
        if self.moving.len() != fresh.moving.len() {
            return Err(format!("the table holds {} moving rows, the records say {}", self.moving.len(), fresh.moving.len()));
        }
        for (id, key) in fresh.moving.iter() {
            match self.moving.get(id) {
                None => return Err(format!("the records decay {id}, the table does not")),
                Some(mine) => {
                    let mine_texts = (self.names.text(mine.0), self.names.text(mine.1), self.names.text(mine.2));
                    let fresh_texts = (fresh.names.text(key.0), fresh.names.text(key.1), fresh.names.text(key.2));
                    if mine_texts != fresh_texts {
                        return Err(format!("{id} names a different row in the table than in the records"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// A fresh table built from the records alone: what a restore builds, and what `State::dims_match_records`
/// compares with the table it holds. Reads both collections once, definitions first so that every row finds
/// its definition.
pub fn table_from_records(s: &crate::state::State) -> DimTable {
    let mut t = DimTable::default();
    for (id, r) in s.recs("dimensions") {
        t.applied("dimensions", id, r);
    }
    for (id, r) in s.recs("relationship_dimensions") {
        t.applied("relationship_dimensions", id, r);
    }
    t.stale = false;
    t
}

/// The value of one edge, answered from the records alone, for a reader whose table is stale: the record by
/// its id (`crate::domain::id_of`, the one place the id text is built), else the one definition's initial.
/// `None` when the dimension or the pair holds nothing.
pub fn held_from_records(s: &crate::state::State, from: &str, to: &str, dimension: &str) -> Option<i64> {
    s.rec("relationship_dimensions", &crate::domain::id_of(from, to, dimension))
        .and_then(|r| r.get("value"))
        .and_then(Value::as_int)
        .or_else(|| {
            s.rec("dimensions", &format!("dimension:{dimension}"))
                .and_then(|d| d.get("initial"))
                .and_then(Value::as_int)
        })
}

/// What a reader of one value sees, answered from the records alone: the value held, else the definition's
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
            vec![
                ("name", "d".into()),
                ("min", Value::Int(-1000)),
                ("max", Value::Int(1000)),
                ("initial", Value::Int(0)),
                ("decay", Value::Int(0)),
            ],
        );
        s.put_new(
            "relationship_dimensions",
            "dim:d:a>b",
            "relationship_dimension",
            vec![
                ("from", "a".into()),
                ("to", "b".into()),
                ("dimension", "d".into()),
                ("value", Value::Int(5)),
            ],
        );
        s.collection_mut("relationship_dimensions").insert(
            "dim:d:c>b".to_string(),
            Value::map([
                ("from", "c".into()),
                ("to", "b".into()),
                ("dimension", "d".into()),
                ("value", Value::Int(7)),
            ]),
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
