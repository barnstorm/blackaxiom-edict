//! Typed state-changing operations. Commands and rule effects both reduce to `Op`.

use crate::state::{bad, unknown, Account, Attrs, Entity, Relationship, State};
use crate::table::plain;
use nexus::{ErrorCode, Label, NexusError, QualifiedId, Result, Value};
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

/// The label of the active entity `id`.
fn active_entity(s: &State, id: &str) -> Result<Label> {
    let label = s.label(id).ok_or_else(|| unknown(id))?;
    let e = s.entities.get(label).ok_or_else(|| unknown(id))?;
    if e.active {
        Ok(label)
    } else {
        Err(invalid_transition(format!("{id} is archived")))
    }
}

fn active_account<'a>(s: &'a State, id: &str) -> Result<&'a Account> {
    let a = s.account(id).ok_or_else(|| unknown(id))?;
    if !a.active || !s.entities.get(a.owner).map_or(false, |e| e.active) {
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
    let mut holders = s.accounts.due_at(tick);
    if holders.is_empty() { return out; }
    let space = s.labels.read();
    holders.sort_unstable_by_key(|id| space.rank(*id));
    for id in holders {
        let a = s.accounts.get(id).expect("scheduled account");
        let mut types: Vec<_> = a.lines.iter()
            .filter(|line| line.expiring.first().is_some_and(|(t,_)| *t <= tick))
            .map(|line| line.resource).collect();
        types.sort_unstable_by_key(|r| space.rank(*r));
        for r in types {
            s.accounts.change(id,r,|a| {
                let quantity = a.expire_due(r, tick);
                if quantity > 0 {
                    touch(a, tick);
                    out.push(pending("resource.expired", &[space.name(id)], ledger_payload(space.name(id), space.name(r), quantity, a.balance(r))));
                }
            });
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
///
/// An operation names things by their text, as the command that asked for it did. Each name is turned into its
/// label once, here, and the rows are found and written by label.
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
            let id = fresh_id(s, "entity", id, |s, i| s.entity(i).is_some())?;
            let labels = s.labels.clone();
            labels.write(|space| {
                let label = space.intern(&id);
                let mut cells: Attrs = attrs.iter().map(|(k, v)| (space.intern(k), plain(v))).collect();
                cells.sort_by_key(|(k, _)| *k);
                let e = Entity { id: label, etype: space.intern(etype), attrs: cells, row: 0, active: true, created_tick: tick, updated_tick: tick, revision: 1 };
                s.put_entity(space, e);
                s.availability.wrote(label);
            });
            Ok(vec![pending(
                "entity.created",
                &[&id],
                Value::map([("id", id.as_str().into()), ("type", etype.as_str().into()), ("attrs", Value::Map(attrs.clone().into()))]),
            )])
        }
        Op::SetAttr { entity, key, value } => {
            let label = active_entity(s, entity)?;
            let key_label = s.intern(key);
            // A declared attribute is written to its population's column; an undeclared one to the entity's
            // own pairs (crate::state).
            let new = plain(value);
            let old = s.set_attr_cell(label, key_label, new.clone());
            let e = s.entities.get_mut(label).expect("found above");
            e.updated_tick = tick;
            e.revision += 1;
            let names = s.labels.read();
            let previous = old.value_or_unknown(&names);
            let mut payload = Value::map([("entity", entity.as_str().into()), ("key", key.as_str().into()), ("value", value.clone()), ("previous", previous)]);
            if old != new {
                let change = nexus::Change { subject: label, field: key_label, old, new };
                if let Value::Map(fields) = &mut payload {
                    fields.insert(nexus::CHANGES_KEY.into(), Value::List(vec![change.to_value(&names)]));
                }
            }
            Ok(vec![pending("entity.attribute_set", &[entity], payload)])
        }
        Op::ArchiveEntity { entity, transfer_to } => {
            let label = active_entity(s, entity)?;
            let owned: Vec<Label> = s.accounts.iter().filter(|a| a.active && a.owner == label).map(|a| a.id).collect();
            let mut moves: Vec<(Label, Label, i64)> = Vec::new();
            {
                let space = s.labels.read();
                for aid in &owned {
                    let a = s.accounts.get(*aid).expect("listed above");
                    if a.lines.iter().any(|l| l.reserved.unwrap_or(0) > 0) {
                        return Err(precondition(format!("{} has active reservations", space.name(*aid))));
                    }
                    // The balances move in the order of the resources' names.
                    let mut held: Vec<(Label, i64)> = a.lines.iter().filter_map(|l| Some((l.resource, l.balance.filter(|q| *q > 0)?))).collect();
                    held.sort_by(|x, y| space.cmp_text(x.0, y.0));
                    moves.extend(held.into_iter().map(|(r, q)| (*aid, r, q)));
                }
            }
            let dest = match (moves.is_empty(), transfer_to) {
                (true, _) => None,
                (false, None) => return Err(precondition(format!("{entity} holds resources; transfer_to is required"))),
                (false, Some(t)) => {
                    let ta = active_account(s, t)?;
                    if ta.owner == label {
                        return Err(precondition("transfer_to must belong to another entity".into()));
                    }
                    Some((ta.id, t.clone()))
                }
            };
            let mut events = Vec::new();
            if let Some((dest, dest_text)) = dest {
                for (aid, r, q) in moves {
                    let (aid_text, r_text) = (s.name(aid), s.name(r));
                    let to = s.accounts.get(dest).expect("active above");
                    let nb = to.balance(r).checked_add(q).ok_or_else(|| precondition("balance overflow".into()))?;
                    for (account, balance) in [(dest, nb), (aid, 0)] {
                        s.accounts.change(account, r, |a| {
                            a.set_balance(r, balance, tick, expiry(defs, &r_text));
                            touch(a, tick);
                        });
                    }
                    events.push(pending(
                        "resource.transferred",
                        &[&*aid_text, dest_text.as_str()],
                        Value::map([
                            ("from", (&*aid_text).into()),
                            ("to", dest_text.as_str().into()),
                            ("resource", (&*r_text).into()),
                            ("quantity", q.into()),
                            ("reason", "archive".into()),
                        ]),
                    ));
                }
            }
            for aid in owned {
                s.accounts.deactivate(aid, tick);
            }
            let rels: Vec<Label> = s.relationships.iter().filter(|r| r.from == label || r.to == label).map(|r| r.id).collect();
            let labels = s.labels.clone();
            let space = labels.read();
            for rid in rels {
                let r = s.relationships.remove(&space, rid).expect("listed above");
                events.push(pending(
                    "relationship.removed",
                    &[space.name(rid), space.name(r.from), space.name(r.to)],
                    Value::map([("id", space.name(rid).into()), ("kind", space.name(r.kind).into()), ("reason", "archive".into())]),
                ));
            }
            let e = s.entities.get_mut(label).expect("active above");
            e.active = false;
            s.availability.wrote(label);
            e.updated_tick = tick;
            e.revision += 1;
            events.push(pending("entity.archived", &[entity], Value::map([("id", entity.as_str().into())])));
            Ok(events)
        }
        Op::CreateAccount { id, owner } => {
            let owner_label = active_entity(s, owner)?;
            let id = fresh_id(s, "account", id, |s, i| s.account(i).is_some())?;
            let labels = s.labels.clone();
            labels.write(|space| {
                let label = space.intern(&id);
                let a = Account { id: label, owner: owner_label, lines: Vec::new(), active: true, created_tick: tick, updated_tick: tick, revision: 1 };
                s.accounts.insert(space, label, a);
            });
            Ok(vec![pending("account.created", &[&id, owner], Value::map([("id", id.as_str().into()), ("owner", owner.as_str().into())]))])
        }
        Op::Produce { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let res = s.intern(resource);
            let a = active_account(s, account)?;
            let id = a.id;
            let nb = a.balance(res).checked_add(*quantity).ok_or_else(|| precondition("balance overflow".into()))?;
            if let Some(cap) = defs.get(resource).and_then(|d| d.max_per_account) {
                if nb > cap {
                    return Err(precondition(format!("{account} would exceed capacity {cap} for {resource}")));
                }
            }
            s.accounts.change(id, res, |a| {
                a.set_balance(res, nb, tick, expiry(defs, resource));
                touch(a, tick);
            });
            Ok(vec![pending("resource.produced", &[account], ledger_payload(account, resource, *quantity, nb))])
        }
        Op::Consume { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let res = s.intern(resource);
            let a = active_account(s, account)?;
            let id = a.id;
            let allow_debt = defs.get(resource).map_or(false, |d| d.allow_debt);
            if !allow_debt && a.available(res) < *quantity {
                return Err(insufficient(account, resource, *quantity, a.available(res)));
            }
            let nb = a.balance(res).checked_sub(*quantity).ok_or_else(|| precondition("balance underflow".into()))?;
            s.accounts.change(id, res, |a| {
                a.set_balance(res, nb, tick, expiry(defs, resource));
                touch(a, tick);
            });
            Ok(vec![pending("resource.consumed", &[account], ledger_payload(account, resource, *quantity, nb))])
        }
        Op::Transfer { from, to, resource, quantity } => Ok(vec![apply_transfer_leg(s, resources, defs, from, to, resource, *quantity, 0)?]),
        Op::TransferLegs(legs) => {
            let backup = s.accounts.clone();
            let mut out = Vec::with_capacity(legs.len());
            for (from, to, resource, quantity) in legs {
                match apply_transfer_leg(s, resources, defs, from, to, resource, *quantity, 0) {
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
            let res = s.intern(resource);
            let a = active_account(s, account)?;
            let id = a.id;
            if a.available(res) < *quantity {
                return Err(insufficient(account, resource, *quantity, a.available(res)));
            }
            let nr = a.reserved(res) + quantity;
            s.accounts.change(id, res, |a| {
                a.set_reserved(res, nr);
                touch(a, tick);
            });
            Ok(vec![pending("resource.reserved", &[account], ledger_payload(account, resource, *quantity, nr))])
        }
        Op::Release { account, resource, quantity } => {
            known_resource(resources, resource)?;
            let res = s.intern(resource);
            let a = active_account(s, account)?;
            let id = a.id;
            let held = a.reserved(res);
            if held < *quantity {
                return Err(precondition(format!("{account} reserves only {held} {resource}")));
            }
            s.accounts.change(id, res, |a| {
                a.set_reserved(res, held - quantity);
                touch(a, tick);
            });
            Ok(vec![pending("resource.released", &[account], ledger_payload(account, resource, *quantity, held - quantity))])
        }
        Op::Relate { id, kind, from, to, attrs } => {
            let from_label = active_entity(s, from)?;
            let to_label = active_entity(s, to)?;
            let id = fresh_id(s, "relationship", id, |s, i| s.relationship(i).is_some())?;
            let labels = s.labels.clone();
            labels.write(|space| {
                let label = space.intern(&id);
                let mut cells: Attrs = attrs.iter().map(|(k, v)| (space.intern(k), plain(v))).collect();
                cells.sort_by_key(|(k, _)| *k);
                let r = Relationship { id: label, kind: space.intern(kind), from: from_label, to: to_label, attrs: cells, created_tick: tick };
                s.relationships.insert(space, label, r);
            });
            Ok(vec![pending(
                "relationship.created",
                &[&id, from, to],
                Value::map([("id", id.as_str().into()), ("kind", kind.as_str().into()), ("from", from.as_str().into()), ("to", to.as_str().into())]),
            )])
        }
        Op::Unrelate { id } => {
            let label = s.label(id).filter(|l| s.relationships.contains(*l)).ok_or_else(|| unknown(id))?;
            let labels = s.labels.clone();
            let space = labels.read();
            let r = s.relationships.remove(&space, label).expect("found above");
            Ok(vec![pending(
                "relationship.removed",
                &[id, space.name(r.from), space.name(r.to)],
                Value::map([("id", id.as_str().into()), ("kind", space.name(r.kind).into()), ("reason", "unrelate".into())]),
            )])
        }
        Op::Domain { command, params } => crate::domain::apply(s, resources, defs, command, params, reason),
        Op::General { command, .. } => Err(NexusError::new(ErrorCode::Internal, format!("{command} reads the content's definitions: apply it with ops::apply_in"))),
        Op::Emit { event_type, payload, subjects, visibility } => {
            Ok(vec![Pending { event_type: event_type.clone(), subjects: subjects.clone(), payload: payload.clone(), visibility: visibility.clone() }])
        }
    }
}

/// `held` is zero for ordinary transfers. A settlement can spend its own reservation
/// and must retire it in the same transaction. All other holds stay funded.
pub(crate) fn apply_transfer_leg(
    s: &mut State,
    resources: &BTreeSet<String>,
    defs: &BTreeMap<String, crate::rules::ResourceDef>,
    from: &str,
    to: &str,
    resource: &str,
    quantity: i64,
    held: i64,
) -> Result<Pending> {
    let tick = s.tick;
    known_resource(resources, resource)?;
    if from == to {
        return Err(precondition("transfer endpoints must differ".into()));
    }
    let res = s.intern(resource);
    let f = active_account(s, from)?;
    let t = active_account(s, to)?;
    let (fid, tid) = (f.id, t.id);
    let allow_debt = defs.get(resource).map_or(false, |d| d.allow_debt);
    let reserved = f.reserved(res);
    if held > reserved {
        return Err(precondition(format!("{from} reserves only {reserved} {resource}")));
    }
    let uncovered = quantity - held.min(quantity);
    if (!allow_debt || reserved > held) && f.available(res) < uncovered {
        return Err(insufficient(from, resource, uncovered, f.available(res)));
    }
    let tb = t.balance(res).checked_add(quantity).ok_or_else(|| precondition("balance overflow".into()))?;
    if let Some(cap) = defs.get(resource).and_then(|d| d.max_per_account) {
        if tb > cap {
            return Err(precondition(format!("{to} would exceed capacity {cap} for {resource}")));
        }
    }
    let fb = f.balance(res).checked_sub(quantity).ok_or_else(|| precondition("balance underflow".into()))?;
    s.accounts.change(fid, res, |a| {
        a.set_balance(res, fb, tick, expiry(defs, resource));
        touch(a, tick);
    });
    s.accounts.change(tid, res, |a| {
        a.set_balance(res, tb, tick, expiry(defs, resource));
        touch(a, tick);
    });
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
    Value::map([("account", account.into()), ("resource", resource.into()), ("quantity", quantity.into()), ("balance", balance.into())])
}
