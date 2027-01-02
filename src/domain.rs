//! Domain commands: individuals, geography, institutions, commitments, knowledge and external tasks.
//! Every command validates completely before it mutates state.

use crate::ops::{apply as apply_op, Op, Pending};
use crate::state::{bad, unknown, State};
use nexus::{ErrorCode, NexusError, QualifiedId, Result, Value};
use std::collections::{BTreeMap, BTreeSet};



/// The entity type of the entity behind every individual.
pub const INDIVIDUAL_TYPE: &str = "individual";

/// The appointment procedure by which the engine itself fills a vacancy: the first eligible candidate in
/// identifier order (the fixed-order default of AGENTS.md rule 3, decision D5). Any other procedure is put to the
/// host or a decision provider as a question (see `fill_vacancies`).
pub const PROCEDURE_AUTOMATIC: &str = "automatic";
/// The kind of the external task that carries an appointment question (spec 10.5 External, spec 19).
pub const APPOINTMENT_TASK_KIND: &str = "office_appointment";
/// The kind of the external task that carries an institution's question under its `external` procedure (spec 10.5, 19).
pub const INSTITUTION_DECISION_TASK_KIND: &str = "institution_decision";

/// Who made a change, as a change's event records in its `reason` (spec 11.2 step 6, 12.2): a host command,
/// an actor's intent, a rule reacting to an event, a module, or periodic decay.
pub const REASON_COMMAND: &str = "command";
pub const REASON_INTENT: &str = "intent";
pub const REASON_RULE: &str = "rule";
pub const REASON_MODULE: &str = "module";
pub const REASON_DECAY: &str = "decay";

/// Observer policies that let one holder read its own beliefs begin with this; the rest is the holder.
pub const BELIEF_POLICY_PREFIX: &str = "belief:";

/// The observer policy under which only `holder` reads an event about its own belief.
pub fn belief_policy(holder: &str) -> String {
    format!("{BELIEF_POLICY_PREFIX}{holder}")
}

/// Commands that mutate in several steps and so need rollback support on failure.
pub const MULTI_STEP: &[&str] = &[
    "core:deactivate_individual",
    "core:archive_individual",
    "core:settle_commitment",
    "core:institution_decide",
    "core:relocate_individual",
    "core:appoint",
    "core:create_external_task",
    "core:cancel_external_task",
    "core:resolve_external_task",
];

pub fn is_command(t: &str) -> bool {
    crate::schema::SOCIETY_COMMANDS.iter().any(|c| c.command == t)
}

fn precondition(m: String) -> NexusError {
    NexusError::new(ErrorCode::PreconditionFailed, m)
}

fn transition_err(m: String) -> NexusError {
    NexusError::new(ErrorCode::InvalidTransition, m)
}

fn duplicate(m: String) -> NexusError {
    NexusError::new(ErrorCode::DuplicateConflict, m)
}

fn ev(t: &str, subjects: Vec<String>, payload: Value) -> Pending {
    Pending { event_type: t.into(), subjects, payload, visibility: PUBLIC.into() }
}

/// The observer policy every observer holds: NEXUS's name (`nexus::provider::PUBLIC_POLICY`).
const PUBLIC: &str = nexus::provider::PUBLIC_POLICY;

/// The observer policy of a fact record or a fact definition (Addendum 01 E8): the one it names, else public. A
/// fact's own policy is the one its assertion named, else that of the fact it corrects, else its definition's.
pub fn fact_visibility(record: &Value) -> &str {
    record.get("visibility").and_then(Value::as_str).unwrap_or(PUBLIC)
}

/// Whether `observer` may read a fact record: it holds the fact's policy (NEXUS 8, the one rule of scoped reads).
pub fn fact_readable(fact: &Value, observer: &nexus::Observer) -> bool {
    observer.may_read(fact_visibility(fact))
}

fn s_of(p: &Value, k: &str) -> Result<String> {
    match p.get(k) {
        Some(Value::Str(s)) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(bad(&format!("parameter {k:?} must be a non-empty string"))),
    }
}

fn s_opt(p: &Value, k: &str) -> Result<Option<String>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) if !s.is_empty() => Ok(Some(s.to_string())),
        _ => Err(bad(&format!("parameter {k:?} must be a non-empty string"))),
    }
}

fn i_opt(p: &Value, k: &str) -> Result<Option<i64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(i)) => Ok(Some(*i)),
        _ => Err(bad(&format!("parameter {k:?} must be an integer"))),
    }
}

fn i_req(p: &Value, k: &str) -> Result<i64> {
    i_opt(p, k)?.ok_or_else(|| bad(&format!("parameter {k:?} is required")))
}

fn str_list(p: &Value, k: &str) -> Result<Vec<String>> {
    match p.get(k) {
        None => Ok(Vec::new()),
        Some(Value::List(l)) => l.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad(&format!("{k} must hold strings")))).collect(),
        _ => Err(bad(&format!("parameter {k:?} must be a list"))),
    }
}

fn map_opt(p: &Value, k: &str) -> Result<BTreeMap<nexus::Text, Value>> {
    match p.get(k) {
        None => Ok(BTreeMap::new()),
        Some(Value::Map(m)) => Ok(m.clone().into_inner()),
        _ => Err(bad(&format!("parameter {k:?} must be an object"))),
    }
}

/// What one belief put committed (spec 13.2): the record's id, whose and what it is about, the value, the confidence
/// after the sources' combination, and the sources.
#[derive(Clone, Debug)]
pub struct CommittedBelief {
    pub id: String,
    pub holder: String,
    pub fact: Option<String>,
    pub subject: String,
    pub predicate: String,
    pub value: Value,
    pub confidence: i64,
    pub sources: Vec<Value>,
}

/// The committed record's content, so that a projection is written from the event (ANIMUS addendum A11).
fn committed_belief_value(c: &CommittedBelief) -> Value {
    let mut payload = vec![
        ("id", c.id.as_str().into()),
        ("holder", c.holder.as_str().into()),
        ("subject", c.subject.as_str().into()),
        ("predicate", c.predicate.as_str().into()),
        ("value", c.value.clone()),
        ("confidence", c.confidence.into()),
        ("sources", Value::List(c.sources.clone())),
    ];
    if let Some(f) = &c.fact {
        payload.push(("fact", f.as_str().into()));
    }
    Value::map(payload)
}

/// Records one belief of `holder` from `p` (a fact or a proposition, a confidence, a mode, a source and a channel):
/// what `core:set_belief` does for one and `core:set_beliefs` does for each of a batch. Repeated delivery from one
/// source is not corroboration (spec 13.3); `mode: revise` sets the confidence outright; the default combines it
/// with what the holder already believes. What the holder believes is the latest thing it observed; the confidence
/// is the sources'.
fn record_belief(s: &mut State, holder: &str, p: &Value) -> Result<CommittedBelief> {
    active_individual(s, holder)?;
    let conf = i_req(p, "confidence")?;
    let source = s_opt(p, "source")?.unwrap_or_else(|| "self".into());
    let channel = s_opt(p, "channel")?.unwrap_or_else(|| "direct".into());
    let (id, fact, subject, predicate, value) = match (s_opt(p, "fact")?, p.get("proposition")) {
        (Some(fact), _) => {
            let f = need(s, "facts", &fact)?;
            let text = |k: &str| f.get(k).and_then(Value::as_str).map(str::to_string).unwrap_or_default();
            (format!("belief:{holder}:{fact}"), Some(fact.clone()), text("subject"), text("predicate"), f.get("value").cloned().unwrap_or(Value::Null))
        }
        (None, Some(Value::Map(m))) => {
            let word = |k: &str| m.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| bad(&format!("a proposition names its {k}")));
            (format!("belief:{holder}:{}:{}", word("subject")?, word("predicate")?), None, word("subject")?, word("predicate")?, m.get("value").cloned().ok_or_else(|| bad("a proposition says its value"))?)
        }
        _ => return Err(bad("name a fact or a proposition")),
    };
    let (new, committed_sources) = if let Some(b) = s.rec("beliefs", &id) {
        let mut sources: Vec<Value> = b.get("sources").and_then(Value::as_list).unwrap_or(&[]).to_vec();
        let old = b.get("confidence").and_then(Value::as_int).unwrap_or(0);
        let known_source = sources.iter().any(|x| x.as_str() == Some(&source));
        let new = if s_opt(p, "mode")?.as_deref() == Some("revise") {
            conf
        } else if known_source {
            old.max(conf)
        } else {
            sources.push(source.as_str().into());
            clamp(old + (1000 - old) * conf / 1000, 0, 1000)
        };
        let committed_sources = sources.clone();
        s.update("beliefs", &id, vec![("value", value.clone()), ("confidence", new.into()), ("sources", Value::List(sources)), ("last_channel", channel.as_str().into())]);
        (new, committed_sources)
    } else {
        let mut fields = vec![
            ("holder", holder.into()),
            ("subject", subject.as_str().into()),
            ("predicate", predicate.as_str().into()),
            ("value", value.clone()),
            ("confidence", conf.into()),
            ("sources", Value::List(vec![source.as_str().into()])),
            ("last_channel", channel.as_str().into()),
        ];
        if let Some(f) = &fact {
            fields.push(("fact", f.as_str().into()));
        }
        s.put_new("beliefs", &id, "belief", fields);
        (conf, vec![source.as_str().into()])
    };
    Ok(CommittedBelief { id, holder: holder.to_string(), fact, subject, predicate, value, confidence: new, sources: committed_sources })
}

/// The shape of one belief put (`core:set_belief`, or an entry of `core:set_beliefs`): a fact or a proposition
/// that names its subject, predicate and value, a confidence within 0..1000, and a mode that is corroborate or revise.
fn check_belief_params(p: &Value) -> Result<()> {
    let c = i_req(p, "confidence")?;
    if !(0..=1000).contains(&c) {
        return Err(bad("confidence must be within 0..1000"));
    }
    if !matches!(s_opt(p, "mode")?.as_deref(), None | Some("corroborate") | Some("revise")) {
        return Err(bad("mode must be corroborate or revise"));
    }
    match (p.get("fact"), p.get("proposition")) {
        (Some(_), Some(_)) => return Err(bad("name a fact or a proposition, not both")),
        (None, None) => return Err(bad("name a fact or a proposition")),
        (Some(_), None) => {}
        (None, Some(Value::Map(m))) => {
            for k in ["subject", "predicate"] {
                if m.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).is_none() {
                    return Err(bad(&format!("a proposition names its {k}")));
                }
            }
            if !m.contains_key("value") {
                return Err(bad("a proposition says its value"));
            }
        }
        (None, Some(_)) => return Err(bad("proposition must be an object")),
    }
    Ok(())
}

/// Shape validation shared by `validate` and `apply`.
pub fn check(cmd: &str, p: &Value) -> Result<()> {
    if !matches!(p, Value::Map(_)) {
        return Err(bad("parameters must be an object"));
    }
    let req: &[&str] = match cmd {
        "core:create_individual" => &["display_name"],
        "core:set_availability" => &["individual", "status"],
        "core:relocate_individual" => &["individual", "place"],
        "core:deactivate_individual" | "core:archive_individual" => &["individual"],
        "core:create_place" => &["name"],
        "core:set_place" => &["place"],
        "core:link_places" | "core:set_place_link" | "core:unlink_places" => &["from", "to"],
        "core:create_institution" => &["name"],
        "core:add_member" | "core:remove_member" => &["institution", "individual"],
        "core:create_office" => &["institution", "title"],
        "core:appoint" => &["office", "individual"],
        "core:vacate_office" => &["office"],
        "core:grant_authority" => &["subject", "action", "effect"],
        "core:revoke_authority" => &["grant"],
        "core:institution_decide" => &["institution", "proposal"],
        "core:create_commitment" => &["debtor", "creditor", "resource"],
        "core:transition_commitment" => &["commitment", "to"],
        "core:settle_commitment" => &["commitment", "from_account", "to_account"],
        "core:define_fact" => &["predicate"],
        "core:assert_fact" => &["subject", "predicate"],
        "core:update_fact" => &["fact"],
        "core:set_belief" => &["holder"],
        "core:set_beliefs" => &["holder"],
        "core:create_channel" => &["id"],
        "core:transmit_information" => &["channel", "sender", "recipient", "fact"],
        "core:define_dimension" => &["name"],
        "core:set_dimension" => &["from", "to", "dimension"],
        "core:set_goal" => &["individual", "name"],
        "core:register_decision_provider" | "core:revoke_decision_provider" => &["scope", "provider"],
        "core:create_external_task" => &["kind"],
        "core:accept_external_task" | "core:cancel_external_task" => &["task"],
        "core:resolve_external_task" => &["task", "idempotency_key"],
        "core:cancel_scheduled_action" => &["id"],
        "core:place_hold" => &["entity", "holder"],
        "core:release_hold" => &["hold", "holder"],
        "core:offer_work" => &["place", "action"],
        "core:set_offer" => &["offer"],
        "core:take_offer" | "core:leave_offer" => &["offer", "individual"],
        _ => return Err(bad(&format!("unknown command type {cmd:?}"))),
    };
    for k in req {
        s_of(p, k)?;
    }
    match cmd {
        "core:create_commitment" => {
            if i_req(p, "quantity")? <= 0 {
                return Err(bad("quantity must be positive"));
            }
            check_reservations(p)?;
        }
        "core:set_belief" => check_belief_params(p)?,
        "core:set_beliefs" => {
            let list = p.get("beliefs").and_then(Value::as_list).filter(|l| !l.is_empty()).ok_or_else(|| bad("a batch of beliefs is a non-empty list"))?;
            for entry in list {
                check_belief_params(entry)?;
            }
        }
        "core:set_dimension" => {
            i_req(p, "value")?;
        }
        "core:set_goal" => {
            // Only the two statuses an authority writes: completed and expired are the world's own verdicts (spec 14.1).
            if !matches!(s_opt(p, "status")?.as_deref(), None | Some("active") | Some("cancelled")) {
                return Err(bad("status must be active or cancelled"));
            }
        }
        "core:register_decision_provider" | "core:revoke_decision_provider" => {
            let scope = s_of(p, "scope")?;
            if scope.contains(nexus::provider::LEASE_SCOPE_SEP) {
                return Err(bad(&format!("scope must not contain '{}'", nexus::provider::LEASE_SCOPE_SEP)));
            }
            match p.get("operations") {
                None | Some(Value::Null) => {}
                Some(Value::List(list)) if !list.is_empty() => {
                    for entry in list {
                        let op = entry.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("operations must be a non-empty list of operation names"))?;
                        nexus::LeaseManager::scoped_key(&scope, op)?;
                    }
                }
                Some(_) => return Err(bad("operations must be a non-empty list of operation names")),
            }
        }
        "core:define_fact" => {
            if !matches!(s_opt(p, "cardinality")?.as_deref(), None | Some("one") | Some("many")) {
                return Err(bad("cardinality must be one or many"));
            }
            if !matches!(s_opt(p, "kind")?.as_deref(), None | Some("current") | Some("historical")) {
                return Err(bad("kind must be current or historical"));
            }
            s_opt(p, "visibility")?;
        }
        "core:assert_fact" => {
            if !matches!(s_opt(p, "kind")?.as_deref(), None | Some("current") | Some("historical")) {
                return Err(bad("kind must be current or historical"));
            }
            s_opt(p, "visibility")?;
            if let (Some(a), Some(b)) = (i_opt(p, "valid_from")?, i_opt(p, "valid_until")?) {
                if b < a {
                    return Err(bad("valid_until must not be before valid_from"));
                }
            }
        }
        // Spec 10.4: a grant identifies its grantor (the issuer, unless named) and its revocation conditions.
        "core:grant_authority" => {
            s_opt(p, "grantor")?;
            str_list(p, "revocation_conditions")?;
        }
        "core:revoke_authority" => {
            s_opt(p, "revoker")?;
        }
        // Spec 10.5 External and spec 19: an institutional question is a task with a deadline and a late-result policy.
        "core:institution_decide" => {
            check_late_results(p)?;
            check_future_tick(p, "expires_tick")?;
            if let Some(v) = p.get("votes") {
                let votes = v.as_map().ok_or_else(|| bad("votes must be an object of individual: yes | no | abstain"))?;
                for (who, vote) in votes {
                    if who.is_empty() {
                        return Err(bad("a vote is keyed by an individual"));
                    }
                    if !matches!(vote.as_str(), Some("yes" | "no" | "abstain")) {
                        return Err(bad("a vote is yes, no or abstain"));
                    }
                }
            }
        }
        "core:create_office" => {
            if i_opt(p, "appointment_expires_ticks")?.map_or(false, |n| n <= 0) {
                return Err(bad("appointment_expires_ticks must be positive"));
            }
        }
        "core:create_external_task" => {
            check_late_results(p)?;
            check_future_tick(p, "expires_tick")?;
            check_permitted_result(p)?;
            str_list(p, "participants")?;
            s_opt(p, "action_id")?;
            check_reservations(p)?;
        }
        _ => {}
    }
    Ok(())
}

/// `late_results` is absent, `reject` (the default) or `accept` (spec 19.1: "Late results shall follow the configured expiry policy").
fn check_late_results(p: &Value) -> Result<()> {
    match s_opt(p, "late_results")?.as_deref() {
        None | Some("reject") | Some("accept") => Ok(()),
        Some(_) => Err(bad("late_results must be reject or accept")),
    }
}

fn check_future_tick(p: &Value, key: &str) -> Result<()> {
    if i_opt(p, key)?.map_or(false, |t| t <= 0) {
        return Err(bad(&format!("{key} must be a positive tick")));
    }
    Ok(())
}

/// `permitted_result` names the fields a result may carry and each one's type: `string`, `integer`, `bool` or `value`.
fn check_permitted_result(p: &Value) -> Result<()> {
    match p.get("permitted_result") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Map(m)) => {
            for (field, kind) in m {
                if field.is_empty() || !matches!(kind.as_str(), Some("string" | "integer" | "bool" | "value")) {
                    return Err(bad("permitted_result maps each result field to string, integer, bool or value"));
                }
            }
            Ok(())
        }
        Some(_) => Err(bad("permitted_result must be an object of field: type")),
    }
}

/// A result against a task's `permitted_result`: every permitted field present with its type, and no other.
fn result_permitted(permitted: &Value, result: &Value) -> Result<()> {
    let Value::Map(m) = permitted else { return Ok(()) };
    let fields = result.as_map().ok_or_else(|| bad("the result must be an object"))?;
    for (field, kind) in m {
        let value = fields.get(field).ok_or_else(|| bad(&format!("the result lacks {field}")))?;
        let ok = match kind.as_str() {
            Some("string") => value.as_str().is_some(),
            Some("integer") => value.as_int().is_some(),
            Some("bool") => value.as_bool().is_some(),
            _ => !matches!(value, Value::Null),
        };
        if !ok {
            return Err(bad(&format!("the result's {field} is not a {kind:?}")));
        }
    }
    if let Some(extra) = fields.keys().find(|f| !m.contains_key(*f)) {
        return Err(bad(&format!("the result carries {extra}, which is not permitted")));
    }
    Ok(())
}

/// `reservations` is absent or a non-empty list of `{account, resource, quantity}` with a positive quantity.
fn check_reservations(p: &Value) -> Result<()> {
    match p.get("reservations") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::List(l)) if !l.is_empty() => {
            for r in l {
                s_of(r, "account")?;
                s_of(r, "resource")?;
                if i_req(r, "quantity")? <= 0 {
                    return Err(bad("reservation quantity must be positive"));
                }
            }
            Ok(())
        }
        Some(_) => Err(bad("reservations must be a non-empty list of account, resource and quantity")),
    }
}

/// Reserves each `{account, resource, quantity}` of `p.reservations` and returns the events with the stored list.
fn reserve_list(s: &mut State, resources: &BTreeSet<String>, p: &Value) -> Result<(Vec<Pending>, Value)> {
    let mut out = Vec::new();
    let mut stored = Vec::new();
    if let Some(Value::List(list)) = p.get("reservations") {
        for r in list {
            let (account, resource) = (s_of(r, "account")?, s_of(r, "resource")?);
            let quantity = i_req(r, "quantity")?;
            out.extend(apply_op(s, resources, &Op::Reserve { account: account.clone(), resource: resource.clone(), quantity })?);
            stored.push(Value::map([("account", account.as_str().into()), ("resource", resource.as_str().into()), ("quantity", quantity.into())]));
        }
    }
    Ok((out, Value::List(stored)))
}

/// Releases the reservations a record stored (`reservations`), as far as the account still holds them.
fn release_stored(s: &mut State, resources: &BTreeSet<String>, reservations: &Value) -> Result<Vec<Pending>> {
    let list: Vec<(String, String, i64)> = reservations
        .as_list()
        .map(|l| {
            l.iter()
                .filter_map(|r| {
                    let a = r.get("account")?.as_str()?.to_string();
                    let res = r.get("resource")?.as_str()?.to_string();
                    let q = r.get("quantity")?.as_int()?;
                    Some((a, res, q))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for (account, resource, quantity) in list {
        if s.account(&account).map_or(false, |a| a.active && s.label(&resource).map_or(0, |r| a.reserved(r)) >= quantity) {
            out.extend(apply_op(s, resources, &Op::Release { account, resource, quantity })?);
        }
    }
    Ok(out)
}

fn need<'a>(s: &'a State, coll: &str, id: &str) -> Result<&'a Value> {
    s.rec(coll, id).ok_or_else(|| unknown(id))
}

fn field_str<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn new_id(s: &mut State, kind: &str, coll: &str, given: Option<String>) -> Result<String> {
    match given {
        Some(id) => {
            QualifiedId::parse(&id)?;
            if s.rec(coll, &id).is_some() || (coll == "individuals" && s.entity(&id).is_some()) {
                return Err(duplicate(format!("{id} already exists")));
            }
            Ok(id)
        }
        None => Ok(s.alloc_id(kind)),
    }
}

fn active_individual(s: &State, id: &str) -> Result<()> {
    let r = need(s, "individuals", id)?;
    match field_str(r, "status") {
        "inactive" | "archived" => Err(transition_err(format!("{id} is {}", field_str(r, "status")))),
        _ => Ok(()),
    }
}

fn place_load(s: &State, place: &str) -> i64 {
    s.recs_saying("individuals", "place_id", place).into_iter().filter(|(_, v)| field_str(v, "status") != "archived").count() as i64
}

/// Slots taken in an offer.
fn offer_taken(s: &State, offer: &str) -> i64 {
    s.recs_saying("offer_slots", "offer", offer).len() as i64
}

fn offer_event(s: &State, t: &str, offer: &str, extra: Vec<(&'static str, Value)>) -> Pending {
    let o = s.rec("offers", offer).cloned().unwrap_or(Value::Null);
    let capacity = o.get("capacity").and_then(Value::as_int).unwrap_or(0);
    let remaining = (capacity - offer_taken(s, offer)).max(0);
    let open = o.get("open").and_then(Value::as_bool).unwrap_or(false);
    let place = field_str(&o, "place").to_string();
    let mut payload = vec![
        ("offer", offer.into()),
        ("place", place.as_str().into()),
        ("action", field_str(&o, "action").into()),
        ("capacity", capacity.into()),
        ("remaining", remaining.into()),
        ("available", (open && remaining > 0).into()),
    ];
    payload.extend(extra);
    ev(t, vec![offer.to_string(), place], Value::map(payload))
}

/// Frees every slot `individual` holds, or only those at places other than `keep_place`.
fn release_slots(s: &mut State, individual: &str, keep_place: Option<&str>, reason: &str) -> Vec<Pending> {
    let held: Vec<(String, String)> = s
        .recs_saying("offer_slots", "individual", individual)
        .into_iter()
        .map(|(k, r)| (k.to_string(), field_str(r, "offer").to_string()))
        .filter(|(_, offer)| keep_place.map_or(true, |p| s.rec("offers", offer).map_or(true, |o| field_str(o, "place") != p)))
        .collect();
    let mut out = Vec::new();
    for (slot, offer) in held {
        if s.has_collection("offer_slots") {
            s.collection_mut("offer_slots").remove(&slot);
        }
        out.push(offer_event(s, "offer.left", &offer, vec![("individual", individual.into()), ("reason", reason.into())]));
    }
    out
}

/// Work a place offers must be taken before it is done: if any offer exists for `action`, the actor must hold a
/// slot in one of them (ANIMUS 14.3: reserve a limited-capacity opportunity before execution).
pub fn require_offer_slot(s: &State, action: &str, actor: &str) -> Result<()> {
    let holds_one = s.recs_saying("offer_slots", "individual", actor).into_iter().any(|(_, slot)| s.rec("offers", field_str(slot, "offer")).is_some_and(|o| field_str(o, "action") == action));
    if !holds_one && !s.recs_saying("offers", "action", action).is_empty() {
        return Err(precondition(format!("{actor} has not taken a place that offers {action}")));
    }
    Ok(())
}

/// Whether a hold record is in force at the state's tick.
fn hold_active(s: &State, h: &Value) -> bool {
    field_str(h, "status") == "active" && h.get("until").and_then(Value::as_int).map_or(true, |u| s.tick < u)
}

/// Refuses `operation` (a core command or a content action id) if any of `targets` is under a hold that names
/// it (OMEN 11.2: the provider's own reservation of a world entity). A hold binds everyone, its holder included;
/// the holder releases it first.
pub fn refuse_if_held<'a>(s: &State, operation: &str, targets: impl IntoIterator<Item = &'a str>) -> Result<()> {
    if s.table(crate::table::holds::T).is_empty() {
        return Ok(());
    }
    for t in targets {
        for (id, h) in s.recs("holds") {
            if field_str(h, "entity") != t || !hold_active(s, h) {
                continue;
            }
            let refused = h.get("refuses").and_then(Value::as_list).map_or(false, |l| l.iter().any(|x| x.as_str() == Some(operation) || x.as_str() == Some("*")));
            if refused {
                let until = h.get("until").and_then(Value::as_int).map_or("until it is released".to_string(), |u| format!("until tick {u}"));
                let reason = field_str(h, "reason");
                let why = if reason.is_empty() { String::new() } else { format!(" ({reason})") };
                return Err(precondition(format!("{t} is held by {}{why} {until}: {operation} is refused [{id}]", field_str(h, "holder"))));
            }
        }
    }
    Ok(())
}

/// Text values a command names, top level and inside lists: the things it could act on.
fn named_targets(p: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    for v in p.as_map().into_iter().flat_map(|m| m.values()) {
        match v {
            Value::Str(x) => out.push(x.as_str()),
            Value::List(l) => out.extend(l.iter().filter_map(Value::as_str)),
            _ => {}
        }
    }
    out
}

/// Refuses a content action or command whose parameters name a held entity.
pub fn refuse_params_if_held(s: &State, operation: &str, params: &Value) -> Result<()> {
    refuse_if_held(s, operation, named_targets(params))
}

/// Who witnesses an event (spec: event visibility from presence), and where. The place is the payload's `place`,
/// else a subject that is a place, else where the actor or a subject individual is (or, if it left in this same
/// transaction, where it left from: `departed`). The witnesses are the active individuals at that place, and the
/// actor and the subject individuals themselves.
pub fn witnesses(s: &State, actor: Option<&str>, subjects: &[String], payload: &Value, departed: &BTreeMap<String, String>) -> (Option<String>, BTreeSet<String>) {
    let is_place = |p: &str| s.rec("places", p).is_some();
    let involved: Vec<&str> = actor.into_iter().chain(subjects.iter().map(String::as_str)).filter(|i| s.rec("individuals", i).is_some()).collect();
    let place = payload
        .get("place")
        .and_then(Value::as_str)
        .filter(|p| is_place(p))
        .map(str::to_string)
        .or_else(|| subjects.iter().find(|x| is_place(x)).cloned())
        .or_else(|| {
            involved.iter().find_map(|i| {
                let here = s.rec("individuals", i).map(|r| field_str(r, "place_id")).filter(|p| !p.is_empty()).map(str::to_string);
                here.or_else(|| departed.get(*i).cloned())
            })
        });
    let mut out: BTreeSet<String> = involved.iter().map(|i| i.to_string()).collect();
    if let Some(pl) = &place {
        out.extend(s.recs_saying("individuals", "place_id", pl).into_iter().filter(|(_, r)| field_str(r, "status") == "active").map(|(k, _)| k.to_string()));
    }
    (place, out)
}

fn check_capacity(s: &State, place: &str, excluding: Option<&str>) -> Result<()> {
    let p = need(s, "places", place)?;
    if let Some(cap) = p.get("capacity").and_then(Value::as_int) {
        let load = place_load(s, place) - i64::from(excluding.map_or(false, |i| s.rec("individuals", i).map_or(false, |v| field_str(v, "place_id") == place)));
        if load >= cap {
            return Err(precondition(format!("{place} is at capacity {cap}")));
        }
    }
    Ok(())
}

/// Parent chain of a place, nearest first.
fn ancestors(s: &State, place: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = s.rec("places", place).and_then(|p| p.get("parent")).and_then(Value::as_str).map(str::to_string);
    while let Some(c) = cur {
        if out.contains(&c) {
            break;
        }
        cur = s.rec("places", &c).and_then(|p| p.get("parent")).and_then(Value::as_str).map(str::to_string);
        out.push(c);
    }
    out
}

/// Least-cost route over directed place links. Ties break by lexicographically smaller path.
pub fn route(s: &State, from: &str, to: &str) -> Option<(i64, Vec<String>)> {
    let mut best: BTreeMap<&str, (i64, Vec<&str>)> = BTreeMap::from([(from, (0, vec![from]))]);
    let mut open: BTreeSet<(i64, Vec<&str>)> = BTreeSet::from([(0, vec![from])]);
    while let Some((cost, path)) = open.pop_first() {
        let node = *path.last().expect("a path begins somewhere");
        if best.get(node).map_or(false, |b| (b.0, &b.1) != (cost, &path)) {
            continue;
        }
        if node == to {
            return Some((cost, path.into_iter().map(str::to_string).collect()));
        }
        for (_, link) in s.recs_saying("place_links", "from", node) {
            let next = field_str(link, "to");
            let mut np = Vec::with_capacity(path.len() + 1);
            np.extend_from_slice(&path);
            np.push(next);
            let cand = (cost + link.get("cost").and_then(Value::as_int).unwrap_or(1), np);
            if best.get(next).map_or(true, |b| cand < *b) {
                open.insert(cand.clone());
                best.insert(next, cand);
            }
        }
    }
    None
}

/// The charter's policy-combination rule (spec 10.4: "Use deny-overrides as the default policy-combination rule.
/// Permit an alternative explicit rule in the charter"): `deny_overrides`, the default, or `allow_overrides`.
pub const ALLOW_OVERRIDES: &str = "allow_overrides";

/// Effective authority (spec 10.4): permission is resolved from valid grants to the individual, its institutions
/// and its offices. A grant with a scope authorises only a request in that scope. Revoked grants and grants
/// outside their validity period are ignored. Deny overrides allow, unless the subject's charter declares
/// `allow_overrides`.
pub fn authorised(s: &State, individual: &str, action: &str) -> bool {
    authorised_in(s, individual, action, None)
}

/// [`authorised`] for a request made in `scope`.
pub fn authorised_in(s: &State, individual: &str, action: &str, scope: Option<&str>) -> bool {
    let (allowed, denied) = resolve(s, individual, action, scope);
    allowed && !denied
}

/// Whether an effective `deny` grant blocks `individual` from `action` (a request in `scope`).
pub fn explicitly_denied_in(s: &State, individual: &str, action: &str, scope: Option<&str>) -> bool {
    resolve(s, individual, action, scope).1
}

/// Returns true if an explicit active `deny` grant blocks `individual` from `action`.
pub fn explicitly_denied(s: &State, individual: &str, action: &str) -> bool {
    explicitly_denied_in(s, individual, action, None)
}

/// Whether any subject permits, and whether any subject denies, `action` for `individual` in `scope`.
fn resolve(s: &State, individual: &str, action: &str, scope: Option<&str>) -> (bool, bool) {
    // No grant, no answer to work out: nothing permits and nothing denies.
    if s.table(crate::table::authority_grants::T).is_empty() {
        return (false, false);
    }
    // The subjects are the individual, the institutions it is an active member of and the offices it holds: read
    // off the memberships' and the offices' indexes, not found by reading every membership and every office.
    let mut subjects: Vec<String> = vec![individual.to_string()];
    let mut declares_allow = false;
    let mut declares_deny = false;
    for (_, m) in s.recs_saying("memberships", "individual", individual) {
        if m.get("active").and_then(Value::as_bool).unwrap_or(false) {
            let institution = field_str(m, "institution").to_string();
            match s.rec("institutions", &institution).and_then(|i| i.get("charter")).and_then(|c| c.get("authority_combination")).and_then(Value::as_str) {
                Some(ALLOW_OVERRIDES) => declares_allow = true,
                Some(_) => declares_deny = true,
                None => {}
            }
            subjects.push(institution);
        }
    }
    subjects.extend(s.recs_saying("offices", "holder", individual).into_iter().map(|(id, _)| id.to_string()));
    // The combination rule is the default, deny-overrides, unless a charter of the individual's institutions
    // declares allow-overrides and none declares the default.
    let allow_overrides = declares_allow && !declares_deny;
    let tick = s.tick;
    let mut any_allowed = false;
    let mut any_denied = false;
    // The grants of each subject, off the grants' subject index.
    for (_, g) in subjects.iter().flat_map(|subject| s.recs_saying("authority_grants", "subject", subject)) {
        if g.get("revoked").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        if let Some(vf) = g.get("valid_from").and_then(Value::as_int) {
            if tick < vf {
                continue;
            }
        }
        if let Some(vu) = g.get("valid_until").and_then(Value::as_int) {
            if tick > vu {
                continue;
            }
        }
        let act = field_str(g, "action");
        let grant_scope = g.get("scope").and_then(Value::as_str).filter(|x| !x.is_empty() && *x != "*");
        let in_scope = grant_scope.map_or(true, |gs| Some(gs) == scope);
        if subjects.iter().any(|x| x == field_str(g, "subject")) && (act == action || act == "*") && in_scope {
            if field_str(g, "effect") == "deny" {
                any_denied = true;
            } else {
                any_allowed = true;
            }
        }
    }
    if allow_overrides {
        (any_allowed, !any_allowed && any_denied)
    } else {
        (any_allowed && !any_denied, any_denied)
    }
}

const COMMITMENT_NEXT: &[(&str, &[&str])] = &[
    ("proposed", &["accepted", "cancelled", "expired"]),
    ("accepted", &["fulfilled", "breached", "cancelled", "expired"]),
];

/// Whether a commitment in `status` may still transition (the states `expire` acts on).
pub fn open_commitment(status: &str) -> bool {
    status == "proposed" || status == "accepted"
}

fn clamp(v: i64, lo: i64, hi: i64) -> i64 {
    v.max(lo).min(hi)
}

/// Applies a domain command on behalf of `reason` (see the `REASON_*` constants): the events of the
/// changes it makes say who made them.
pub fn apply(
    s: &mut State,
    resources: &BTreeSet<String>,
    defs: &BTreeMap<String, crate::rules::ResourceDef>,
    cmd: &str,
    p: &Value,
    reason: &str,
) -> Result<Vec<Pending>> {
    s.dims_refresh();
    check(cmd, p)?;
    let tick = s.tick;
    if cmd != "core:place_hold" && cmd != "core:release_hold" {
        refuse_params_if_held(s, cmd, p)?;
    }
    match cmd {
        "core:offer_work" => {
            let (place, action) = (s_of(p, "place")?, s_of(p, "action")?);
            need(s, "places", &place)?;
            let capacity = i_opt(p, "capacity")?.unwrap_or(1);
            if capacity < 1 {
                return Err(bad("capacity must be at least 1"));
            }
            let id = new_id(s, "offer", "offers", s_opt(p, "id")?)?;
            s.put_new(
                "offers",
                &id,
                "offer",
                vec![
                    ("place", place.as_str().into()),
                    ("action", action.as_str().into()),
                    ("capacity", capacity.into()),
                    ("open", p.get("open").and_then(Value::as_bool).unwrap_or(true).into()),
                    ("tags", Value::List(str_list(p, "tags")?.into_iter().map(Value::from).collect())),
                ],
            );
            for key in ["resource", "access", "visibility"] {
                if let Some(value) = p.get(key) {
                    s.update("offers", &id, vec![(key, value.clone())]);
                }
            }
            let open = s.rec("offers", &id).and_then(|o| o.get("open")).and_then(Value::as_bool).unwrap_or(true);
            Ok(vec![offer_event(s, if open { "offer.opened" } else { "offer.closed" }, &id, vec![])])
        }
        "core:set_offer" => {
            let id = s_of(p, "offer")?;
            let o = need(s, "offers", &id)?.clone();
            let was_open = o.get("open").and_then(Value::as_bool).unwrap_or(false);
            let open = match p.get("open") {
                None | Some(Value::Null) => was_open,
                Some(Value::Bool(b)) => *b,
                _ => return Err(bad("open must be true or false")),
            };
            let capacity = i_opt(p, "capacity")?.unwrap_or_else(|| o.get("capacity").and_then(Value::as_int).unwrap_or(1));
            if capacity < 1 {
                return Err(bad("capacity must be at least 1"));
            }
            s.update("offers", &id, vec![("open", open.into()), ("capacity", capacity.into())]);
            // Closing stops new takers; those already working keep their slots until they leave.
            Ok(vec![offer_event(s, if open { "offer.opened" } else { "offer.closed" }, &id, vec![])])
        }
        "core:take_offer" => {
            let (id, ind) = (s_of(p, "offer")?, s_of(p, "individual")?);
            let o = need(s, "offers", &id)?.clone();
            active_individual(s, &ind)?;
            let slot = format!("slot:{id}:{ind}");
            if s.rec("offer_slots", &slot).is_some() {
                return Err(duplicate(format!("{ind} already holds a slot in {id}")));
            }
            if o.get("open").and_then(Value::as_bool) != Some(true) {
                return Err(precondition(format!("{id} is closed")));
            }
            let place = field_str(&o, "place").to_string();
            let here = field_str(need(s, "individuals", &ind)?, "place_id").to_string();
            if here != place && !ancestors(s, &here).contains(&place) {
                return Err(precondition(format!("{ind} is not at {place}")));
            }
            let capacity = o.get("capacity").and_then(Value::as_int).unwrap_or(0);
            if offer_taken(s, &id) >= capacity {
                return Err(precondition(format!("{id} is at capacity {capacity}")));
            }
            s.put_new("offer_slots", &slot, "offer_slot", vec![("offer", id.as_str().into()), ("individual", ind.as_str().into())]);
            Ok(vec![offer_event(s, "offer.taken", &id, vec![("individual", ind.as_str().into())])])
        }
        "core:leave_offer" => {
            let (id, ind) = (s_of(p, "offer")?, s_of(p, "individual")?);
            need(s, "offers", &id)?;
            let slot = format!("slot:{id}:{ind}");
            if s.rec("offer_slots", &slot).is_none() {
                return Err(precondition(format!("{ind} holds no slot in {id}")));
            }
            if s.has_collection("offer_slots") {
                s.collection_mut("offer_slots").remove(&slot);
            }
            let reason = s_opt(p, "reason")?.unwrap_or_else(|| "finished".into());
            Ok(vec![offer_event(s, "offer.left", &id, vec![("individual", ind.as_str().into()), ("reason", reason.as_str().into())])])
        }
        "core:place_hold" => {
            let (entity, holder) = (s_of(p, "entity")?, s_of(p, "holder")?);
            if s.entity(&entity).is_none() && !s.label(&entity).is_some_and(|l| s.collections().any(|t| t.contains(l))) {
                return Err(unknown(&entity));
            }
            let refuses = str_list(p, "refuses")?;
            if refuses.is_empty() {
                return Err(bad("refuses must name at least one operation, or \"*\""));
            }
            let until = i_opt(p, "until")?;
            if until.map_or(false, |u| u <= tick) {
                return Err(precondition(format!("until {} has passed", until.unwrap_or(0))));
            }
            let id = new_id(s, "hold", "holds", s_opt(p, "id")?)?;
            s.put_new(
                "holds",
                &id,
                "hold",
                vec![
                    ("entity", entity.as_str().into()),
                    ("holder", holder.as_str().into()),
                    ("refuses", Value::List(refuses.into_iter().map(Value::from).collect())),
                    ("until", until.map_or(Value::Null, Value::from)),
                    ("reason", s_opt(p, "reason")?.map_or(Value::Null, Value::from)),
                    ("status", "active".into()),
                ],
            );
            Ok(vec![ev("hold.placed", vec![id.clone(), entity.clone()], Value::map([("id", id.as_str().into()), ("entity", entity.as_str().into()), ("holder", holder.as_str().into())]))])
        }
        "core:release_hold" => {
            let (id, holder) = (s_of(p, "hold")?, s_of(p, "holder")?);
            let h = need(s, "holds", &id)?.clone();
            if field_str(&h, "status") != "active" {
                return Err(transition_err(format!("{id} is {}", field_str(&h, "status"))));
            }
            if field_str(&h, "holder") != holder {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{id} is held by {}, not {holder}", field_str(&h, "holder"))));
            }
            let entity = field_str(&h, "entity").to_string();
            s.update("holds", &id, vec![("status", "released".into())]);
            Ok(vec![ev("hold.released", vec![id.clone(), entity.clone()], Value::map([("id", id.as_str().into()), ("entity", entity.as_str().into())]))])
        }
        "core:create_individual" => {
            let id = new_id(s, "individual", "individuals", s_opt(p, "id")?)?;
            let place = s_opt(p, "place")?;
            if let Some(pl) = &place {
                check_capacity(s, pl, None)?;
            }
            let mut out = apply_op(s, resources, &Op::CreateEntity { id: Some(id.clone()), etype: INDIVIDUAL_TYPE.into(), attrs: BTreeMap::new() })?;
            s.put_new(
                "individuals",
                &id,
                "individual",
                vec![
                    ("display_name", s_of(p, "display_name")?.into()),
                    ("status", "active".into()),
                    ("place_id", place.clone().map_or(Value::Null, Value::from)),
                    ("capabilities", Value::List(str_list(p, "capabilities")?.into_iter().map(Value::from).collect())),
                    ("attributes", Value::Map(map_opt(p, "attributes")?.into())),
                    ("dispositions", Value::Map(map_opt(p, "dispositions")?.into())),
                    ("needs", Value::Map(map_opt(p, "needs")?.into())),
                    ("account_ids", Value::List(vec![])),
                    ("tags", Value::List(str_list(p, "tags")?.into_iter().map(Value::from).collect())),
                ],
            );
            out.push(ev("individual.created", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:set_availability" => {
            let id = s_of(p, "individual")?;
            active_individual(s, &id)?;
            let st = s_of(p, "status")?;
            if st != "active" && st != "unavailable" {
                return Err(bad("status must be active or unavailable"));
            }
            s.update("individuals", &id, vec![("status", st.as_str().into())]);
            Ok(vec![ev("individual.availability_changed", vec![id.clone()], Value::map([("id", id.as_str().into()), ("status", st.as_str().into())]))])
        }
        "core:relocate_individual" => {
            let id = s_of(p, "individual")?;
            let to = s_of(p, "place")?;
            active_individual(s, &id)?;
            check_capacity(s, &to, Some(&id))?;
            let from = field_str(need(s, "individuals", &id)?, "place_id").to_string();
            if !from.is_empty() && from != to {
                let legal = route(s, &from, &to).map_or(false, |(_, path)| path.len() == 2) || ancestors(s, &to).contains(&from) || ancestors(s, &from).contains(&to);
                if !legal && p.get("force").and_then(Value::as_bool) != Some(true) {
                    return Err(precondition(format!("{to} is not adjacent to {from}")));
                }
            }
            s.update("individuals", &id, vec![("place_id", to.as_str().into())]);
            let mut out = if from != to { release_slots(s, &id, Some(&to), "departed") } else { Vec::new() };
            out.push(ev("individual.departed", vec![id.clone(), from.clone()], Value::map([("individual", id.as_str().into()), ("place", from.as_str().into())])));
            out.push(ev("individual.arrived", vec![id.clone(), to.clone()], Value::map([("individual", id.as_str().into()), ("place", to.as_str().into())])));
            Ok(out)
        }
        "core:deactivate_individual" => {
            let id = s_of(p, "individual")?;
            active_individual(s, &id)?;
            let mut out = Vec::new();
            // 1 open commitments are cancelled
            let open: Vec<String> = s.recs("commitments").filter(|(_, c)| open_commitment(field_str(c, "status")) && (field_str(c, "debtor") == id || field_str(c, "creditor") == id)).map(|(k, _)| k.to_string()).collect();
            for c in open {
                let held = need(s, "commitments", &c)?.get("reservations").cloned().unwrap_or(Value::Null);
                out.extend(release_stored(s, resources, &held)?);
                s.update("commitments", &c, vec![("status", "cancelled".into())]);
                out.push(ev("commitment.cancelled", vec![c.clone(), id.clone()], Value::map([("id", c.as_str().into()), ("reason", "deactivation".into())])));
            }
            // 2 pending and accepted external tasks naming the individual are cancelled, their reservations released
            // (spec 8.2 step 4: "Release resource reservations that are no longer valid")
            let tasks: Vec<String> = s.recs("external_tasks").filter(|(_, t)| matches!(field_str(t, "status"), "pending" | "accepted") && field_str(t, "subject") == id).map(|(k, _)| k.to_string()).collect();
            for t in tasks {
                let held = need(s, "external_tasks", &t)?.get("reservations").cloned().unwrap_or(Value::Null);
                out.extend(release_stored(s, resources, &held)?);
                s.update("external_tasks", &t, vec![("status", "cancelled".into())]);
                out.push(ev("task.cancelled", vec![t.clone()], Value::map([("id", t.as_str().into())])));
            }
            // 3 offices are vacated
            let offices: Vec<String> = s.recs("offices").filter(|(_, o)| field_str(o, "holder") == id).map(|(k, _)| k.to_string()).collect();
            for o in offices {
                out.extend(vacate(s, &o, "deactivation")?);
            }
            // 4 memberships end
            let ms: Vec<String> = s.recs("memberships").filter(|(_, m)| field_str(m, "individual") == id && m.get("active").and_then(Value::as_bool).unwrap_or(false)).map(|(k, _)| k.to_string()).collect();
            for m in ms {
                s.update("memberships", &m, vec![("active", false.into())]);
                out.push(ev("membership.ended", vec![m.clone(), id.clone()], Value::map([("id", m.as_str().into()), ("reason", "deactivation".into())])));
            }
            out.extend(release_slots(s, &id, None, "deactivation"));
            // 5 beliefs remain history; 6 departure from the place
            let place = field_str(need(s, "individuals", &id)?, "place_id").to_string();
            if !place.is_empty() {
                out.push(ev("individual.departed", vec![id.clone(), place.clone()], Value::map([("individual", id.as_str().into()), ("place", place.as_str().into())])));
            }
            // 7 status
            s.update("individuals", &id, vec![("status", "inactive".into()), ("place_id", Value::Null)]);
            out.push(ev("individual.deactivated", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:archive_individual" => {
            let id = s_of(p, "individual")?;
            let r = need(s, "individuals", &id)?.clone();
            let mut out = Vec::new();
            if field_str(&r, "status") != "inactive" {
                if p.get("deactivate").and_then(Value::as_bool) == Some(true) {
                    out.extend(apply(s, resources, defs, "core:deactivate_individual", &Value::map([("individual", id.as_str().into())]), reason)?);
                } else {
                    return Err(transition_err(format!("{id} must be inactive before it is archived")));
                }
            }
            out.extend(crate::ops::apply_with_defs(s, resources, defs, &Op::ArchiveEntity { entity: id.clone(), transfer_to: s_opt(p, "transfer_to")? })?);
            s.update("individuals", &id, vec![("status", "archived".into())]);
            out.push(ev("individual.archived", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:create_place" => {
            let id = new_id(s, "place", "places", s_opt(p, "id")?)?;
            let parent = s_opt(p, "parent")?;
            if let Some(par) = &parent {
                need(s, "places", par)?;
            }
            s.put_new(
                "places",
                &id,
                "place",
                vec![
                    ("name", s_of(p, "name")?.into()),
                    ("parent", parent.map_or(Value::Null, Value::from)),
                    ("capacity", i_opt(p, "capacity")?.map_or(Value::Null, Value::from)),
                    ("policies", Value::Map(map_opt(p, "policies")?.into())),
                ],
            );
            for key in ["conditions", "visibility", "place_type", "tags", "affordances", "hazards"] {
                if let Some(value) = p.get(key) {
                    s.update("places", &id, vec![(key, value.clone())]);
                }
            }
            Ok(vec![ev("place.created", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:link_places" => {
            let (from, to) = (s_of(p, "from")?, s_of(p, "to")?);
            need(s, "places", &from)?;
            need(s, "places", &to)?;
            if from == to {
                return Err(precondition("a place cannot link to itself".into()));
            }
            let cost = i_opt(p, "cost")?.unwrap_or(1);
            if cost < 0 {
                return Err(bad("cost must not be negative"));
            }
            let bidir = p.get("bidirectional").and_then(Value::as_bool).unwrap_or(false);
            let mut out = Vec::new();
            for (a, b) in if bidir { vec![(from.clone(), to.clone()), (to.clone(), from.clone())] } else { vec![(from.clone(), to.clone())] } {
                let id = format!("link:{a}>{b}");
                if s.rec("place_links", &id).is_some() {
                    return Err(duplicate(format!("{id} already exists")));
                }
                s.put_new("place_links", &id, "place_link", vec![("from", a.as_str().into()), ("to", b.as_str().into()), ("cost", cost.into())]);
                for key in ["available", "access", "visibility", "distance", "duration", "risk"] {
                    if let Some(value) = p.get(key) {
                        s.update("place_links", &id, vec![(key, value.clone())]);
                    }
                }
                out.push(ev("place.linked", vec![a.clone(), b.clone()], Value::map([("from", a.as_str().into()), ("to", b.as_str().into()), ("cost", cost.into())])));
            }
            Ok(out)
        }
        "core:set_place" => {
            let id = s_of(p, "place")?;
            need(s, "places", &id)?;
            let mut changed = false;
            for key in ["capacity", "policies", "conditions", "visibility", "place_type", "tags", "affordances", "hazards"] {
                if let Some(value) = p.get(key) {
                    s.update("places", &id, vec![(key, value.clone())]);
                    changed = true;
                }
            }
            if !changed {
                return Err(bad("no place fields to update"));
            }
            Ok(vec![ev("place.changed", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:set_place_link" => {
            let (from, to) = (s_of(p, "from")?, s_of(p, "to")?);
            let id = format!("link:{from}>{to}");
            need(s, "place_links", &id)?;
            let mut changed = false;
            for key in ["cost", "available", "access", "visibility", "distance", "duration", "risk"] {
                if let Some(value) = p.get(key) {
                    if key == "cost" && value.as_int().map_or(true, |cost| cost < 0) {
                        return Err(bad("cost must not be negative"));
                    }
                    s.update("place_links", &id, vec![(key, value.clone())]);
                    changed = true;
                }
            }
            if !changed {
                return Err(bad("no place link fields to update"));
            }
            Ok(vec![ev("place.link_changed", vec![from, to], Value::map([("id", id.as_str().into())]))])
        }
        "core:unlink_places" => {
            let (from, to) = (s_of(p, "from")?, s_of(p, "to")?);
            let bidirectional = p.get("bidirectional").and_then(Value::as_bool).unwrap_or(false);
            let pairs = if bidirectional { vec![(from.clone(), to.clone()), (to.clone(), from.clone())] } else { vec![(from.clone(), to.clone())] };
            for (a, b) in &pairs {
                need(s, "place_links", &format!("link:{a}>{b}"))?;
            }
            let mut out = Vec::new();
            for (a, b) in pairs {
                let id = format!("link:{a}>{b}");
                s.collection_mut("place_links").remove(&id);
                out.push(ev("place.unlinked", vec![a, b], Value::map([("id", id.as_str().into())])));
            }
            Ok(out)
        }
        "core:create_institution" => {
            let id = new_id(s, "institution", "institutions", s_opt(p, "id")?)?;
            if let Some(rule) = map_opt(p, "charter")?.get("authority_combination") {
                if !matches!(rule.as_str(), Some("deny_overrides" | ALLOW_OVERRIDES)) {
                    return Err(bad("charter authority_combination is deny_overrides or allow_overrides"));
                }
            }
            s.put_new("institutions", &id, "institution", vec![("name", s_of(p, "name")?.into()), ("charter", Value::Map(map_opt(p, "charter")?.into()))]);
            Ok(vec![ev("institution.created", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:add_member" => {
            let (inst, ind) = (s_of(p, "institution")?, s_of(p, "individual")?);
            need(s, "institutions", &inst)?;
            active_individual(s, &ind)?;
            let id = format!("membership:{inst}:{ind}");
            if s.rec("memberships", &id).and_then(|m| m.get("active")).and_then(Value::as_bool) == Some(true) {
                return Err(duplicate(format!("{ind} is already a member of {inst}")));
            }
            let weight = i_opt(p, "weight")?.unwrap_or(1);
            if weight <= 0 {
                return Err(bad("weight must be positive"));
            }
            if s.rec("memberships", &id).is_some() {
                s.update("memberships", &id, vec![("active", true.into()), ("weight", weight.into())]);
            } else {
                s.put_new("memberships", &id, "membership", vec![("institution", inst.as_str().into()), ("individual", ind.as_str().into()), ("weight", weight.into()), ("active", true.into())]);
            }
            Ok(vec![ev("membership.started", vec![inst.clone(), ind.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:remove_member" => {
            let (inst, ind) = (s_of(p, "institution")?, s_of(p, "individual")?);
            let id = format!("membership:{inst}:{ind}");
            if s.rec("memberships", &id).and_then(|m| m.get("active")).and_then(Value::as_bool) != Some(true) {
                return Err(precondition(format!("{ind} is not a member of {inst}")));
            }
            let mut out = Vec::new();
            let offices: Vec<String> = s.recs("offices").filter(|(_, o)| field_str(o, "institution") == inst && field_str(o, "holder") == ind).map(|(k, _)| k.to_string()).collect();
            for o in offices {
                out.extend(vacate(s, &o, "membership_ended")?);
            }
            s.update("memberships", &id, vec![("active", false.into())]);
            out.push(ev("membership.ended", vec![inst.clone(), ind.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:create_office" => {
            let inst = s_of(p, "institution")?;
            need(s, "institutions", &inst)?;
            let id = new_id(s, "office", "offices", s_opt(p, "id")?)?;
            let req_caps = Value::List(str_list(p, "required_capabilities")?.into_iter().map(Value::from).collect());
            let auto_appoint = p.get("auto_appoint").and_then(Value::as_bool).unwrap_or(false);
            // Spec 10.3: the office's appointment procedure; else the institution's (spec 10.1: a charter defines
            // appointment rules); else `automatic` for the `auto_appoint` shorthand; else none, and only a
            // command fills it.
            let charter = need(s, "institutions", &inst)?.get("charter").cloned().unwrap_or(Value::Null);
            let procedure = s_opt(p, "appointment_procedure")?
                .or_else(|| charter.get("appointment_procedure").and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_string))
                .or_else(|| auto_appoint.then(|| PROCEDURE_AUTOMATIC.to_string()));
            s.put_new(
                "offices",
                &id,
                "office",
                vec![
                    ("institution", inst.as_str().into()),
                    ("title", s_of(p, "title")?.into()),
                    ("holder", Value::Null),
                    ("required_capabilities", req_caps),
                    ("auto_appoint", auto_appoint.into()),
                    ("appointment_procedure", procedure.map_or(Value::Null, Value::from)),
                    ("appointment_expires_ticks", i_opt(p, "appointment_expires_ticks")?.map_or(Value::Null, Value::from)),
                    ("vacant_since", tick.into()),
                ],
            );
            Ok(vec![ev("office.created", vec![id.clone(), inst], Value::map([("id", id.as_str().into())]))])
        }
        "core:appoint" => {
            let (office, ind) = (s_of(p, "office")?, s_of(p, "individual")?);
            // The event the command names as its cause (spec 10.3: the event that authorised the appointment).
            let mut out = close_questions(s, &office);
            out.extend(appoint(s, &office, &ind, s_opt(p, "cause_event_id")?.as_deref())?);
            Ok(out)
        }
        "core:vacate_office" => {
            let office = s_of(p, "office")?;
            need(s, "offices", &office)?;
            vacate(s, &office, "explicit")
        }
        "core:grant_authority" => {
            let (subject, action, effect) = (s_of(p, "subject")?, s_of(p, "action")?, s_of(p, "effect")?);
            if effect != "allow" && effect != "deny" {
                return Err(bad("effect must be allow or deny"));
            }
            if s.rec("individuals", &subject).is_none() && s.rec("institutions", &subject).is_none() && s.rec("offices", &subject).is_none() {
                return Err(unknown(&subject));
            }
            // A grant names its grantor: the one the command names (an individual, institution or office of the
            // world, checked where it is admitted), else its issuer; a rule or module effect records the rule or
            // module that made it (the reason the transaction manager passes).
            let grantor = s_opt(p, "grantor")?.unwrap_or_else(|| reason.to_string());
            let revocation_conditions = Value::List(str_list(p, "revocation_conditions")?.into_iter().map(Value::from).collect());
            let id = new_id(s, "grant", "authority_grants", s_opt(p, "id")?)?;
            let scope = s_opt(p, "scope")?.map_or(Value::Null, Value::from);
            let valid_from = i_opt(p, "valid_from")?.map_or(Value::Null, Value::from);
            let valid_until = i_opt(p, "valid_until")?.map_or(Value::Null, Value::from);
            s.put_new(
                "authority_grants",
                &id,
                "authority_grant",
                vec![
                    ("subject", subject.as_str().into()),
                    ("action", action.as_str().into()),
                    ("effect", effect.as_str().into()),
                    ("scope", scope),
                    ("valid_from", valid_from),
                    ("valid_until", valid_until),
                    ("grantor", grantor.as_str().into()),
                    ("revocation_conditions", revocation_conditions),
                    ("revoked", false.into()),
                ],
            );
            Ok(vec![ev("authority.granted", vec![subject.clone()], Value::map([("id", id.as_str().into()), ("effect", effect.as_str().into()), ("grantor", grantor.as_str().into())]))])
        }
        "core:revoke_authority" => {
            let id = s_of(p, "grant")?;
            let g = need(s, "authority_grants", &id)?.clone();
            if g.get("revoked").and_then(Value::as_bool).unwrap_or(false) {
                return Err(transition_err(format!("grant {id} is already revoked")));
            }
            let subject = field_str(&g, "subject").to_string();
            let grantor = field_str(&g, "grantor").to_string();
            // Spec 10.4: a named revoker must be the grantor; unnamed, the host revokes.
            let revoker = s_opt(p, "revoker")?;
            if revoker.as_deref().map_or(false, |r| r != grantor) {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("grant {id} was given by {grantor}; a revoker who is not the grantor may not revoke it")));
            }
            s.update("authority_grants", &id, vec![("revoked", true.into())]);
            Ok(vec![ev("authority.revoked", vec![id.clone(), subject], Value::map([("id", id.as_str().into()), ("grantor", grantor.as_str().into()), ("revoker", revoker.map_or(Value::Null, |r| r.as_str().into()))]))])
        }
        "core:institution_decide" => decide(s, p),
        "core:create_commitment" => {
            let (debtor, creditor, resource) = (s_of(p, "debtor")?, s_of(p, "creditor")?, s_of(p, "resource")?);
            active_individual(s, &debtor)?;
            active_individual(s, &creditor)?;
            if debtor == creditor {
                return Err(precondition("debtor and creditor must differ".into()));
            }
            if !resources.contains(&resource) {
                return Err(unknown(&resource));
            }
            let id = new_id(s, "commitment", "commitments", s_opt(p, "id")?)?;
            // Spec 12.3: a commitment may hold reservations; they are released when a terminal state occurs.
            let (mut out, reservations) = reserve_list(s, resources, p)?;
            s.put_new(
                "commitments",
                &id,
                "commitment",
                vec![
                    ("debtor", debtor.as_str().into()),
                    ("creditor", creditor.as_str().into()),
                    ("resource", resource.as_str().into()),
                    ("quantity", i_req(p, "quantity")?.into()),
                    ("due_tick", i_opt(p, "due_tick")?.map_or(Value::Null, Value::from)),
                    ("reservations", reservations),
                    ("status", "proposed".into()),
                ],
            );
            out.push(ev("commitment.proposed", vec![id.clone(), debtor, creditor], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:transition_commitment" => {
            let (id, to) = (s_of(p, "commitment")?, s_of(p, "to")?);
            let from = field_str(need(s, "commitments", &id)?, "status").to_string();
            let ok = COMMITMENT_NEXT.iter().any(|(f, ts)| *f == from && ts.contains(&to.as_str()));
            if !ok {
                return Err(transition_err(format!("commitment {id} cannot move from {from} to {to}")));
            }
            if to == "fulfilled" {
                return Err(precondition("use settle_commitment to fulfil a commitment".into()));
            }
            // Spec 12.3: reservations end with a terminal state; an accepted commitment still holds its claim.
            let mut out = Vec::new();
            if !open_commitment(&to) {
                let held = need(s, "commitments", &id)?.get("reservations").cloned().unwrap_or(Value::Null);
                out = release_stored(s, resources, &held)?;
            }
            s.update("commitments", &id, vec![("status", to.as_str().into())]);
            out.push(ev(&format!("commitment.{to}"), vec![id.clone()], Value::map([("id", id.as_str().into()), ("from", from.as_str().into())])));
            Ok(out)
        }
        "core:settle_commitment" => {
            let id = s_of(p, "commitment")?;
            let c = need(s, "commitments", &id)?.clone();
            if field_str(&c, "status") != "accepted" {
                return Err(transition_err(format!("commitment {id} is {}", field_str(&c, "status"))));
            }
            let (fa, ta) = (s_of(p, "from_account")?, s_of(p, "to_account")?);
            let owner = |a: &str| s.account(a).map(|x| s.name(x.owner)).ok_or_else(|| unknown(a));
            if &*owner(&fa)? != field_str(&c, "debtor") || &*owner(&ta)? != field_str(&c, "creditor") {
                return Err(precondition("accounts must belong to the debtor and creditor".into()));
            }
            // §12.2–3: only this commitment's holds on the paying line fund the transfer.
            // Its other holds and any excess end with fulfillment, in the same transaction.
            let resource = field_str(&c, "resource");
            let reservations = c.get("reservations").unwrap_or(&Value::Null);
            let held = reservations.as_list().unwrap_or_default().iter()
                .filter(|r| field_str(r, "account") == fa && field_str(r, "resource") == resource)
                .try_fold(0i64, |sum, r| sum.checked_add(i_req(r, "quantity")?).ok_or_else(|| precondition("reservation overflow".into())))?;
            let transfer = crate::ops::apply_transfer_leg(s, resources, defs, &fa, &ta, resource, i_req(&c, "quantity")?, held)?;
            let mut out = vec![transfer];
            out.extend(release_stored(s, resources, reservations)?);
            s.update("commitments", &id, vec![("status", "fulfilled".into())]);
            out.push(ev("commitment.fulfilled", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:define_fact" => {
            // Spec 13.1: a fact definition states its cardinality and whether it records current or historical state.
            let predicate = s_of(p, "predicate")?;
            let id = format!("fact_definition:{predicate}");
            if s.rec("fact_definitions", &id).is_some() {
                return Err(duplicate(format!("{id} already exists")));
            }
            let cardinality = s_opt(p, "cardinality")?.unwrap_or_else(|| "many".into());
            let kind = s_opt(p, "kind")?.unwrap_or_else(|| "current".into());
            let mut fields = vec![("predicate", predicate.as_str().into()), ("cardinality", cardinality.as_str().into()), ("kind", kind.as_str().into())];
            // Who may read the facts of this predicate (Addendum 01 E8). Left out when everyone may.
            if let Some(v) = s_opt(p, "visibility")?.filter(|v| v != PUBLIC) {
                fields.push(("visibility", v.as_str().into()));
            }
            s.put_new("fact_definitions", &id, "fact_definition", fields);
            Ok(vec![ev("fact.defined", vec![id.clone()], Value::map([("id", id.as_str().into()), ("predicate", predicate.as_str().into())]))])
        }
        "core:assert_fact" => {
            let (subject, predicate) = (s_of(p, "subject")?, s_of(p, "predicate")?);
            let def = s.rec("fact_definitions", &format!("fact_definition:{predicate}")).cloned();
            let def_kind = def.as_ref().map(|d| field_str(d, "kind").to_string());
            let kind = match (s_opt(p, "kind")?, def_kind) {
                (Some(k), Some(d)) if k != d => return Err(precondition(format!("{predicate} facts are {d}, not {k}"))),
                (Some(k), _) => k,
                (None, Some(d)) => d,
                (None, None) => "current".into(),
            };
            let corrects = s_opt(p, "corrects")?;
            if let Some(c) = &corrects {
                let old = need(s, "facts", c)?;
                if field_str(old, "subject") != subject || field_str(old, "predicate") != predicate {
                    return Err(precondition(format!("{c} is not a fact about {subject} {predicate}")));
                }
            }
            // A current fact with cardinality one has one live value per subject; a correction replaces it.
            if kind == "current" && def.as_ref().map(|d| field_str(d, "cardinality")) == Some("one") {
                let live = s.recs("facts").find(|(fid, f)| {
                    field_str(f, "subject") == subject
                        && field_str(f, "predicate") == predicate
                        && field_str(f, "kind") != "historical"
                        && f.get("superseded_by").map_or(true, |x| matches!(x, Value::Null))
                        && corrects.as_deref() != Some(*fid)
                });
                if let Some((fid, _)) = live {
                    return Err(duplicate(format!("{subject} already has a current {predicate} fact ({fid}); update it instead")));
                }
            }
            // Who may read the fact (Addendum 01 E8): the policy the assertion names, else that of the fact it
            // corrects, else its definition's, else everyone. Kept on the record only when it is not everyone.
            let visibility = match s_opt(p, "visibility")? {
                Some(v) => v,
                None => corrects
                    .as_deref()
                    .and_then(|c| s.rec("facts", c))
                    .or(def.as_ref())
                    .map_or(PUBLIC, fact_visibility)
                    .to_string(),
            };
            let id = new_id(s, "fact", "facts", s_opt(p, "id")?)?;
            let opt_int = |k: &str| -> Result<Value> { Ok(i_opt(p, k)?.map_or(Value::Null, Value::from)) };
            let mut fields = vec![
                ("subject", subject.as_str().into()),
                ("predicate", predicate.as_str().into()),
                ("value", p.get("value").cloned().unwrap_or(Value::Unknown)),
                ("kind", kind.as_str().into()),
                ("valid_from", opt_int("valid_from")?),
                ("valid_until", opt_int("valid_until")?),
                ("source_event", s_opt(p, "source_event")?.map_or(Value::Null, Value::from)),
                ("corrects", corrects.as_deref().map_or(Value::Null, Value::from)),
                ("superseded_by", Value::Null),
                ("asserted_tick", tick.into()),
            ];
            if visibility != PUBLIC {
                fields.push(("visibility", visibility.as_str().into()));
            }
            s.put_new("facts", &id, "fact", fields);
            let seen_by = |mut e: Pending| {
                e.visibility = visibility.clone();
                e
            };
            let mut out = Vec::new();
            if let Some(c) = &corrects {
                // The corrected record stays as it was; only the link to its correction is added (spec 20).
                s.update("facts", c, vec![("superseded_by", id.as_str().into())]);
                out.push(seen_by(ev("fact.corrected", vec![c.clone(), id.clone()], Value::map([("fact", c.as_str().into()), ("correction", id.as_str().into())]))));
            }
            out.insert(0, seen_by(ev("fact.asserted", vec![id.clone()], Value::map([("id", id.as_str().into()), ("kind", kind.as_str().into())]))));
            Ok(out)
        }
        "core:update_fact" => {
            let id = s_of(p, "fact")?;
            if field_str(need(s, "facts", &id)?, "kind") == "historical" {
                return Err(transition_err(format!("{id} records historical state and cannot change; assert a correction that names it in corrects")));
            }
            let val = p.get("value").cloned().unwrap_or(Value::Unknown);
            let visibility = fact_visibility(need(s, "facts", &id)?).to_string();
            s.update("facts", &id, vec![("value", val.clone())]);
            Ok(vec![Pending { visibility, ..ev("fact.updated", vec![id.clone()], Value::map([("id", id.as_str().into()), ("value", val)])) }])
        }
        "core:create_channel" => {
            let id = new_id(s, "channel", "channels", s_opt(p, "id")?)?;
            let delay = i_opt(p, "delay")?.unwrap_or(1);
            if delay < 0 {
                return Err(bad("channel delay must be non-negative"));
            }
            let reliability = i_opt(p, "reliability")?.unwrap_or(1000);
            if !(0..=1000).contains(&reliability) {
                return Err(bad("channel reliability must be within 0..1000"));
            }
            let senders = Value::List(str_list(p, "senders")?.into_iter().map(Value::from).collect());
            let recipients = Value::List(str_list(p, "recipients")?.into_iter().map(Value::from).collect());
            s.put_new(
                "channels",
                &id,
                "channel",
                vec![("delay", delay.into()), ("reliability", reliability.into()), ("senders", senders), ("recipients", recipients)],
            );
            Ok(vec![ev("channel.created", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:transmit_information" => {
            let (ch_id, sender, recipient, fact) = (s_of(p, "channel")?, s_of(p, "sender")?, s_of(p, "recipient")?, s_of(p, "fact")?);
            let ch = need(s, "channels", &ch_id)?.clone();
            active_individual(s, &sender)?;
            active_individual(s, &recipient)?;
            let visibility = fact_visibility(need(s, "facts", &fact)?).to_string();
            let allowed_senders = ch.get("senders").and_then(Value::as_list).unwrap_or(&[]);
            if !allowed_senders.is_empty() && !allowed_senders.iter().any(|x| x.as_str() == Some(sender.as_str())) {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{sender} cannot send on {ch_id}")));
            }
            let allowed_recips = ch.get("recipients").and_then(Value::as_list).unwrap_or(&[]);
            if !allowed_recips.is_empty() && !allowed_recips.iter().any(|x| x.as_str() == Some(recipient.as_str())) {
                return Err(NexusError::new(ErrorCode::NotAuthorised, format!("{recipient} cannot receive on {ch_id}")));
            }
            let conf = i_opt(p, "confidence")?.unwrap_or(500);
            if !(0..=1000).contains(&conf) {
                return Err(bad("confidence must be within 0..1000"));
            }
            // Spec 13.3: a channel's reliability grades what arrives. Deterministic: the confidence delivered is the
            // confidence sent, scaled by the channel's reliability (0..=1000).
            let reliability = ch.get("reliability").and_then(Value::as_int).unwrap_or(1000).clamp(0, 1000);
            let conf = conf * reliability / 1000;
            let delay = ch.get("delay").and_then(Value::as_int).unwrap_or(1);
            let source = s_opt(p, "source")?.unwrap_or_else(|| sender.clone());
            let delivery_tick = tick + delay;
            let did = s.alloc_id("delivery");
            s.put_new(
                "pending_deliveries",
                &did,
                "information_delivery",
                vec![
                    ("channel", ch_id.as_str().into()),
                    ("sender", sender.as_str().into()),
                    ("recipient", recipient.as_str().into()),
                    ("fact", fact.as_str().into()),
                    ("source", source.as_str().into()),
                    ("confidence", conf.into()),
                    ("delivery_tick", delivery_tick.into()),
                    ("status", "pending".into()),
                ],
            );
            // The message names the fact: it is read by who may read the fact.
            Ok(vec![Pending {
                visibility,
                ..ev(
                    "information.transmitted",
                    vec![did.clone(), sender.clone(), recipient.clone()],
                    Value::map([
                        ("id", did.as_str().into()),
                        ("delivery_tick", delivery_tick.into()),
                        ("channel", ch_id.as_str().into()),
                        ("sender", sender.as_str().into()),
                        ("recipient", recipient.as_str().into()),
                        ("fact", fact.as_str().into()),
                    ]),
                )
            }])
        }
        "core:set_belief" => {
            // What the belief is about (spec 13.2: a proposition): a fact record, or what the holder asserts in its
            // own words, subject, predicate and value, which the world keeps without asserting any fact for it. The
            // latter is how an actor's belief reaches the world through the contract (NEXUS 7: persistent beliefs are
            // the world's, with authorised updates from agency).
            let c = record_belief(s, &s_of(p, "holder")?, p)?;
            let about = c.fact.clone().unwrap_or_else(|| c.subject.clone());
            Ok(vec![Pending { event_type: "belief.updated".into(), subjects: vec![c.holder.clone(), about], payload: committed_belief_value(&c), visibility: belief_policy(&c.holder) }])
        }
        "core:set_beliefs" => {
            // Several beliefs of one holder in one command (NEXUS 16: bulk, not a record at a time): an actor that
            // formed several beliefs in a tick puts them as one, and the world answers with one event. Each belief
            // is recorded exactly as the single command records it; one bad entry refuses the whole batch.
            let holder = s_of(p, "holder")?;
            active_individual(s, &holder)?;
            let list = p.get("beliefs").and_then(Value::as_list).filter(|l| !l.is_empty()).ok_or_else(|| bad("a batch of beliefs is a non-empty list"))?;
            let mut committed = Vec::with_capacity(list.len());
            for entry in list {
                committed.push(committed_belief_value(&record_belief(s, &holder, entry)?));
            }
            Ok(vec![Pending {
                event_type: "beliefs.updated".into(),
                subjects: vec![holder.clone()],
                payload: Value::map([("holder", holder.as_str().into()), ("beliefs", Value::List(committed))]),
                visibility: belief_policy(&holder),
            }])
        }
        "core:define_dimension" => {
            let name = s_of(p, "name")?;
            let (min, max) = (i_opt(p, "min")?.unwrap_or(-1000), i_opt(p, "max")?.unwrap_or(1000));
            let initial = i_opt(p, "initial")?.unwrap_or(0);
            if min > max || !(min..=max).contains(&initial) {
                return Err(bad("dimension bounds must satisfy min <= initial <= max"));
            }
            let id = format!("dimension:{name}");
            if s.rec("dimensions", &id).is_some() {
                return Err(duplicate(format!("{id} already exists")));
            }
            s.put_new("dimensions", &id, "dimension", vec![("name", name.as_str().into()), ("min", min.into()), ("max", max.into()), ("initial", initial.into()), ("decay", i_opt(p, "decay")?.unwrap_or(0).into())]);
            Ok(vec![ev("dimension.defined", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:set_dimension" => {
            let (from, to, dim) = (s_of(p, "from")?, s_of(p, "to")?, s_of(p, "dimension")?);
            let d = need(s, "dimensions", &format!("dimension:{dim}"))?;
            let (lo, hi) = (d.get("min").and_then(Value::as_int).unwrap_or(-1000), d.get("max").and_then(Value::as_int).unwrap_or(1000));
            active_individual(s, &from)?;
            active_individual(s, &to)?;
            // Spec 11.2 steps 5-6: clamp, then record the cause and the change actually applied. An absent edge
            // reads as the dimension's initial value; the edge is created only now that an input requires one.
            // The previous value comes from the dimension table (crate::dims): the row held, else the
            // definition's initial. The record id text is built once, for the record write below.
            let previous = s.dim_held(&from, &to, &dim).unwrap_or_else(|| d.get("initial").and_then(Value::as_int).unwrap_or(0));
            let value = clamp(i_req(p, "value")?, lo, hi);
            let id = id_of(&from, &to, &dim);
            if s.rec("relationship_dimensions", &id).is_some() {
                s.update("relationship_dimensions", &id, vec![("value", value.into())]);
            } else {
                s.put_new("relationship_dimensions", &id, "relationship_dimension", vec![("from", from.as_str().into()), ("to", to.as_str().into()), ("dimension", dim.as_str().into()), ("value", value.into())]);
            }
            Ok(vec![dimension_changed(&from, &to, &dim, previous, value, reason)])
        }
        "core:set_goal" => {
            // A goal is the world's record of what an individual pursues (spec 14.1); an actor's agency sets and
            // cancels it through this command (NEXUS 7: authorised updates), and the world completes or expires
            // what stays active. The event says whose and which, so a projection is written from it.
            let (ind, name) = (s_of(p, "individual")?, s_of(p, "name")?);
            active_individual(s, &ind)?;
            let id = format!("goal:{ind}:{name}");
            let payload = Value::map([("id", id.as_str().into()), ("individual", ind.as_str().into()), ("name", name.as_str().into())]);
            if s_opt(p, "status")?.as_deref() == Some("cancelled") {
                // Cancelling names a goal and ends it; it does not invent its terms.
                if s.rec("goals", &id).is_none() {
                    return Err(unknown(&id));
                }
                s.update("goals", &id, vec![("status", "cancelled".into())]);
                return Ok(vec![ev("goal.cancelled", vec![ind], payload)]);
            }
            let deadline = i_opt(p, "deadline_tick")?.map_or(Value::Null, Value::from);
            let priority = i_opt(p, "priority")?.unwrap_or(100);
            let fields = vec![
                ("individual", ind.as_str().into()),
                ("name", name.as_str().into()),
                ("weight", i_opt(p, "weight")?.unwrap_or(1000).into()),
                ("priority", priority.into()),
                ("deadline_tick", deadline),
                ("condition", p.get("condition").cloned().unwrap_or(Value::Null)),
                ("status", "active".into()),
            ];
            if s.rec("goals", &id).is_some() {
                s.update("goals", &id, fields);
            } else {
                s.put_new("goals", &id, "goal", fields);
            }
            Ok(vec![ev("goal.set", vec![ind], payload)])
        }
        "core:create_external_task" => {
            let id = new_id(s, "task", "external_tasks", s_opt(p, "id")?)?;
            let expires = i_opt(p, "expires_tick")?;
            if expires.map_or(false, |e| e <= tick) {
                return Err(precondition("expires_tick must be in the future".into()));
            }
            // Spec 19: a task carries its action, participants, permitted result schema, optional deadline and
            // reservations; spec 19.1: its late-result policy.
            for who in str_list(p, "participants")? {
                active_individual(s, &who)?;
            }
            let (mut out, stored_res) = reserve_list(s, resources, p)?;
            s.put_new(
                "external_tasks",
                &id,
                "external_task",
                vec![
                    ("kind", s_of(p, "kind")?.into()),
                    ("subject", s_opt(p, "subject")?.map_or(Value::Null, Value::from)),
                    ("request", p.get("request").cloned().unwrap_or(Value::Null)),
                    ("action_id", s_opt(p, "action_id")?.map_or(Value::Null, Value::from)),
                    ("participants", Value::List(str_list(p, "participants")?.into_iter().map(Value::from).collect())),
                    ("permitted_result", p.get("permitted_result").cloned().unwrap_or(Value::Null)),
                    ("late_results", s_opt(p, "late_results")?.map_or(Value::from("reject"), Value::from)),
                    ("reservations", stored_res),
                    ("status", "pending".into()),
                    ("expires_tick", expires.map_or(Value::Null, Value::from)),
                    ("resolution_key", Value::Null),
                ],
            );
            out.push(ev("task.created", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:cancel_scheduled_action" => {
            // Spec 14.2 cancellation and 15.4: the record ends and what it held is released; the action's
            // cancellation effects are applied with it by the world, which knows the action.
            let id = s_of(p, "id")?;
            let r = need(s, "scheduled_actions", &id)?.clone();
            if r.get("status").and_then(Value::as_str) != Some("running") {
                return Err(transition_err(format!("scheduled action {id} is {}", field_str(&r, "status"))));
            }
            let held = r.get("reservations").cloned().unwrap_or(Value::Null);
            let mut out = release_stored(s, resources, &held)?;
            s.update("scheduled_actions", &id, vec![("status", "cancelled".into()), ("remaining_work", 0.into()), ("end_tick", tick.into())]);
            out.push(ev("action.cancelled", vec![id.clone()], Value::map([("id", id.as_str().into()), ("action_id", r.get("action_id").cloned().unwrap_or(Value::Null))])));
            Ok(out)
        }
        "core:accept_external_task" => {
            let id = s_of(p, "task")?;
            let t = need(s, "external_tasks", &id)?;
            if field_str(t, "status") != "pending" {
                return Err(transition_err(format!("task {id} is {}", field_str(t, "status"))));
            }
            s.update("external_tasks", &id, vec![("status", "accepted".into())]);
            Ok(vec![ev("task.accepted", vec![id.clone()], Value::map([("id", id.as_str().into())]))])
        }
        "core:cancel_external_task" => {
            let id = s_of(p, "task")?;
            let t = need(s, "external_tasks", &id)?.clone();
            if !matches!(field_str(&t, "status"), "pending" | "accepted") {
                return Err(transition_err(format!("task {id} is {}", field_str(&t, "status"))));
            }
            let mut out = release_stored(s, resources, t.get("reservations").unwrap_or(&Value::Null))?;
            s.update("external_tasks", &id, vec![("status", "cancelled".into())]);
            out.push(ev("task.cancelled", vec![id.clone()], Value::map([("id", id.as_str().into())])));
            Ok(out)
        }
        "core:resolve_external_task" => {
            let (id, key) = (s_of(p, "task")?, s_of(p, "idempotency_key")?);
            let t = need(s, "external_tasks", &id)?.clone();
            let (kind, subject) = (field_str(&t, "kind").to_string(), field_str(&t, "subject").to_string());
            let accepts_late = field_str(&t, "late_results") == "accept";
            match field_str(&t, "status") {
                // Spec 19.1: the same result again is answered by its receipt; a different one is a conflict.
                "completed" => {
                    return if field_str(&t, "resolution_key") == key && t.get("result") == p.get("result") {
                        Ok(vec![])
                    } else {
                        Err(duplicate(format!("task {id} was already completed with another result")))
                    };
                }
                "pending" | "accepted" => {}
                "expired" if accepts_late => {}
                other => return Err(transition_err(format!("task {id} is {other}"))),
            }
            let result = p.get("result").cloned().unwrap_or(Value::Null);
            result_permitted(t.get("permitted_result").unwrap_or(&Value::Null), &result)?;
            let mut out = release_stored(s, resources, t.get("reservations").unwrap_or(&Value::Null))?;
            s.update("external_tasks", &id, vec![("status", "completed".into()), ("resolution_key", key.as_str().into()), ("result", result.clone())]);
            out.push(ev("task.resolved", vec![id.clone()], Value::map([("id", id.as_str().into()), ("result", result.clone())])));
            // Spec 19.1 step 6: the engine validates the result and applies the configured outcome. For an
            // appointment question (spec 10.3, 10.5) the outcome is the appointment of the individual named, who
            // must be a candidate now; a result naming nobody declines, and the office stays vacant. For an
            // institutional question (spec 10.5 External) the result names the outcome, recorded as the decision.
            if kind == APPOINTMENT_TASK_KIND {
                let office = subject.clone();
                if let Some(ind) = result.get("individual").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                    let cands = candidates(s, &office);
                    if !cands.iter().any(|c| c == ind) {
                        return Err(precondition(format!("{ind} is not a candidate for {office}")));
                    }
                    out.extend(appoint(s, &office, ind, s_opt(p, "cause_event_id")?.as_deref())?);
                }
            }
            if kind == INSTITUTION_DECISION_TASK_KIND {
                let outcome = result.get("outcome").and_then(Value::as_str).filter(|o| matches!(*o, "accepted" | "rejected")).ok_or_else(|| bad("the result of an institutional decision names its outcome: accepted or rejected"))?;
                let request = t.get("request").cloned().unwrap_or(Value::Null);
                out.push(ev(
                    "institution.decided",
                    vec![subject.clone()],
                    Value::map([
                        ("institution", subject.as_str().into()),
                        ("proposal", request.get("proposal").cloned().unwrap_or(Value::Null)),
                        ("procedure", request.get("procedure").cloned().unwrap_or(Value::Null)),
                        ("outcome", outcome.into()),
                    ]),
                ));
            }
            Ok(out)
        }
        other => Err(bad(&format!("unknown command type {other:?}"))),
    }
}

fn vacate(s: &mut State, office: &str, reason: &str) -> Result<Vec<Pending>> {
    let o = need(s, "offices", office)?;
    let holder = o.get("holder").and_then(Value::as_str).map(str::to_string);
    let appt = o.get("appointment").and_then(Value::as_str).map(str::to_string);
    let Some(holder) = holder else {
        return Err(precondition(format!("{office} is not held")));
    };
    if let Some(a) = appt {
        let tick = s.tick;
        s.update("appointments", &a, vec![("end_tick", tick.into())]);
    }
    let tick = s.tick;
    s.update("offices", office, vec![("holder", Value::Null), ("appointment", Value::Null), ("vacant_since", tick.into())]);
    Ok(vec![ev("office.vacated", vec![office.to_string(), holder.clone()], Value::map([("office", office.into()), ("former_holder", holder.as_str().into()), ("reason", reason.into())]))])
}

/// Appoints `ind` to a vacant `office` on account of `authorised_by` (an event id, or none), as
/// `core:appoint`, the fixed-order default and the answer to a question all do (spec 10.3). The appointment
/// records the office's `appointment_procedure` and the event that authorised it. (The office's own `appointment`
/// field is, as before, the id of its current appointment record.)
fn appoint(s: &mut State, office: &str, ind: &str, authorised_by: Option<&str>) -> Result<Vec<Pending>> {
    let o = need(s, "offices", office)?.clone();
    let inst = field_str(&o, "institution").to_string();
    if o.get("holder").map_or(false, |h| !matches!(h, Value::Null)) {
        return Err(precondition(format!("{office} is already held")));
    }
    active_individual(s, ind)?;
    if s.rec("memberships", &format!("membership:{inst}:{ind}")).and_then(|m| m.get("active")).and_then(Value::as_bool) != Some(true) {
        return Err(precondition(format!("{ind} is not a member of {inst}")));
    }
    // Spec 10.3: eligibility is the office's required capabilities; an appointment outside them is refused
    // whoever makes it (a command, the fixed-order default or the answer to a question).
    if !candidates(s, office).iter().any(|c| c == ind) {
        return Err(precondition(format!("{ind} does not hold the capabilities {office} requires")));
    }
    let tick = s.tick;
    let aid = s.alloc_id("appointment");
    let procedure = o.get("appointment_procedure").cloned().unwrap_or(Value::Null);
    s.put_new(
        "appointments",
        &aid,
        "appointment",
        vec![
            ("office", office.into()),
            ("individual", ind.into()),
            ("start_tick", tick.into()),
            ("end_tick", Value::Null),
            ("appointment_procedure", procedure.clone()),
            ("authorised_by", authorised_by.map_or(Value::Null, Value::from)),
        ],
    );
    s.update("offices", office, vec![("holder", ind.into()), ("appointment", aid.as_str().into())]);
    Ok(vec![ev("office.filled", vec![office.to_string(), ind.to_string()], Value::map([("office", office.into()), ("individual", ind.into()), ("appointment_procedure", procedure)]))])
}

/// Closes every appointment question still open for `office`: the office is being filled another way, in the
/// same transaction, whose `office.filled` event says how. A question holds no reservations, so there is
/// nothing to release.
fn close_questions(s: &mut State, office: &str) -> Vec<Pending> {
    let open: Vec<String> = s
        .recs_saying("external_tasks", "subject", office)
        .into_iter()
        .filter(|(_, t)| field_str(t, "kind") == APPOINTMENT_TASK_KIND && matches!(field_str(t, "status"), "pending" | "accepted"))
        .map(|(id, _)| id.to_string())
        .collect();
    let mut out = Vec::new();
    for id in open {
        s.update("external_tasks", &id, vec![("status", "cancelled".into())]);
        out.push(ev("task.cancelled", vec![id.clone()], Value::map([("id", id.as_str().into())])));
    }
    out
}

/// The individuals who may fill `office` now (spec 10.3: eligibility), in identifier order: active members of
/// the institution who hold its required capabilities. The fixed order is the order of the default.
pub fn candidates(s: &State, office: &str) -> Vec<String> {
    let Some(o) = s.rec("offices", office) else { return Vec::new() };
    let inst = field_str(o, "institution").to_string();
    let req_caps: Vec<&str> = o.get("required_capabilities").and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    // The institution's members, read off the memberships' institution index, not by asking every membership.
    let mut out: Vec<String> = s
        .recs_saying("memberships", "institution", &inst)
        .into_iter()
        .filter(|(_, m)| m.get("active").and_then(Value::as_bool).unwrap_or(false))
        .map(|(_, m)| field_str(m, "individual").to_string())
        .filter(|ind| {
            let Some(rec) = s.rec("individuals", ind) else { return false };
            if field_str(rec, "status") != "active" {
                return false;
            }
            let caps: Vec<&str> = rec.get("capabilities").and_then(Value::as_list).map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            req_caps.iter().all(|rc| caps.contains(rc))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether an appointment question has been put for `office` since its current vacancy began.
fn asked_since(s: &State, office: &str) -> bool {
    let since = s.rec("offices", office).and_then(|o| o.get("vacant_since")).and_then(Value::as_int).unwrap_or(0);
    // The office's tasks, read off the external tasks' subject index.
    s.recs_saying("external_tasks", "subject", office).into_iter().any(|(_, t)| {
        field_str(t, "kind") == APPOINTMENT_TASK_KIND && t.get("created_tick").and_then(Value::as_int).map_or(true, |c| c >= since)
    })
}

/// One vacancy's work at the decision phase: the events to commit and the events that caused them.
pub struct AppointmentWork {
    pub pend: Vec<Pending>,
    pub causes: Vec<String>,
}

/// Phase 6 (spec 10.3, 10.5): applies each vacant office's appointment procedure at the next eligible decision
/// phase. `cause_of` gives the event that made an office vacant, looked up only when an appointment or a
/// question is to be made; it authorises what follows.
/// The procedure `automatic` is the fixed-order default: the first candidate in identifier order. Any other
/// procedure is a message the host or a decision provider answers (AGENTS.md rule 3, decision D5): an external
/// task (spec 10.5 External) carrying the candidates in that order, put once per vacancy and answered with
/// `core:resolve_external_task`. Never is an individual created to fill a vacancy, and an office with no
/// candidate stays vacant (AT-11).
pub fn fill_vacancies(s: &mut State, cause_of: &dyn Fn(&str) -> Option<String>) -> Result<Vec<AppointmentWork>> {
    // The vacant offices with a procedure, read off the offices' holder index (the rows that say no holder),
    // not by asking every office.
    let vacant: Vec<String> = {
        let offices = s.table(crate::table::offices::T);
        let procedure = offices.schema().col("appointment_procedure");
        offices
            .saying_none(crate::table::offices::HOLDER)
            .into_iter()
            .filter(|o| procedure.is_some_and(|c| matches!(o.cell(c), nexus::Cell::Data(v) if v.as_str().is_some())))
            .map(|o| o.text().to_string())
            .collect()
    };
    let mut out = Vec::new();
    for office in vacant {
        let procedure = field_str(s.rec("offices", &office).unwrap(), "appointment_procedure").to_string();
        let cands = candidates(s, &office);
        if procedure == PROCEDURE_AUTOMATIC {
            if let Some(chosen) = cands.first() {
                let cause = cause_of(&office);
                let pend = appoint(s, &office, chosen, cause.as_deref())?;
                out.push(AppointmentWork { pend, causes: cause.into_iter().collect() });
            }
        } else if !cands.is_empty() && !asked_since(s, &office) {
            let causes = cause_of(&office).into_iter().collect();
            // The question: who fills the office? The answer is one of the candidates, or nobody.
            let inst = field_str(s.rec("offices", &office).unwrap(), "institution").to_string();
            let tid = s.alloc_id("task");
            let request = Value::map([
                ("office", office.as_str().into()),
                ("institution", inst.as_str().into()),
                ("appointment_procedure", procedure.as_str().into()),
                ("candidates", Value::List(cands.iter().map(|c| Value::from(c.as_str())).collect())),
            ]);
            s.put_new(
                "external_tasks",
                &tid,
                "external_task",
                vec![
                    ("kind", APPOINTMENT_TASK_KIND.into()),
                    ("subject", office.as_str().into()),
                    ("request", request),
                    ("reservations", Value::List(vec![])),
                    ("status", "pending".into()),
                    // The office's `appointment_expires_ticks` gives the question its deadline (spec 10.5: "decision expiry").
                    ("expires_tick", s.rec("offices", &office).and_then(|o| o.get("appointment_expires_ticks")).and_then(Value::as_int).map_or(Value::Null, |n| (s.tick + n).into())),
                    ("resolution_key", Value::Null),
                ],
            );
            out.push(AppointmentWork { pend: vec![ev("task.created", vec![tid.clone()], Value::map([("id", tid.as_str().into())]))], causes });
        }
    }
    Ok(out)
}

/// Institutional decision procedures: delegated, majority, weighted, consensus, external.
fn decide(s: &mut State, p: &Value) -> Result<Vec<Pending>> {
    let inst = s_of(p, "institution")?;
    let proposal = s_of(p, "proposal")?;
    let charter = need(s, "institutions", &inst)?.get("charter").cloned().unwrap_or(Value::Null);
    let procedure = s_opt(p, "procedure")?.or_else(|| charter.get("decision_procedure").and_then(Value::as_str).map(str::to_string)).ok_or_else(|| precondition("no decision procedure".into()))?;
    let votes = map_opt(p, "votes")?;
    // The institution's members, read off the memberships' institution index, not by asking every membership.
    let members: BTreeMap<String, i64> = s
        .recs_saying("memberships", "institution", &inst)
        .into_iter()
        .filter(|(_, m)| m.get("active").and_then(Value::as_bool).unwrap_or(false))
        .map(|(_, m)| (field_str(m, "individual").to_string(), m.get("weight").and_then(Value::as_int).unwrap_or(1)))
        .collect();
    if members.is_empty() {
        return Err(precondition(format!("{inst} has no members")));
    }
    // A vote is cast by an active member of the institution (spec 10.2, 10.5): a non-member's key, an
    // unavailable member's vote or a value other than yes, no or abstain is refused, never ignored. An
    // abstention is recorded and counted as neither side.
    for (who, vote) in &votes {
        if !members.contains_key(who.as_str()) {
            return Err(bad(&format!("{who} is not a member of {inst} and may not vote")));
        }
        if !matches!(vote.as_str(), Some("yes" | "no" | "abstain")) {
            return Err(bad(&format!("{who}'s vote is not yes, no or abstain")));
        }
        if s.rec("individuals", who).and_then(|r| r.get("status")).and_then(Value::as_str) != Some("active") {
            return Err(bad(&format!("{who} is not active and may not vote")));
        }
    }
    let tally = |weighted: bool| -> (i64, i64) {
        let (mut y, mut n) = (0, 0);
        for (who, w) in &members {
            let w = if weighted { *w } else { 1 };
            match votes.get(who.as_str()).and_then(Value::as_str) {
                Some("yes") => y += w,
                Some("no") => n += w,
                _ => {}
            }
        }
        (y, n)
    };
    let outcome = match procedure.as_str() {
        "majority" => {
            let (y, n) = tally(false);
            if y > n { "accepted" } else { "rejected" }
        }
        "weighted" => {
            let (y, n) = tally(true);
            if y > n { "accepted" } else { "rejected" }
        }
        "consensus" => {
            let (y, n) = tally(false);
            if y == members.len() as i64 && n == 0 { "accepted" } else { "rejected" }
        }
        "delegated" => {
            let office = charter.get("delegate_office").and_then(Value::as_str).ok_or_else(|| precondition("charter has no delegate_office".into()))?;
            let holder = need(s, "offices", office)?.get("holder").and_then(Value::as_str).map(str::to_string).ok_or_else(|| precondition(format!("{office} is vacant")))?;
            if votes.get(holder.as_str()).and_then(Value::as_str) == Some("yes") { "accepted" } else { "rejected" }
        }
        // Spec 10.5 External and spec 19: the question is a task carrying the proposal, the procedure, the
        // participants (the active members and their weights), an optional deadline and the late-result policy.
        "external" => {
            let expires = i_opt(p, "expires_tick")?;
            if expires.map_or(false, |e| e <= s.tick) {
                return Err(precondition("expires_tick must be in the future".into()));
            }
            let participants: Vec<Value> = members.iter().map(|(who, weight)| Value::map([("individual", who.as_str().into()), ("weight", (*weight).into())])).collect();
            let tid = s.alloc_id("task");
            s.put_new(
                "external_tasks",
                &tid,
                "external_task",
                vec![
                    ("kind", INSTITUTION_DECISION_TASK_KIND.into()),
                    ("subject", inst.as_str().into()),
                    ("request", Value::map([("proposal", proposal.as_str().into()), ("procedure", procedure.as_str().into())])),
                    ("participants", Value::List(participants)),
                    ("late_results", s_opt(p, "late_results")?.map_or(Value::from("reject"), Value::from)),
                    ("reservations", Value::List(vec![])),
                    ("status", "pending".into()),
                    ("expires_tick", expires.map_or(Value::Null, Value::from)),
                    ("resolution_key", Value::Null),
                ],
            );
            return Ok(vec![ev("task.created", vec![tid.clone(), inst], Value::map([("id", tid.as_str().into())]))]);
        }
        other => return Err(bad(&format!("unknown decision procedure {other:?}"))),
    };
    Ok(vec![ev("institution.decided", vec![inst.clone()], Value::map([("institution", inst.as_str().into()), ("proposal", proposal.as_str().into()), ("procedure", procedure.as_str().into()), ("outcome", outcome.into())]))])
}

/// Expire NEXUS reservations at their declared tick, removing the tracking record and ledger hold together.
pub fn expire_contract_reservations(s: &mut State, resources: &BTreeSet<String>) -> Result<Vec<Pending>> {
    let tick = s.tick;
    let ids: Vec<String> = s.due(crate::table::reservations::T, tick);
    let mut out = Vec::new();
    for id in ids {
        let req = nexus::Reservation::from_value(need(s, "reservations", &id)?)?;
        out.extend(apply_op(s, resources, &Op::Release { account: req.owner.clone(), resource: req.resource.clone(), quantity: req.quantity })?);
        s.collection_mut("reservations").remove(&id);
        if let Some(stored) = s.receipts.get_mut(&id) {
            stored.receipt.status = nexus::Status::Expired;
            stored.receipt.message = format!("reservation expired at tick {tick}");
        }
        out.push(ev("reservation.expired", vec![id.clone(), req.owner], Value::map([("id", id.as_str().into()), ("resource", req.resource.as_str().into()), ("quantity", req.quantity.into())])));
    }
    Ok(out)
}

/// Expires pending external tasks (releasing any reservations) and overdue commitments; run in phase 3.
pub fn expire(s: &mut State, resources: &BTreeSet<String>) -> Vec<Pending> {
    let tick = s.tick;
    let mut out = Vec::new();
    let tasks: Vec<String> = s.due(crate::table::external_tasks::T, tick);
    for t in tasks {
        if let Some(task) = s.rec("external_tasks", &t).cloned() {
            if let Ok(rel) = release_stored(s, resources, task.get("reservations").unwrap_or(&Value::Null)) {
                out.extend(rel);
            }
        }
        s.update("external_tasks", &t, vec![("status", "expired".into())]);
        out.push(ev("task.expired", vec![t.clone()], Value::map([("id", t.as_str().into())])));
    }
    // A commitment is overdue the tick after its due one: the due rows before this tick.
    let cs: Vec<String> = s.due(crate::table::commitments::T, tick.saturating_sub(1));
    for c in cs {
        let held = s.rec("commitments", &c).and_then(|x| x.get("reservations")).cloned().unwrap_or(Value::Null);
        if let Ok(rel) = release_stored(s, resources, &held) {
            out.extend(rel);
        }
        s.update("commitments", &c, vec![("status", "expired".into())]);
        out.push(ev("commitment.expired", vec![c.clone()], Value::map([("id", c.as_str().into())])));
    }
    out
}

/// Phase 5: delivers scheduled information transmissions that have reached their delivery tick (spec 13.3).
pub fn deliver_information(s: &mut State) -> Vec<Pending> {
    let tick = s.tick;
    let due: Vec<(String, Value)> = s
        .due(crate::table::pending_deliveries::T, tick)
        .into_iter()
        .filter_map(|id| s.rec("pending_deliveries", &id).cloned().map(|v| (id, v)))
        .collect();
    let mut out = Vec::new();
    for (id, d) in due {
        let recipient = field_str(&d, "recipient").to_string();
        let fact = field_str(&d, "fact").to_string();
        let source = field_str(&d, "source").to_string();
        let channel = field_str(&d, "channel").to_string();
        let conf = d.get("confidence").and_then(Value::as_int).unwrap_or(500);
        let active = s.rec("individuals", &recipient).map_or(false, |r| matches!(field_str(r, "status"), "active" | "unavailable"));
        if !active || s.rec("facts", &fact).is_none() {
            s.update("pending_deliveries", &id, vec![("status", "failed".into())]);
            out.push(ev("information.failed", vec![id.clone(), recipient], Value::map([("id", id.as_str().into()), ("channel", channel.as_str().into())])));
            continue;
        }
        // What the fact is about and what it says, read once: the belief record and its event carry them, so that
        // whoever is told can come to believe it without reading the world's fact records.
        let subject = s.rec("facts", &fact).map(|f| field_str(f, "subject").to_string()).unwrap_or_default();
        let predicate = s.rec("facts", &fact).map(|f| field_str(f, "predicate").to_string()).unwrap_or_default();
        let value = s.rec("facts", &fact).and_then(|f| f.get("value")).cloned().unwrap_or(Value::Unknown);
        // A fact not everyone may read was told to the recipient alone: what arrived is the recipient's to read
        // (Addendum 01 E8: disclose), as the belief it became is.
        let delivered_to = if s.rec("facts", &fact).map_or(PUBLIC, fact_visibility) == PUBLIC { PUBLIC.to_string() } else { belief_policy(&recipient) };
        let bid = format!("belief:{recipient}:{fact}");
        let new = if let Some(b) = s.rec("beliefs", &bid) {
            let mut sources: Vec<Value> = b.get("sources").and_then(Value::as_list).unwrap_or(&[]).to_vec();
            let old = b.get("confidence").and_then(Value::as_int).unwrap_or(0);
            let new = if sources.iter().any(|x| x.as_str() == Some(&source)) {
                old.max(conf)
            } else {
                sources.push(source.as_str().into());
                clamp(old + (1000 - old) * conf / 1000, 0, 1000)
            };
            s.update("beliefs", &bid, vec![("value", value.clone()), ("confidence", new.into()), ("sources", Value::List(sources)), ("last_channel", channel.as_str().into())]);
            new
        } else {
            s.put_new(
                "beliefs",
                &bid,
                "belief",
                vec![
                    ("holder", recipient.as_str().into()),
                    ("fact", fact.as_str().into()),
                    ("subject", subject.as_str().into()),
                    ("predicate", predicate.as_str().into()),
                    ("value", value.clone()),
                    ("confidence", conf.into()),
                    ("sources", Value::List(vec![source.as_str().into()])),
                    ("last_channel", channel.as_str().into()),
                ],
            );
            conf
        };
        s.update("pending_deliveries", &id, vec![("status", "delivered".into())]);
        out.push(Pending {
            event_type: "belief.updated".into(),
            subjects: vec![recipient.clone(), fact.clone()],
            payload: Value::map([
                ("id", bid.as_str().into()),
                ("holder", recipient.as_str().into()),
                ("fact", fact.as_str().into()),
                ("subject", subject.as_str().into()),
                ("predicate", predicate.as_str().into()),
                ("value", value.clone()),
                ("confidence", new.into()),
            ]),
            visibility: belief_policy(&recipient),
        });
        // What arrived, so a host can say it without reading the delivery record: who learned it, the fact, what the
        // fact is about, and how strongly the message carried it.
        // And what it says: the fact's predicate and value, with who sent it and whose word it is.
        let sender = field_str(&d, "sender").to_string();
        out.push(Pending {
            visibility: delivered_to,
            ..ev(
                "information.delivered",
                vec![id.clone(), recipient.clone(), fact.clone()],
                Value::map([
                    ("id", id.as_str().into()),
                    ("channel", channel.as_str().into()),
                    ("recipient", recipient.as_str().into()),
                    ("fact", fact.as_str().into()),
                    ("subject", subject.as_str().into()),
                    ("predicate", predicate.as_str().into()),
                    ("value", value),
                    ("sender", sender.as_str().into()),
                    ("source", source.as_str().into()),
                    ("confidence", conf.into()),
                ]),
            )
        });
    }
    out
}

/// The record id of one directional dimension edge.
pub(crate) fn id_of(from: &str, to: &str, dim: &str) -> String {
    format!("dim:{dim}:{from}>{to}")
}

/// The event of one change to a directional dimension (spec 11.2 step 6): the direction, the dimension, the value
/// before and after, the change actually applied after clamping, and who made it.
fn dimension_changed(from: &str, to: &str, dim: &str, previous: i64, value: i64, reason: &str) -> Pending {
    ev(
        "relationship.dimension_changed",
        vec![from.to_string(), to.to_string()],
        Value::map([
            ("from", from.into()),
            ("to", to.into()),
            ("dimension", dim.into()),
            ("previous", previous.into()),
            ("value", value.into()),
            ("change", (value - previous).into()),
            ("reason", reason.into()),
        ]),
    )
}

/// Applies relationship-dimension decay toward the initial value, each change with its event; run in the
/// maintenance phase (spec 11.2: "Apply decay at configured intervals", step 6).
pub fn decay(s: &mut State) -> Vec<Pending> {
    s.dims_refresh();
    // The rows that decay, walked in the table's key order -- the order of the records themselves (crate::dims).
    // Each moves one step toward its initial value, written with its id text, and commits its event; no record
    // is read.
    let moving: Vec<(nexus::Label, crate::dims::DimKey)> = s.dims.moving.iter().cloned().collect();
    let mut out = Vec::new();
    for (id, key) in moving {
        let (Some(d), Some(previous)) = (s.dims.defs.get(key.0.raw()), s.dims.rows.get(&key).copied()) else { continue };
        let (rate, initial) = (d.decay, d.initial);
        let step = rate.min((previous - initial).abs());
        let v = if previous > initial { previous - step } else { previous + step };
        s.write_dimension(id, v);
        let (from, to, dim) = (s.name(key.1), s.name(key.2), s.name(key.0));
        out.push(dimension_changed(&from, &to, &dim, previous, v, REASON_DECAY));
    }
    out
}

/// Phase 6: evaluates active goals for deadline expiry and condition completion (spec 14.1).
///
/// The active goals are read off the goals' status index, in the order of their ids. A goal with neither a deadline
/// nor a condition cannot end here and is not read further. A condition is content held in a record: it is compiled
/// the first time it is met and its program kept with the state (`State::goal_program`), so a tick runs it and
/// parses nothing.
pub fn evaluate_goals(s: &mut State) -> Vec<Pending> {
    use crate::table::goals as G;
    use nexus::Cell;
    let tick = s.tick;
    let Some(active) = s.label("active") else { return Vec::new() };
    let live: Vec<(nexus::Label, Option<i64>, Cell)> = s
        .table(G::T)
        .saying(G::STATUS, active)
        .into_iter()
        .filter_map(|g| {
            let (deadline, condition) = (g.int(G::DEADLINE), g.cell(G::CONDITION));
            (deadline.is_some() || !matches!(condition, Cell::Absent | Cell::Null)).then(|| (g.id, deadline, condition.clone()))
        })
        .collect();
    let mut out = Vec::new();
    for (goal, deadline, condition) in live {
        let ended = if deadline.is_some_and(|dl| tick >= dl) {
            Some(("expired", "goal.expired"))
        } else {
            let met = match &condition {
                Cell::Absent | Cell::Null => false,
                Cell::Bool(b) => *b,
                Cell::Data(v) => s.goal_program(goal, v).is_some_and(|p| matches!(p.run(s, &crate::compiled::Ctx::default()), Ok(Cell::Bool(true)))),
                _ => false,
            };
            met.then_some(("completed", "goal.completed"))
        };
        let Some((status, event)) = ended else { continue };
        // Whose goal and which, read off the row's cells, not a copy of its record.
        let row = s.table(G::T).get(goal);
        let id = s.name(goal).to_string();
        let ind = row.and_then(|g| g.label(G::INDIVIDUAL)).map(|l| s.name(l).to_string()).unwrap_or_default();
        let name = |g: &crate::table::Row| {
            s.table(G::T).schema().col("name").and_then(|c| match g.cell(c) {
                Cell::Data(v) => v.as_str().map(str::to_string),
                _ => None,
            }).unwrap_or_default()
        };
        let held = row.map(|g| name(g)).unwrap_or_default();
        // The event says whose goal and which, so a projection is written from it (NEXUS 7; ANIMUS A11).
        let payload = Value::map([("id", id.as_str().into()), ("individual", ind.as_str().into()), ("name", held.as_str().into())]);
        s.update("goals", &id, vec![("status", status.into())]);
        out.push(ev(event, vec![id, ind], payload));
    }
    out
}

/// Goal-based action scoring: `goal_contribution + expected_benefit + preference - resource_cost - expected_risk - time_cost`.
pub fn score(candidate: &Value) -> i64 {
    let g = |k: &str| candidate.get(k).and_then(Value::as_int).unwrap_or(0);
    g("goal_contribution") + g("expected_benefit") + g("preference") - g("resource_cost") - g("expected_risk") - g("time_cost")
}

/// Highest score wins; ties break by lowest action id. Returns the chosen index, and ranked diagnostics,
/// examining at most `budget` candidates.
pub fn choose(candidates: &[Value], budget: usize) -> Option<(usize, Vec<(String, i64)>)> {
    let mut ranked: Vec<(String, i64, usize)> = candidates
        .iter()
        .take(budget)
        .enumerate()
        .map(|(i, c)| (c.get("id").and_then(Value::as_str).unwrap_or("").to_string(), score(c), i))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let best = ranked.first()?.2;
    Some((best, ranked.into_iter().map(|(id, sc, _)| (id, sc)).collect()))
}
