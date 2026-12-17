//! Typed state-changing operations. Commands and rule effects both reduce to `Op`.

use crate::state::{bad, unknown, Account, Entity, Relationship, State};
use nexus::{ErrorCode, NexusError, QualifiedId, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const COMMAND_TYPES: &[&str] = &[
    "core:create_entity",
    "core:set_attr",
    "core:archive_entity",
    "core:create_account",
    "core:produce",
    "core:consume",
    "core:transfer",
    "core:reserve",
    "core:release",
    "core:relate",
    "core:unrelate",
    "core:create_individual",
    "core:set_availability",
    "core:relocate_individual",
    "core:deactivate_individual",
    "core:archive_individual",
    "core:create_place",
    "core:set_place",
    "core:link_places",
    "core:set_place_link",
    "core:unlink_places",
    "core:create_institution",
    "core:add_member",
    "core:remove_member",
    "core:create_office",
    "core:appoint",
    "core:vacate_office",
    "core:grant_authority",
    "core:revoke_authority",
    "core:institution_decide",
    "core:create_commitment",
    "core:transition_commitment",
    "core:settle_commitment",
    "core:define_fact",
    "core:assert_fact",
    "core:update_fact",
    "core:set_belief",
    "core:set_beliefs",
    "core:create_channel",
    "core:transmit_information",
    "core:set_dimension",
    "core:define_dimension",
    "core:set_goal",
    "core:create_external_task",
    "core:accept_external_task",
    "core:cancel_external_task",
    "core:resolve_external_task",
    "core:cancel_scheduled_action",
    "core:place_hold",
    "core:release_hold",
    "core:offer_work",
    "core:set_offer",
    "core:take_offer",
    "core:leave_offer",
    nexus::contract::REGISTER_DECISION_PROVIDER_ACTION,
    nexus::contract::REVOKE_DECISION_PROVIDER_ACTION,
    // Addendum 01's general-purpose state (`crate::general`): collections, active rule instances, procedure windows
    // and pending operations. Active in every profile (ED-A006: they need no society record).
    "core:create_collection",
    "core:collection_insert",
    "core:collection_remove",
    "core:collection_move",
    "core:collection_swap",
    "core:collection_reorder",
    "core:collection_shuffle",
    "core:activate_rule",
    "core:deactivate_rule",
    "core:open_window",
    "core:submit_operation",
    "core:pass_window",
    "core:cancel_operation",
    "core:resolve_operation",
    "core:close_window",
];

pub const EMIT: &str = "core:emit";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    CreateEntity { id: Option<String>, etype: String, attrs: BTreeMap<nexus::Text, Value> },
    SetAttr { entity: String, key: String, value: Value },
    ArchiveEntity { entity: String, transfer_to: Option<String> },
    CreateAccount { id: Option<String>, owner: String },
    Produce { account: String, resource: String, quantity: i64 },
    Consume { account: String, resource: String, quantity: i64 },
    Transfer { from: String, to: String, resource: String, quantity: i64 },
    /// Atomic multi-leg transfer: all legs commit or none (EDICT 12.2; BA-CAR-001 ED-03.T1).
    TransferLegs(Vec<(String, String, String, i64)>),
    Reserve { account: String, resource: String, quantity: i64 },
    Release { account: String, resource: String, quantity: i64 },
    Relate { id: Option<String>, kind: String, from: String, to: String, attrs: BTreeMap<nexus::Text, Value> },
    Unrelate { id: String },
    Emit { event_type: String, payload: Value, subjects: Vec<String>, visibility: String },
    Domain { command: String, params: Value },
    /// A command of Addendum 01's general-purpose state, which reads the content's definitions ([`apply_in`]).
    General { command: String, params: Value },
}

/// Event produced by a transaction, before sequence assignment.
#[derive(Clone, Debug)]
pub struct Pending {
    pub event_type: String,
    pub subjects: Vec<String>,
    pub payload: Value,
    pub visibility: String,
}

fn pending(t: &str, subjects: &[&str], payload: Value) -> Pending {
    Pending { event_type: t.into(), subjects: subjects.iter().map(|s| s.to_string()).collect(), payload, visibility: crate::world::PUBLIC.into() }
}

pub(crate) fn p_str(p: &Value, k: &str) -> Result<String> {
    match p.get(k) {
        Some(Value::Str(s)) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(bad(&format!("parameter {k:?} must be a non-empty string"))),
    }
}

fn p_opt_str(p: &Value, k: &str) -> Result<Option<String>> {
    match p.get(k) {
        None => Ok(None),
        Some(Value::Str(s)) if !s.is_empty() => Ok(Some(s.to_string())),
        _ => Err(bad(&format!("parameter {k:?} must be a non-empty string"))),
    }
}

fn p_qty(p: &Value, k: &str) -> Result<i64> {
    match p.get(k) {
        Some(Value::Int(q)) if *q > 0 => Ok(*q),
        _ => Err(bad(&format!("parameter {k:?} must be a positive integer"))),
    }
}

fn p_map(p: &Value, k: &str) -> Result<BTreeMap<nexus::Text, Value>> {
    match p.get(k) {
        None => Ok(BTreeMap::new()),
        Some(Value::Map(m)) => Ok(m.clone().into_inner()),
        _ => Err(bad(&format!("parameter {k:?} must be an object"))),
    }
}

impl Op {
    pub fn parse(command_type: &str, p: &Value) -> Result<Op> {
        if !matches!(p, Value::Map(_)) {
            return Err(bad("parameters must be an object"));
        }
        let acct = |p: &Value| p_str(p, "account");
        Ok(match command_type {
            "core:create_entity" => Op::CreateEntity { id: p_opt_str(p, "id")?, etype: p_str(p, "type")?, attrs: p_map(p, "attrs")? },
            "core:set_attr" => Op::SetAttr {
                entity: p_str(p, "entity")?,
                key: p_str(p, "key")?,
                value: p.get("value").cloned().ok_or_else(|| bad("parameter \"value\" is required"))?,
            },
            "core:archive_entity" => Op::ArchiveEntity { entity: p_str(p, "entity")?, transfer_to: p_opt_str(p, "transfer_to")? },
            "core:create_account" => Op::CreateAccount { id: p_opt_str(p, "id")?, owner: p_str(p, "owner")? },
            "core:produce" => Op::Produce { account: acct(p)?, resource: p_str(p, "resource")?, quantity: p_qty(p, "quantity")? },
            "core:consume" => Op::Consume { account: acct(p)?, resource: p_str(p, "resource")?, quantity: p_qty(p, "quantity")? },
            "core:transfer" => {
                if let Some(legs_val) = p.get("legs") {
                    let list = legs_val.as_list().ok_or_else(|| bad("legs must be a list"))?;
                    if list.is_empty() {
                        return Err(bad("legs must not be empty"));
                    }
                    let mut legs = Vec::with_capacity(list.len());
                    for leg in list {
                        legs.push((p_str(leg, "from")?, p_str(leg, "to")?, p_str(leg, "resource")?, p_qty(leg, "quantity")?));
                    }
                    Op::TransferLegs(legs)
                } else {
                    Op::Transfer {
                        from: p_str(p, "from")?,
                        to: p_str(p, "to")?,
                        resource: p_str(p, "resource")?,
                        quantity: p_qty(p, "quantity")?,
                    }
                }
            }
            "core:reserve" => Op::Reserve { account: acct(p)?, resource: p_str(p, "resource")?, quantity: p_qty(p, "quantity")? },
            "core:release" => Op::Release { account: acct(p)?, resource: p_str(p, "resource")?, quantity: p_qty(p, "quantity")? },
            "core:relate" => Op::Relate {
                id: p_opt_str(p, "id")?,
                kind: p_str(p, "kind")?,
                from: p_str(p, "from")?,
                to: p_str(p, "to")?,
                attrs: p_map(p, "attrs")?,
            },
            "core:unrelate" => Op::Unrelate { id: p_str(p, "id")? },
            EMIT => Op::Emit {
                event_type: p_str(p, "event_type")?,
                payload: p.get("payload").cloned().unwrap_or(Value::Null),
                subjects: match p.get("subjects") {
                    None => Vec::new(),
                    Some(Value::List(l)) => l
                        .iter()
                        .map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad("subjects must be strings")))
                        .collect::<Result<_>>()?,
                    _ => return Err(bad("subjects must be a list")),
                },
                visibility: p_opt_str(p, "visibility")?.unwrap_or_else(|| crate::world::PUBLIC.into()),
            },
            other if crate::general::is_command(other) => {
                crate::general::check(other, p)?;
                Op::General { command: other.to_string(), params: p.clone() }
            }
            other if crate::domain::is_command(other) => {
                crate::domain::check(other, p)?;
                Op::Domain { command: other.to_string(), params: p.clone() }
            }
            other => return Err(bad(&format!("unknown command type {other:?}"))),
        })
    }
}

fn precondition(m: String) -> NexusError {
    NexusError::new(ErrorCode::PreconditionFailed, m)
}

fn invalid_transition(m: String) -> NexusError {
    NexusError::new(ErrorCode::InvalidTransition, m)
}

fn active_entity<'a>(s: &'a State, id: &str) -> Result<&'a Entity> {
    let e = s.entities.get(id).ok_or_else(|| unknown(id))?;
    if e.active {
        Ok(e)
    } else {
        Err(invalid_transition(format!("{id} is archived")))
    }
}

fn active_account<'a>(s: &'a State, id: &str) -> Result<&'a Account> {
    let a = s.accounts.get(id).ok_or_else(|| unknown(id))?;
    if !a.active || !s.entities.get(&a.owner).map_or(false, |e| e.active) {
        return Err(invalid_transition(format!("{id} is archived")));
    }
    Ok(a)
}

fn known_resource(res: &BTreeSet<String>, r: &str) -> Result<()> {
    if res.contains(r) {
        Ok(())
    } else {
        Err(unknown(r))
    }
}

/// The ticks after its credit at which a quantity of `resource` expires, if its type declares expiry (EDICT 12.1).
pub(crate) fn expiry(defs: &BTreeMap<String, crate::rules::ResourceDef>, resource: &str) -> Option<nexus::Tick> {
    defs.get(resource).and_then(|d| d.expiry_ticks)
}

/// Phase 3 (spec 17, "Resolve due scheduled actions and expirations"): every quantity whose credit has reached its
/// expiry tick, and is not held by a reservation, is removed from its account, and each removal commits
/// `resource.expired` with the quantity and the balance it leaves (EDICT 12.1). Accounts and resource types in
/// canonical order.
pub fn expire_resources(s: &mut State) -> Vec<Pending> {
    let tick = s.tick;
    let mut out = Vec::new();
    // Only the accounts that hold a credit with an expiry are written (and so copied from the tick's backup).
    let holders: Vec<String> = s.accounts.iter().filter(|(_, a)| !a.expiring.is_empty()).map(|(id, _)| id.clone()).collect();
    for id in holders {
        let Some(a) = s.accounts.get_mut(&id) else { continue };
        let types: Vec<String> = a.expiring.keys().cloned().collect();
        for r in types {
            let quantity = a.expire_due(&r, tick);
            if quantity > 0 {
                touch(a, tick);
                out.push(pending("resource.expired", &[&a.id], ledger_payload(&a.id, &r, quantity, a.balance(&r))));
            }
        }
    }
    out
}

fn touch(a: &mut Account, tick: i64) {
    a.updated_tick = tick;
    a.revision += 1;
}

fn insufficient(a: &str, r: &str, need: i64, have: i64) -> NexusError {
    NexusError::new(ErrorCode::InsufficientResource, format!("{a} has {have} available {r}, needs {need}"))
}

fn fresh_id(s: &mut State, kind: &str, given: &Option<String>, exists: impl Fn(&State, &str) -> bool) -> Result<String> {
    match given {
        Some(id) => {
            QualifiedId::parse(id)?;
            if exists(s, id) {
                return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("{id} already exists")));
            }
            Ok(id.clone())
        }
        None => Ok(s.alloc_id(kind)),
    }
}

/// Applies one operation. Each operation validates fully before mutating, so a failure
/// leaves the state untouched.
pub fn apply(s: &mut State, resources: &BTreeSet<String>, op: &Op) -> Result<Vec<Pending>> {
    apply_with_defs(s, resources, &BTreeMap::new(), op)
}

/// Applies one operation with optional rich resource definitions (capacity, debt rules; spec 12.1). The change
/// is recorded as made by a command; [`apply_from`] says who else makes it.
pub fn apply_with_defs(
    s: &mut State,
    resources: &BTreeSet<String>,
    defs: &BTreeMap<String, crate::rules::ResourceDef>,
    op: &Op,
) -> Result<Vec<Pending>> {
    apply_from(s, resources, defs, op, crate::domain::REASON_COMMAND)
}

/// Applies one operation of a world with `content` on behalf of `reason`: what [`apply_from`] does, and the
/// commands of Addendum 01's general-purpose state, which read the content's collection and procedure definitions.
pub fn apply_in(s: &mut State, content: &crate::rules::Content, op: &Op, reason: &str) -> Result<Vec<Pending>> {
    match op {
        Op::General { command, params } => crate::general::apply(s, content, command, params),
        other => apply_from(s, &content.resources, &content.resource_defs, other, reason),
    }
}

/// Applies one operation on behalf of `reason`, the change's cause as its events record it (spec 11.2 step 6,
/// 12.2): a command, an actor's intent, a rule or a module ([`crate::domain::REASON_COMMAND`] and its siblings).
/// Each operation validates fully before mutating, so a failure leaves the state untouched.
pub fn apply_from(
    s: &mut State,
    resources: &BTreeSet<String>,
    defs: &BTreeMap<String, crate::rules::ResourceDef>,
    op: &Op,
    reason: &str,
) -> Result<Vec<Pending>> {
    let tick = s.tick;
    match op {
        Op::SetAttr { entity, .. } => crate::domain::refuse_if_held(s, "core:set_attr", [entity.as_str()])?,
        Op::ArchiveEntity { entity, .. } => crate::domain::refuse_if_held(s, "core:archive_entity", [entity.as_str()])?,
        Op::Relate { from, to, .. } => crate::domain::refuse_if_held(s, "core:relate", [from.as_str(), to.as_str()])?,
        _ => {}
    }
    match op {
        Op::CreateEntity { id, etype, attrs } => {
            let id = fresh_id(s, "entity", id, |s, i| s.entities.contains_key(i))?;
            s.entities.insert(
                id.clone(),
                Entity { id: id.clone(), etype: etype.clone(), attrs: attrs.clone(), active: true, created_tick: tick, updated_tick: tick, revision: 1 },
            );
            Ok(vec![pending(
                "entity.created",
                &[&id],
                Value::map([("id", id.as_str().into()), ("type", etype.as_str().into()), ("attrs", Value::Map(attrs.clone().into()))]),
            )])
        }
        Op::SetAttr { entity, key, value } => {
            active_entity(s, entity)?;
            let e = s.entities.get_mut(entity).unwrap();
            let previous = e.attrs.insert(key.into(), value.clone());
            e.updated_tick = tick;
            e.revision += 1;
            Ok(vec![pending(
                "entity.attribute_set",
                &[entity],
                Value::map([
                    ("entity", entity.as_str().into()),
                    ("key", key.as_str().into()),
                    ("value", value.clone()),
                    ("previous", previous.unwrap_or(Value::Unknown)),
                ]),
            )])
        }
        Op::ArchiveEntity { entity, transfer_to } => {
            active_entity(s, entity)?;
            let owned: Vec<String> = s.accounts.values().filter(|a| a.active && &a.owner == entity).map(|a| a.id.clone()).collect();
            let mut moves: Vec<(String, String, i64)> = Vec::new();
            for aid in &owned {
                let a = &s.accounts[aid];
                if a.reserved.values().any(|q| *q > 0) {
                    return Err(precondition(format!("{aid} has active reservations")));
                }
                for (r, q) in a.balances.iter().filter(|(_, q)| **q > 0) {
                    moves.push((aid.clone(), r.clone(), *q));
                }
            }
            let dest = match (moves.is_empty(), transfer_to) {
                (true, _) => None,
                (false, None) => return Err(precondition(format!("{entity} holds resources; transfer_to is required"))),
                (false, Some(t)) => {
                    let ta = active_account(s, t)?;
                    if &ta.owner == entity {
                        return Err(precondition("transfer_to must belong to another entity".into()));
                    }
                    Some(t.clone())
                }
            };
            let mut events = Vec::new();
            if let Some(dest) = dest {
                for (aid, r, q) in moves {
                    let to = s.accounts.get_mut(&dest).unwrap();
                    let nb = to.balance(&r).checked_add(q).ok_or_else(|| precondition("balance overflow".into()))?;
                    to.set_balance(&r, nb, tick, expiry(defs, &r));
                    touch(to, tick);
                    let from = s.accounts.get_mut(&aid).unwrap();
                    from.set_balance(&r, 0, tick, expiry(defs, &r));
                    touch(from, tick);
                    events.push(pending(
                        "resource.transferred",
                        &[&aid, &dest],
                        Value::map([
                            ("from", aid.as_str().into()),
                            ("to", dest.as_str().into()),
                            ("resource", r.as_str().into()),
                            ("quantity", q.into()),
                            ("reason", "archive".into()),
                        ]),
                    ));
                }
            }
            for aid in owned {
                let a = s.accounts.get_mut(&aid).unwrap();
                a.active = false;
                touch(a, tick);
            }
            let rels: Vec<String> = s.relationships.values().filter(|r| &r.from == entity || &r.to == entity).map(|r| r.id.clone()).collect();
            for rid in rels {
                let r = s.relationships.remove(&rid).unwrap();
                events.push(pending(
                    "relationship.removed",
                    &[&rid, &r.from, &r.to],
                    Value::map([("id", rid.as_str().into()), ("kind", r.kind.as_str().into()), ("reason", "archive".into())]),
                ));
            }
            let e = s.entities.get_mut(entity).unwrap();
            e.active = false;
            e.updated_tick = tick;
            e.revision += 1;
            events.push(pending("entity.archived", &[entity], Value::map([("id", entity.as_str().into())])));
            Ok(events)
        }
        Op::CreateAccount { id, owner } => {
            active_entity(s, owner)?;
            let id = fresh_id(s, "account", id, |s, i| s.accounts.contains_key(i))?;
            s.accounts.insert(
                id.clone(),
                Account {
                    id: id.clone(),
                    owner: owner.clone(),
                    balances: BTreeMap::new(),
                    reserved: BTreeMap::new(),
                    active: true,
                    expiring: BTreeMap::new(),
                    created_tick: tick,
                    updated_tick: tick,
                    revision: 1,
                },
            );
            Ok(vec![pending("account.created", &[&id, owner], Value::map([("id", id.as_str().into()), ("owner", owner.as_str().into())]))])
        }
        Op::Produce { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let nb = active_account(s, account)?
                .balance(resource)
                .checked_add(*quantity)
                .ok_or_else(|| precondition("balance overflow".into()))?;
            if let Some(cap) = defs.get(resource).and_then(|d| d.max_per_account) {
                if nb > cap {
                    return Err(precondition(format!("{account} would exceed capacity {cap} for {resource}")));
                }
            }
            let a = s.accounts.get_mut(account).unwrap();
            a.set_balance(resource, nb, tick, expiry(defs, resource));
            touch(a, tick);
            Ok(vec![pending("resource.produced", &[account], ledger_payload(account, resource, *quantity, nb))])
        }
        Op::Consume { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let a = active_account(s, account)?;
            let allow_debt = defs.get(resource).map_or(false, |d| d.allow_debt);
            if !allow_debt && a.available(resource) < *quantity {
                return Err(insufficient(account, resource, *quantity, a.available(resource)));
            }
            let nb = a.balance(resource).checked_sub(*quantity).ok_or_else(|| precondition("balance underflow".into()))?;
            let a = s.accounts.get_mut(account).unwrap();
            a.set_balance(resource, nb, tick, expiry(defs, resource));
            touch(a, tick);
            Ok(vec![pending("resource.consumed", &[account], ledger_payload(account, resource, *quantity, nb))])
        }
        Op::Transfer { from, to, resource, quantity } => {
            Ok(vec![apply_transfer_leg(s, resources, defs, from, to, resource, *quantity, tick)?])
        }
        Op::TransferLegs(legs) => {
            let backup = s.accounts.clone();
            let mut out = Vec::with_capacity(legs.len());
            for (from, to, resource, quantity) in legs {
                match apply_transfer_leg(s, resources, defs, from, to, resource, *quantity, tick) {
                    Ok(ev) => out.push(ev),
                    Err(e) => {
                        s.accounts = backup;
                        return Err(e);
                    }
                }
            }
            Ok(out)
        }
        Op::Reserve { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let a = active_account(s, account)?;
            if a.available(resource) < *quantity {
                return Err(insufficient(account, resource, *quantity, a.available(resource)));
            }
            let nr = a.reserved.get(resource).copied().unwrap_or(0) + quantity;
            let a = s.accounts.get_mut(account).unwrap();
            a.reserved.insert(resource.clone(), nr);
            touch(a, tick);
            Ok(vec![pending("resource.reserved", &[account], ledger_payload(account, resource, *quantity, nr))])
        }
        Op::Release { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let a = active_account(s, account)?;
            let held = a.reserved.get(resource).copied().unwrap_or(0);
            if held < *quantity {
                return Err(precondition(format!("{account} reserves only {held} {resource}")));
            }
            let a = s.accounts.get_mut(account).unwrap();
            a.reserved.insert(resource.clone(), held - quantity);
            touch(a, tick);
            Ok(vec![pending("resource.released", &[account], ledger_payload(account, resource, *quantity, held - quantity))])
        }
        Op::Relate { id, kind, from, to, attrs } => {
            active_entity(s, from)?;
            active_entity(s, to)?;
            let id = fresh_id(s, "relationship", id, |s, i| s.relationships.contains_key(i))?;
            s.relationships.insert(
                id.clone(),
                Relationship { id: id.clone(), kind: kind.clone(), from: from.clone(), to: to.clone(), attrs: attrs.clone(), created_tick: tick },
            );
            Ok(vec![pending(
                "relationship.created",
                &[&id, from, to],
                Value::map([("id", id.as_str().into()), ("kind", kind.as_str().into()), ("from", from.as_str().into()), ("to", to.as_str().into())]),
            )])
        }
        Op::Unrelate { id } => {
            let r = s.relationships.remove(id).ok_or_else(|| unknown(id))?;
            Ok(vec![pending(
                "relationship.removed",
                &[id, &r.from, &r.to],
                Value::map([("id", id.as_str().into()), ("kind", r.kind.as_str().into()), ("reason", "unrelate".into())]),
            )])
        }
        Op::Domain { command, params } => crate::domain::apply(s, resources, defs, command, params, reason),
        Op::General { command, .. } => Err(NexusError::new(ErrorCode::Internal, format!("{command} reads the content's definitions: apply it with ops::apply_in"))),
        Op::Emit { event_type, payload, subjects, visibility } => Ok(vec![Pending {
            event_type: event_type.clone(),
            subjects: subjects.clone(),
            payload: payload.clone(),
            visibility: visibility.clone(),
        }]),
    }
}

fn apply_transfer_leg(
    s: &mut State,
    resources: &BTreeSet<String>,
    defs: &BTreeMap<String, crate::rules::ResourceDef>,
    from: &str,
    to: &str,
    resource: &str,
    quantity: i64,
    tick: nexus::Tick,
) -> Result<Pending> {
    known_resource(resources, resource)?;
    if from == to {
        return Err(precondition("transfer endpoints must differ".into()));
    }
    let f = active_account(s, from)?;
    let t = active_account(s, to)?;
    let allow_debt = defs.get(resource).map_or(false, |d| d.allow_debt);
    if !allow_debt && f.available(resource) < quantity {
        return Err(insufficient(from, resource, quantity, f.available(resource)));
    }
    let tb = t.balance(resource).checked_add(quantity).ok_or_else(|| precondition("balance overflow".into()))?;
    if let Some(cap) = defs.get(resource).and_then(|d| d.max_per_account) {
        if tb > cap {
            return Err(precondition(format!("{to} would exceed capacity {cap} for {resource}")));
        }
    }
    let fb = f.balance(resource).checked_sub(quantity).ok_or_else(|| precondition("balance underflow".into()))?;
    let fa = s.accounts.get_mut(from).unwrap();
    fa.set_balance(resource, fb, tick, expiry(defs, resource));
    touch(fa, tick);
    let ta = s.accounts.get_mut(to).unwrap();
    ta.set_balance(resource, tb, tick, expiry(defs, resource));
    touch(ta, tick);
    Ok(pending(
        "resource.transferred",
        &[from, to],
        Value::map([
            ("from", from.into()),
            ("to", to.into()),
            ("resource", resource.into()),
            ("quantity", quantity.into()),
            ("from_balance", fb.into()),
            ("to_balance", tb.into()),
        ]),
    ))
}

fn ledger_payload(account: &str, resource: &str, quantity: i64, balance: i64) -> Value {
    Value::map([
        ("account", account.into()),
        ("resource", resource.into()),
        ("quantity", quantity.into()),
        ("balance", balance.into()),
    ])
}
