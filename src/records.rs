//! The domain records of one collection (individuals, places, offer slots, ...), and which of them say the same of
//! the fields the engine looks them up by.

use nexus::{SharedMap, Value};
use std::ops::Deref;
use std::sync::Arc;

/// The text fields each of these collections is also kept by: who is in a place, who holds a slot of an offer and which
/// slots someone holds, what offers an action, and where the ways out of a place lead. Every event at a place asks for
/// the first, every event of an offer for the next ones and every journey for the last, and reading the whole collection each time costs the square of the population.
const KEPT_BY: &[(&str, &[&str])] = &[("individuals", &["place_id"]), ("offer_slots", &["offer", "individual"]), ("offers", &["action"]), ("place_links", &["from"])];

/// Records by id. It reads as a map of them; it is written through its own methods, which keep the other keys.
#[derive(Clone, Debug, Default)]
pub struct Records {
    all: SharedMap<String, Value>,
    kept_by: &'static [&'static str],
    /// `(which of the fields, its text, the record's id)` of every record; of `written`, as it was before.
    found: SharedMap<(usize, String, String), ()>,
    /// The record last given out to be written, and what it said in the fields then. What it says now is read where it
    /// is asked for.
    written: Option<(String, Vec<Option<String>>)>,
}

impl Deref for Records {
    type Target = SharedMap<String, Value>;

    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

impl PartialEq for Records {
    fn eq(&self, other: &Records) -> bool {
        self.all == other.all
    }
}

impl Records {
    /// An empty collection of the name `collection`.
    pub fn of(collection: &str) -> Records {
        let kept_by = KEPT_BY.iter().find(|(name, _)| *name == collection).map_or(&[][..], |(_, fields)| *fields);
        Records { kept_by, ..Records::default() }
    }

    pub fn insert(&mut self, id: String, record: impl Into<Arc<Value>>) {
        self.before_writing(&id);
        self.all.insert(id, record);
    }

    pub fn remove(&mut self, id: &str) -> Option<Arc<Value>> {
        self.before_writing(id);
        self.all.remove(id)
    }

    pub fn clear(&mut self) {
        *self = Records { kept_by: self.kept_by, ..Records::default() };
    }

    /// The record `id`, writable: a copy of the record alone when another copy of the collection shares it.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Value> {
        self.before_writing(id);
        self.all.get_mut(id)
    }

    /// The record `id`, for writing `fields` alone.
    pub fn get_mut_for(&mut self, id: &str, fields: &[(&str, Value)]) -> Option<&mut Value> {
        if fields.iter().any(|(field, _)| self.kept_by.contains(field)) {
            self.before_writing(id);
        }
        self.all.get_mut(id)
    }

    /// The records whose `field` is the text `said`, in id order.
    pub fn saying(&self, field: &str, said: &str) -> Vec<(&String, &Value)> {
        let says = |record: &Value| record.get(field).and_then(Value::as_str) == Some(said);
        let Some(which) = self.kept_by.iter().position(|kept| *kept == field) else {
            return self.all.iter().filter(|(_, record)| says(record)).collect();
        };
        let written = self.written.as_ref().map(|(id, _)| id);
        let mut out: Vec<(&String, &Value)> = self
            .found
            .range((which, said.to_string(), String::new())..)
            .take_while(|((w, s, _), _)| *w == which && s == said)
            .filter(|((_, _, id), _)| Some(id) != written)
            .filter_map(|((_, _, id), _)| Some((id, self.all.get(id)?)))
            .collect();
        if let Some(id) = written {
            if let Some(record) = self.all.get(id).filter(|record| says(record)) {
                let at = out.partition_point(|(other, _)| *other < id);
                out.insert(at, (id, record));
            }
        }
        out
    }

    /// What the record `id` says in each of the fields, as it stands.
    fn says(&self, id: &str) -> Vec<Option<String>> {
        let record = self.all.get(id);
        self.kept_by.iter().map(|field| record?.get(field)?.as_str().map(str::to_string)).collect()
    }

    /// Notes what `id` says before it is written, and settles the record written before it: the second keys take what
    /// it says now for what it said then, where the two differ.
    fn before_writing(&mut self, id: &str) {
        if self.kept_by.is_empty() || self.written.as_ref().is_some_and(|(written, _)| written == id) {
            return;
        }
        if let Some((written, said)) = self.written.take() {
            for (which, (then, now)) in said.into_iter().zip(self.says(&written)).enumerate().filter(|(_, (then, now))| then != now) {
                if let Some(then) = then {
                    self.found.remove(&(which, then, written.clone()));
                }
                if let Some(now) = now {
                    self.found.insert((which, now, written.clone()), ());
                }
            }
        }
        self.written = Some((id.to_string(), self.says(id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(offer: &str, individual: &str) -> Value {
        Value::map([("offer", offer.into()), ("individual", individual.into())])
    }

    /// What the second keys find is what reading every record finds, through any order of writes and copies.
    #[test]
    fn the_second_keys_find_what_reading_every_record_finds() {
        let mut slots = Records::of("offer_slots");
        let mut kept = Vec::new();
        let mut seed = 7u64;
        let mut draw = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for step in 0..4000 {
            let (id, record) = (format!("slot:{}", draw(40)), slot(&draw(5).to_string(), &draw(7).to_string()));
            match draw(6) {
                0 | 1 => slots.insert(id, record),
                2 => drop(slots.remove(&id)),
                3 | 4 => {
                    if let Some(held) = slots.get_mut(&id) {
                        *held = record;
                    }
                }
                _ => kept.push(slots.clone()),
            }
            if step % 997 == 0 {
                slots.clear();
            }
            for copy in [&slots].into_iter().chain(kept.last()) {
                for (field, n) in [("offer", 5), ("individual", 7), ("unkept", 1)] {
                    for said in (0..n).map(|n: i64| n.to_string()) {
                        let read: Vec<_> = copy.iter().filter(|(_, r)| r.get(field).and_then(Value::as_str) == Some(said.as_str())).collect();
                        assert_eq!(copy.saying(field, &said), read, "step {step}");
                    }
                }
            }
        }
    }
}
