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

/// Diagnostic trace of an autonomous decision (spec 27). Never stored in authoritative State.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionTrace {
    pub tick: nexus::Tick,
    pub actor_id: String,
    pub intent_id: String,
    pub action_id: String,
    pub priority: i64,
    pub outcome: String,
    pub reason: String,
}

impl DecisionTrace {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("tick", self.tick.into()),
            ("actor_id", self.actor_id.as_str().into()),
            ("intent_id", self.intent_id.as_str().into()),
            ("action_id", self.action_id.as_str().into()),
            ("priority", self.priority.into()),
            ("outcome", self.outcome.as_str().into()),
            ("reason", self.reason.as_str().into()),
        ])
    }
}

/// Diagnostic trace of one rule evaluation (which rule was considered for which triggering event, and what
/// happened). Recorded only while `WorldConfig::diagnostics_enabled` is set. Never stored in authoritative State.
///
/// `outcome` is one of `fired`, `condition_false`, `failed`, `skipped_limit`, `skipped_cooldown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleTrace {
    pub tick: nexus::Tick,
    pub rule_id: String,
    pub trigger_event_id: String,
    pub trigger_type: String,
    pub outcome: String,
    pub message: String,
    /// Events committed by the rule's effects (empty unless `outcome == "fired"`).
    pub event_ids: Vec<String>,
}

impl RuleTrace {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("tick", self.tick.into()),
            ("rule_id", self.rule_id.as_str().into()),
            ("trigger_event_id", self.trigger_event_id.as_str().into()),
            ("trigger_type", self.trigger_type.as_str().into()),
            ("outcome", self.outcome.as_str().into()),
            ("message", self.message.as_str().into()),
            ("event_ids", Value::List(self.event_ids.iter().map(|s| s.as_str().into()).collect())),
        ])
    }
}

/// Structured development report derived from committed events (spec 25). Read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub template_id: String,
    pub event_ids: Vec<String>,
    pub participants: Vec<String>,
    pub place: Option<String>,
    pub tick: nexus::Tick,
    pub severity: String,
    pub params: Value,
}

impl Report {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("template_id", self.template_id.as_str().into()),
            ("event_ids", Value::List(self.event_ids.iter().map(|s| s.as_str().into()).collect())),
            ("participants", Value::List(self.participants.iter().map(|s| s.as_str().into()).collect())),
            ("place", self.place.as_deref().map_or(Value::Null, Value::from)),
            ("tick", self.tick.into()),
            ("severity", self.severity.as_str().into()),
            ("params", self.params.clone()),
        ])
    }
}

/// Generates structured reports from committed events after `after_seq` without mutating world state.
pub fn generate_reports(w: &World, after_seq: u64) -> Vec<Report> {
    let mut reports = Vec::new();
    for ev in w.events().iter().filter(|e| e.sequence > after_seq) {
        let (template_id, severity) = match ev.event_type.as_str() {
            "office.vacated" => ("report:office_vacated", "warning"),
            "office.filled" => ("report:office_filled", "info"),
            "commitment.expired" => ("report:commitment_expired", "warning"),
            "commitment.fulfilled" => ("report:commitment_fulfilled", "info"),
            "individual.deactivated" => ("report:individual_deactivated", "warning"),
            "diagnostic.reactions_deferred" => ("report:reactions_deferred", "warning"),
            "example:delivery_report" => ("report:delivery_completed", "info"),
            _ => continue,
        };
        let place = ev.payload.get("place").and_then(Value::as_str).map(str::to_string);
        reports.push(Report {
            template_id: template_id.into(),
            event_ids: vec![ev.event_id.clone()],
            participants: ev.subject_ids.clone(),
            place,
            tick: ev.tick,
            severity: severity.into(),
            params: ev.payload.clone(),
        });
    }
    reports
}
