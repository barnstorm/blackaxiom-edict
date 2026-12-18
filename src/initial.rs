//! The initial records of a world package: what exists and what is true at the start, as data (spec 21:
//! `create_world` takes "configuration, seed, initial records"; spec 7: the record collections).
//!
//! A package says its initial state one of two ways, and the two come to the same world:
//! - `setup`: the ordered commands the engine runs at tick 1, which every package had before;
//! - `initial_records`: the records themselves, by collection, each saying what it is. An account says what it
//!   holds, a fact says what is true, an office says who holds it. No command is named and nothing is ordered
//!   across collections: any world code could read the same records and bring about the same world (AGENTS.md
//!   rule 1).
//!
//! The engine lowers the records to the commands a setup list would hold: one collection at a time, in an order
//! that keeps what depends on something after it, each record under the operation id `initial:<collection>:<key>`
//! where the key is the record's `id` or the parameters that identify it. The commands run before `setup`, through
//! the same validation as any command, so the state hash and the events are those of the setup list an author
//! would write. Nothing here changes what a command means: a record uses the command's own parameter names, so
//! it names a shared symbol exactly where the command does ([`crate::WorldPackage::references`]).
//!
//! What the data form does not say stays in `setup`: a content action done at the start (it has an actor), an
//! event emitted before the first tick, a change made to a record after it was created, work scheduled for a
//! later tick.

use crate::ops::Op;
use crate::schema;
use crate::state::bad;
use nexus::{ErrorCode, Intent, NexusError, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The issuer the engine submits the records' commands under. A world that restricts issuers must admit it.
pub const INITIAL_ISSUER: &str = "host:initial_records";

/// One collection of initial records: its entries lower to `command`, and `key` names the fields that identify
/// one entry (its `id`, or the parameters that together do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitialCollection {
    pub collection: &'static str,
    pub command: &'static str,
    pub key: &'static [&'static str],
}

const fn c(collection: &'static str, command: &'static str, key: &'static [&'static str]) -> InitialCollection {
    InitialCollection { collection, command, key }
}

/// The collections of the initial records and the command each lowers to, in the order the commands run: what
/// depends on nothing comes first (entities and places), and what depends on those comes after (an account
/// after its owner, a membership after its institution and individual, an appointment after its membership, a
/// belief after its fact). Within a collection the entries run as written (a parent place before its child).
/// The names are spec 7's where it has them (`entities`, `places`, `place_links`, `institutions`, `offices`,
/// `appointments`, `memberships`, `relationships`, `accounts`, `facts`, `beliefs`, `goals`, `commitments`,
/// `external_tasks`), spec 8's `individuals`, and the engine's own collections for the rest: grants (10.4),
/// dimension definitions and values (11.1), fact definitions (13.1), channels (13.3), offers and holds, and Addendum
/// 01's collection instances, active rule instances and procedure windows.
pub const INITIAL_COLLECTIONS: &[InitialCollection] = &[
    c("entities", "core:create_entity", &["id"]),
    c("places", "core:create_place", &["id"]),
    c("place_links", "core:link_places", &["from", "to"]),
    c("individuals", "core:create_individual", &["id"]),
    c("institutions", "core:create_institution", &["id"]),
    c("memberships", "core:add_member", &["institution", "individual"]),
    c("offices", "core:create_office", &["id"]),
    c("appointments", "core:appoint", &["office", "individual"]),
    c("accounts", "core:create_account", &["id"]),
    c("relationships", "core:relate", &["id"]),
    c("dimensions", "core:define_dimension", &["name"]),
    c("relationship_dimensions", "core:set_dimension", &["from", "to", "dimension"]),
    c("fact_definitions", "core:define_fact", &["predicate"]),
    c("facts", "core:assert_fact", &["id"]),
    c("beliefs", "core:set_belief", &["holder", "fact"]),
    c("goals", "core:set_goal", &["individual", "name"]),
    c("commitments", "core:create_commitment", &["id"]),
    c("authority_grants", "core:grant_authority", &["id"]),
    c("channels", "core:create_channel", &["id"]),
    c("offers", "core:offer_work", &["id"]),
    c("holds", "core:place_hold", &["id"]),
    c("external_tasks", "core:create_external_task", &["id"]),
    // Addendum 01's general-purpose state (`crate::general`): collection instances after the records they hold,
    // rule instances after their sources and targets, and windows last.
    c("collections", "core:create_collection", &["id"]),
    c("active_rules", "core:activate_rule", &["id"]),
    c("windows", "core:open_window", &["id"]),
];

/// Fields of an entry that are not a parameter of its command but say more about the record: an account's
/// `balances` (what it holds: one `core:produce` per resource) and a commitment's `status` (a transition after
/// it is proposed).
const DATA_FIELDS: &[(&str, &str)] = &[("accounts", "balances"), ("commitments", "status")];

/// The states a commitment may be declared in. `fulfilled` is history: it is reached by settling it.
const COMMITMENT_STATES: &[&str] = &["proposed", "accepted", "breached", "cancelled", "expired"];

fn spec_of(collection: &str) -> Result<&'static InitialCollection> {
    INITIAL_COLLECTIONS.iter().find(|c| c.collection == collection).ok_or_else(|| bad(&format!("unknown initial records collection {collection:?}")))
}

fn located(collection: &str, key: &str, e: NexusError) -> NexusError {
    NexusError::new(e.code, format!("initial_records/{collection}/{key}: {}", e.message))
}

/// The key that identifies one entry: its `id` fields, joined by `:`. `Err` when one is missing or not text.
pub fn key_of(spec: &InitialCollection, entry: &Value) -> Result<String> {
    // A belief about a proposition has no fact: its key is the holder and the proposition's subject and predicate.
    if spec.collection == "beliefs" && entry.get("fact").is_none() {
        let proposition = entry.get("proposition").ok_or_else(|| bad("beliefs must name holder, fact"))?;
        let part = |k: &str| proposition.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| bad(&format!("a proposition names its {k}")));
        return Ok(format!("{}:{}:{}", part("holder")?, part("subject")?, part("predicate")?));
    }
    spec.key
        .iter()
        .map(|k| entry.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| bad(&format!("{} must name {}", spec.collection, spec.key.join(", ")))))
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join(":"))
}

/// The commands one entry lowers to: `(suffix of the operation id, command, parameters)`, in order. `key` is the
/// entry's key as [`key_of`] gives it. Each command is checked for shape with its parser, so a malformed record
/// is refused when it is read.
fn entry_commands(spec: &InitialCollection, key: &str, entry: &Value) -> Result<Vec<(String, &'static str, Value)>> {
    let m = entry.as_map().ok_or_else(|| located(spec.collection, key, bad("an entry must be an object")))?;
    let data_fields: Vec<&str> = DATA_FIELDS.iter().filter(|(c, _)| *c == spec.collection).map(|(_, f)| *f).collect();
    let command = schema::command(spec.command).expect("every collection lowers to a catalogued command");
    let fail = |m: &str| located(spec.collection, key, bad(m));
    for field in m.keys() {
        if !command.params.iter().any(|p| p.name == field.as_str()) && !data_fields.contains(&field.as_str()) {
            return Err(fail(&format!("unknown field {field:?}: a {} holds {}", spec.collection, command.params.iter().map(|p| p.name).chain(data_fields.iter().copied()).collect::<Vec<_>>().join(", "))));
        }
    }
    let mut params = m.clone();
    for f in &data_fields {
        params.remove(*f);
    }
    let params = Value::Map(params.into());
    Op::parse(spec.command, &params).map_err(|e| located(spec.collection, key, e))?;
    let mut out = vec![(key.to_string(), spec.command, params)];
    match spec.collection {
        "accounts" => {
            if let Some(b) = entry.get("balances") {
                let b = b.as_map().ok_or_else(|| fail("balances must be an object of resource to quantity"))?;
                for (resource, q) in b {
                    match q {
                        // The account's key is its id.
                        Value::Int(q) if *q > 0 => out.push((
                            format!("{key}:{resource}"),
                            "core:produce",
                            Value::map([("account", Value::from(key)), ("resource", resource.as_str().into()), ("quantity", (*q).into())]),
                        )),
                        Value::Int(0) => {}
                        _ => return Err(fail(&format!("balances.{resource} must be a positive integer (an opening balance of 0 is left out)"))),
                    }
                }
            }
        }
        "commitments" => {
            match entry.get("status") {
                None | Some(Value::Null) => {}
                Some(Value::Str(st)) if st == "proposed" => {}
                Some(Value::Str(st)) if COMMITMENT_STATES.contains(&st.as_str()) => {
                    let to = Value::map([("commitment", Value::from(key)), ("to", Value::from(st.as_str()))]);
                    Op::parse("core:transition_commitment", &to).map_err(|e| located(spec.collection, key, e))?;
                    out.push((format!("{key}:{st}"), "core:transition_commitment", to));
                }
                Some(Value::Str(st)) => {
                    return Err(fail(&format!(
                        "status must be one of {} (a fulfilled commitment is history: it is reached with core:settle_commitment), not {st:?}",
                        COMMITMENT_STATES.join(", ")
                    )))
                }
                Some(_) => return Err(fail("status must be a commitment state")),
            }
        }
        _ => {}
    }
    Ok(out)
}

/// The initial records of a world package, by collection. Built by [`InitialRecords::from_value`] or
/// [`InitialRecords::add`], either of which refuses an entry that is not a well-shaped record, so
/// [`InitialRecords::commands`] cannot fail.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialRecords {
    collections: BTreeMap<String, Vec<Value>>,
    /// The keys derivable from the stored entries of each collection (SCALE-1 part A): what
    /// `insert`'s duplicate check consults instead of deriving every stored key per add. A pure
    /// function of `collections` -- an entry whose key cannot be derived is stored with no key
    /// here, exactly as the scan it replaces would not have found it. Never written out.
    keys: BTreeMap<&'static str, BTreeSet<String>>,
}

impl InitialRecords {
    pub fn new() -> InitialRecords {
        InitialRecords::default()
    }

    /// True when no collection has an entry. An empty section is left out of the package document and its hash.
    pub fn is_empty(&self) -> bool {
        self.collections.values().all(Vec::is_empty)
    }

    /// The collections that have entries, in the order their commands run.
    pub fn collections(&self) -> impl Iterator<Item = &'static str> + '_ {
        INITIAL_COLLECTIONS.iter().filter(|c| !self.entries(c.collection).is_empty()).map(|c| c.collection)
    }

    pub fn entries(&self, collection: &str) -> &[Value] {
        self.collections.get(collection).map_or(&[], Vec::as_slice)
    }

    /// Adds one entry to `collection`, under the same checks as [`InitialRecords::from_value`]. Returns its key.
    pub fn add(&mut self, collection: &str, entry: Value) -> Result<String> {
        let spec = spec_of(collection)?;
        let key = key_of(spec, &entry).map_err(|e| NexusError::new(e.code, format!("initial_records/{collection}: {}", e.message)))?;
        self.insert(spec, &key, entry)
    }

    fn insert(&mut self, spec: &'static InitialCollection, key: &str, entry: Value) -> Result<String> {
        entry_commands(spec, key, &entry)?;
        {
            let keys = self.keys.entry(spec.collection).or_default();
            if keys.contains(key) {
                return Err(located(spec.collection, key, bad(&format!("{key} already exists in {}", spec.collection))));
            }
            // The set holds what the scan compared: the entries' own derivable keys. An entry whose key
            // cannot be derived goes into the collection with nothing here, and no later key finds it.
            if let Ok(derived) = key_of(spec, &entry) {
                keys.insert(derived);
            }
        }
        self.collections.entry(spec.collection.to_string()).or_default().push(entry);
        Ok(key.to_string())
    }

    /// Reads the section: an object of collection to list of entries. An unknown collection, a non-object entry,
    /// an unknown field, a missing identifying field or a malformed parameter is refused with the entry's place,
    /// `initial_records/<collection>/<key>`. Empty collections are not kept.
    pub fn from_value(v: &Value) -> Result<InitialRecords> {
        let m = v.as_map().ok_or_else(|| bad("initial_records must be an object of collection to list of records"))?;
        let mut out = InitialRecords::new();
        for (collection, entries) in m {
            let list = entries.as_list().ok_or_else(|| bad(&format!("initial_records/{collection} must be a list of records")))?;
            for (i, entry) in list.iter().enumerate() {
                let spec = spec_of(collection)?;
                // An entry whose identifying field is missing has no key; its number in the list names it.
                let key = key_of(spec, entry).unwrap_or_else(|_| format!("#{i}"));
                out.insert(spec, &key, entry.clone())?;
            }
        }
        Ok(out)
    }

    pub fn to_value(&self) -> Value {
        Value::Map(self.collections.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.into(), Value::List(v.clone()))).collect())
    }

    /// The commands the records lower to, in order: one per record, and one more for each opening balance and
    /// each commitment state. Each is `initial:<collection>:<key>`, submitted by [`INITIAL_ISSUER`].
    pub fn commands(&self) -> Vec<Intent> {
        let mut out = Vec::new();
        for spec in INITIAL_COLLECTIONS {
            for entry in self.entries(spec.collection) {
                let key = key_of(spec, entry).expect("an entry is checked when it is added");
                for (key, command, params) in entry_commands(spec, &key, entry).expect("an entry is checked when it is added") {
                    out.push(Intent {
                        operation_id: format!("initial:{}:{key}", spec.collection),
                        issuer_id: INITIAL_ISSUER.into(),
                        actor_ref: None,
                        action_type: command.into(),
                        schema_version: 1,
                        effective_tick: None,
                        expected_revisions: Default::default(),
                        execution_epoch: None,
                        parameters: params,
                    });
                }
            }
        }
        out
    }

    /// The operation ids of [`InitialRecords::commands`].
    pub fn operation_ids(&self) -> BTreeSet<String> {
        self.commands().into_iter().map(|c| c.operation_id).collect()
    }

    /// The collections whose command is a society command, which a world without the society refuses.
    pub fn society_collections(&self) -> Vec<&'static str> {
        INITIAL_COLLECTIONS.iter().filter(|c| crate::domain::is_command(c.command) && !self.entries(c.collection).is_empty()).map(|c| c.collection).collect()
    }

    /// Checks the records against what `profile` activates (spec E2: an inactive module rejects its operations
    /// with `MISSING_CAPABILITY`).
    pub fn check_profile(&self, profile: &crate::DomainProfile) -> Result<()> {
        for collection in self.society_collections() {
            if !profile.supports_society() {
                let command = spec_of(collection)?.command;
                return Err(NexusError::new(
                    ErrorCode::MissingCapability,
                    format!("profile {} does not activate society command {command} (initial_records/{collection})", profile.as_str()),
                ));
            }
        }
        Ok(())
    }
}
