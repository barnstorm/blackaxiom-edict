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
    for a in st.accounts.iter() {
        for l in &a.lines {
            if let Some(q) = l.balance {
                *totals.entry(st.name(l.resource).to_string()).or_insert(0) += q;
            }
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
        ("resource_totals", Value::Map(totals.into_iter().map(|(k, v)| (k.into(), Value::Int(v))).collect())),
        ("active_entities", (st.entities.len() as i64).into()),
        ("active_individuals", (active as i64).into()),
        ("relationships", (st.relationships.len() as i64).into()),
        // The second relationship store (spec 11.1): the stored values of defined dimensions between two
        // individuals, kept apart from the edges (README, "Relationship stores: the present boundary").
        ("relationship_dimensions", (st.recs("relationship_dimensions").count() as i64).into()),
        ("scheduled_actions", (st.recs("scheduled_actions").filter(|(_, r)| r.get("status").and_then(Value::as_str) == Some("running")).count() as i64).into()),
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
    /// The report as a content template words it; empty for the engine's built-in reports.
    pub title: String,
    pub body: String,
    /// Who could tell of it: the event's recorded witnesses, when it was a witnessed event.
    pub sources: Vec<String>,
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
            ("title", self.title.as_str().into()),
            ("body", self.body.as_str().into()),
            ("sources", Value::List(self.sources.iter().map(|s| s.as_str().into()).collect())),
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
            title: String::new(),
            body: String::new(),
            sources: Vec::new(),
        });
    }
    reports
}

fn fill_template(template: &str, ev: &nexus::Event, place: Option<&str>) -> String {
    let mut out = template
        .replace("{actor}", ev.actor_id.as_deref().unwrap_or("someone"))
        .replace("{subject}", ev.subject_ids.first().map_or("", String::as_str))
        .replace("{place}", place.unwrap_or("somewhere"))
        .replace("{tick}", &ev.tick.to_string());
    for (k, v) in ev.payload.as_map().into_iter().flatten() {
        let text = match v {
            Value::Str(s) => s.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        out = out.replace(&format!("{{{k}}}"), &text);
    }
    out
}

/// The news in the events after `after_seq` that `observer` may read, worded by the content's report templates
/// (spec 25). An observer that is an individual gets only what it witnessed or was otherwise permitted to read,
/// so the same call answers "what happened" for the host and "what does this person know of" for a witness.
pub fn content_reports(w: &World, after_seq: u64, observer: &nexus::Observer) -> Vec<Report> {
    let defs = &w.content().reports;
    if defs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for ev in w.events().iter().filter(|e| e.sequence > after_seq && crate::world::event_readable(e, observer)) {
        for d in defs.iter().filter(|d| d.event_type == ev.event_type && d.where_fields.iter().all(|(k, v)| ev.payload.get(k) == Some(v))) {
            let place = ev.payload.get("place").or_else(|| ev.payload.get("witnessed_at")).and_then(Value::as_str).map(str::to_string);
            let sources = ev.payload.get("witnesses").and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            out.push(Report {
                template_id: d.id.clone(),
                event_ids: vec![ev.event_id.clone()],
                participants: ev.subject_ids.clone(),
                tick: ev.tick,
                severity: d.severity.clone(),
                params: ev.payload.clone(),
                title: fill_template(&d.title, ev, place.as_deref()),
                body: fill_template(&d.body, ev, place.as_deref()),
                sources,
                place,
            });
        }
    }
    out
}
