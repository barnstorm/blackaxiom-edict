//! Diagnostics: counters and structured metrics (spec 27). Read-only; never changes world state.

use crate::World;
use nexus::{Status, Value};
use std::collections::BTreeMap;

pub fn counters(w: &World) -> Value {
    let st = w.state();
    let mut rejected = 0i64;
    let mut failed = 0i64;
    for r in st.receipts.values() {
        match r.receipt.status {
            Status::Rejected => rejected += 1,
            Status::Failed => failed += 1,
            _ => {}
        }
    }
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for a in st.accounts.values() {
        for (r, q) in &a.balances {
            *totals.entry(r.clone()).or_insert(0) += q;
        }
    }
    let active = st.recs("individuals").filter(|(_, r)| r.get("status").and_then(Value::as_str) == Some("active")).count();
    let vacancies = st.recs("offices").filter(|(_, r)| r.get("holder").map_or(true, |h| *h == Value::Null)).count();
    let pending = st.recs("external_tasks").filter(|(_, r)| r.get("status").and_then(Value::as_str) == Some("pending")).count();
    let ticks = st.tick.max(1);
    Value::map([
        ("tick", st.tick.into()),
        ("rejected_commands", rejected.into()),
        ("failed_actions", failed.into()),
        ("deferred_work", (st.deferred.len() as i64).into()),
        ("resource_totals", Value::Map(totals.into_iter().map(|(k, v)| (k, Value::Int(v))).collect())),
        ("active_entities", (st.entities.len() as i64).into()),
        ("active_individuals", (active as i64).into()),
        ("relationships", (st.relationships.len() as i64).into()),
        ("office_vacancies", (vacancies as i64).into()),
        ("pending_tasks", (pending as i64).into()),
        ("events", (w.events().len() as i64).into()),
        ("events_per_tick", (w.events().len() as i64 / ticks).into()),
    ])
}
