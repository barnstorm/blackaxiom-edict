//! Schema discovery: signatures of the core commands and the events they commit.
//!
//! This is the engine's own description of its operation surface, for tools that generate controls or
//! validate references. It describes; it does not enforce. Enforcement stays in `Op::parse` and `ops::apply`.
//! `tests/package.rs` checks every entry here against the behaviour of the real operations.

use crate::ext::DomainProfile;
use crate::ops::{COMMAND_TYPES, EMIT};
use nexus::Value;

/// Parameter kinds: `entity`, `account`, `resource`, `relationship` (existing identifiers), `new_id`
/// (optional identifier for the record being created), `entity_type`, `relationship_kind`, `event_type`,
/// `quantity` (positive integer), `string`, `value` (any typed value), `map`, `string_list`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: &'static str,
    pub kind: &'static str,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub command: &'static str,
    pub summary: &'static str,
    pub params: &'static [ParamSpec],
    /// Event types a successful application can commit. Empty for `core:emit`, whose type is a parameter.
    pub emits: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventSpec {
    pub event_type: &'static str,
    pub summary: &'static str,
    /// Payload fields as `(name, kind)`, using the parameter kinds plus `integer`.
    pub fields: &'static [(&'static str, &'static str)],
}

const fn req(name: &'static str, kind: &'static str) -> ParamSpec {
    ParamSpec { name, kind, required: true }
}

const fn opt(name: &'static str, kind: &'static str) -> ParamSpec {
    ParamSpec { name, kind, required: false }
}

const LEDGER: &[ParamSpec] = &[req("account", "account"), req("resource", "resource"), req("quantity", "quantity")];

pub const CORE_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        command: "core:create_entity",
        summary: "Create an entity of a type with initial attributes",
        params: &[opt("id", "new_id"), req("type", "entity_type"), opt("attrs", "map")],
        emits: &["entity.created"],
    },
    CommandSpec {
        command: "core:set_attr",
        summary: "Set one attribute of an entity",
        params: &[req("entity", "entity"), req("key", "string"), req("value", "value")],
        emits: &["entity.attribute_set"],
    },
    CommandSpec {
        command: "core:archive_entity",
        summary: "Archive an entity; its holdings move to another account",
        params: &[req("entity", "entity"), opt("transfer_to", "account")],
        emits: &["entity.archived", "resource.transferred", "relationship.removed"],
    },
    CommandSpec {
        command: "core:create_account",
        summary: "Open an account owned by an entity",
        params: &[opt("id", "new_id"), req("owner", "entity")],
        emits: &["account.created"],
    },
    CommandSpec { command: "core:produce", summary: "Add a quantity of a resource to an account", params: LEDGER, emits: &["resource.produced"] },
    CommandSpec { command: "core:consume", summary: "Remove a quantity of a resource from an account", params: LEDGER, emits: &["resource.consumed"] },
    CommandSpec {
        command: "core:transfer",
        summary: "Move a quantity of a resource between two accounts",
        params: &[req("from", "account"), req("to", "account"), req("resource", "resource"), req("quantity", "quantity")],
        emits: &["resource.transferred"],
    },
    CommandSpec { command: "core:reserve", summary: "Hold part of a balance so it cannot be spent", params: LEDGER, emits: &["resource.reserved"] },
    CommandSpec { command: "core:release", summary: "Release a held quantity", params: LEDGER, emits: &["resource.released"] },
    CommandSpec {
        command: "core:relate",
        summary: "Create a relationship of a kind between two entities",
        params: &[opt("id", "new_id"), req("kind", "relationship_kind"), req("from", "entity"), req("to", "entity"), opt("attrs", "map")],
        emits: &["relationship.created"],
    },
    CommandSpec {
        command: "core:unrelate",
        summary: "Remove a relationship",
        params: &[req("id", "relationship")],
        emits: &["relationship.removed"],
    },
    CommandSpec {
        command: EMIT,
        summary: "Commit an event of a declared type",
        params: &[req("event_type", "event_type"), opt("payload", "value"), opt("subjects", "string_list"), opt("visibility", "string")],
        emits: &[],
    },
];

const LEDGER_FIELDS: &[(&str, &str)] = &[("account", "account"), ("resource", "resource"), ("quantity", "integer"), ("balance", "integer")];

pub const CORE_EVENTS: &[EventSpec] = &[
    EventSpec { event_type: "entity.created", summary: "An entity was created", fields: &[("id", "entity"), ("type", "entity_type"), ("attrs", "map")] },
    EventSpec {
        event_type: "entity.attribute_set",
        summary: "An attribute changed",
        fields: &[("entity", "entity"), ("key", "string"), ("value", "value"), ("previous", "value")],
    },
    EventSpec { event_type: "entity.archived", summary: "An entity was archived", fields: &[("id", "entity")] },
    EventSpec { event_type: "account.created", summary: "An account was opened", fields: &[("id", "account"), ("owner", "entity")] },
    EventSpec { event_type: "resource.produced", summary: "A quantity was added to an account", fields: LEDGER_FIELDS },
    EventSpec { event_type: "resource.consumed", summary: "A quantity was removed from an account", fields: LEDGER_FIELDS },
    EventSpec {
        event_type: "resource.transferred",
        summary: "A quantity moved between accounts",
        fields: &[
            ("from", "account"),
            ("to", "account"),
            ("resource", "resource"),
            ("quantity", "integer"),
            ("from_balance", "integer"),
            ("to_balance", "integer"),
        ],
    },
    EventSpec { event_type: "resource.reserved", summary: "A quantity was put on hold (balance = total held)", fields: LEDGER_FIELDS },
    EventSpec { event_type: "resource.released", summary: "A held quantity was released (balance = total held)", fields: LEDGER_FIELDS },
    EventSpec {
        event_type: "relationship.created",
        summary: "A relationship was created",
        fields: &[("id", "relationship"), ("kind", "relationship_kind"), ("from", "entity"), ("to", "entity")],
    },
    EventSpec {
        event_type: "relationship.removed",
        summary: "A relationship was removed",
        fields: &[("id", "relationship"), ("kind", "relationship_kind"), ("reason", "string")],
    },
    EventSpec {
        event_type: "rule.failed",
        summary: "A rule's condition or effects failed; nothing it attempted was committed",
        fields: &[("rule", "string"), ("code", "string"), ("message", "string"), ("event", "string")],
    },
];

/// Event metadata readable through `event_field` on every event.
pub const EVENT_METADATA: &[(&str, &str)] =
    &[("$type", "event_type"), ("$tick", "integer"), ("$event_id", "string"), ("$actor_id", "entity"), ("$subjects", "string_list")];

pub fn command(command: &str) -> Option<&'static CommandSpec> {
    CORE_COMMANDS.iter().find(|c| c.command == command)
}

/// Events the society domain and the end-of-tick phase emit (spec 10-15, 9). Field kinds are `value` where the
/// payload carries record ids or mixed values.
pub const SOCIETY_EVENTS: &[EventSpec] = &[
    EventSpec { event_type: "authority.granted", summary: "Authority granted", fields: &[("id", "value"), ("effect", "value")] },
    EventSpec { event_type: "authority.revoked", summary: "Authority revoked", fields: &[("id", "value")] },
    EventSpec { event_type: "belief.updated", summary: "Belief updated", fields: &[("id", "value")] },
    EventSpec { event_type: "channel.created", summary: "Channel created", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.cancelled", summary: "Commitment cancelled", fields: &[("id", "value"), ("reason", "value")] },
    EventSpec { event_type: "commitment.expired", summary: "Commitment expired", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.fulfilled", summary: "Commitment fulfilled", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.proposed", summary: "Commitment proposed", fields: &[("id", "value")] },
    EventSpec { event_type: "dimension.defined", summary: "Dimension defined", fields: &[("id", "value")] },
    EventSpec { event_type: "fact.asserted", summary: "Fact asserted", fields: &[("id", "value"), ("kind", "value")] },
    EventSpec { event_type: "fact.corrected", summary: "Fact corrected", fields: &[("fact", "value"), ("correction", "value")] },
    EventSpec { event_type: "fact.defined", summary: "Fact defined", fields: &[("id", "value"), ("predicate", "value")] },
    EventSpec { event_type: "fact.updated", summary: "Fact updated", fields: &[("id", "value"), ("value", "value")] },
    EventSpec { event_type: "goal.completed", summary: "Goal completed", fields: &[("id", "value")] },
    EventSpec { event_type: "goal.expired", summary: "Goal expired", fields: &[("id", "value")] },
    EventSpec { event_type: "goal.set", summary: "Goal set", fields: &[("id", "value")] },
    EventSpec { event_type: "hold.placed", summary: "An entity was put under a hold that refuses named operations", fields: &[("id", "value"), ("entity", "value"), ("holder", "value")] },
    EventSpec { event_type: "hold.released", summary: "A hold was released by its holder", fields: &[("id", "value"), ("entity", "value")] },
    EventSpec { event_type: "individual.archived", summary: "Individual archived", fields: &[("id", "value")] },
    EventSpec { event_type: "individual.arrived", summary: "Individual arrived", fields: &[("individual", "value"), ("place", "value")] },
    EventSpec { event_type: "individual.availability_changed", summary: "Individual availability changed", fields: &[("id", "value"), ("status", "value")] },
    EventSpec { event_type: "individual.created", summary: "Individual created", fields: &[("id", "value")] },
    EventSpec { event_type: "individual.deactivated", summary: "Individual deactivated", fields: &[("id", "value")] },
    EventSpec { event_type: "individual.departed", summary: "Individual departed", fields: &[("individual", "value"), ("place", "value")] },
    EventSpec { event_type: "information.delivered", summary: "Information delivered", fields: &[("id", "value"), ("channel", "value"), ("recipient", "value"), ("fact", "value"), ("subject", "value"), ("predicate", "value"), ("value", "value"), ("sender", "value"), ("source", "value"), ("confidence", "value")] },
    EventSpec { event_type: "information.failed", summary: "Information failed", fields: &[("id", "value"), ("channel", "value")] },
    EventSpec { event_type: "information.transmitted", summary: "Information transmitted", fields: &[("id", "value"), ("delivery_tick", "value"), ("channel", "value"), ("sender", "value"), ("recipient", "value"), ("fact", "value")] },
    EventSpec { event_type: "institution.created", summary: "Institution created", fields: &[("id", "value")] },
    EventSpec { event_type: "institution.decided", summary: "Institution decided", fields: &[("institution", "value"), ("proposal", "value"), ("procedure", "value"), ("outcome", "value")] },
    EventSpec { event_type: "membership.ended", summary: "Membership ended", fields: &[("id", "value"), ("reason", "value")] },
    EventSpec { event_type: "membership.started", summary: "Membership started", fields: &[("id", "value")] },
    EventSpec { event_type: "office.created", summary: "Office created", fields: &[("id", "value")] },
    EventSpec { event_type: "office.filled", summary: "Office filled", fields: &[("office", "value"), ("individual", "value"), ("automatic", "value")] },
    EventSpec { event_type: "office.vacated", summary: "Office vacated", fields: &[("office", "value"), ("former_holder", "value"), ("reason", "value")] },
    EventSpec { event_type: "place.created", summary: "Place created", fields: &[("id", "value")] },
    EventSpec { event_type: "place.linked", summary: "Place linked", fields: &[("from", "value"), ("to", "value"), ("cost", "value")] },
    EventSpec { event_type: "relationship.dimension_changed", summary: "Relationship dimension changed", fields: &[("dimension", "value"), ("value", "value")] },
    EventSpec { event_type: "task.accepted", summary: "Task accepted", fields: &[("id", "value")] },
    EventSpec { event_type: "task.cancelled", summary: "Task cancelled", fields: &[("id", "value")] },
    EventSpec { event_type: "offer.opened", summary: "A place offers work (or offers it again)", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool")] },
    EventSpec { event_type: "offer.closed", summary: "A place stopped offering work to new takers", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool")] },
    EventSpec { event_type: "offer.taken", summary: "An individual took a slot in a place's offer", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool"), ("individual", "value")] },
    EventSpec { event_type: "offer.left", summary: "An individual gave up or finished a slot", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool"), ("individual", "value"), ("reason", "value")] },
    EventSpec { event_type: "task.created", summary: "Task created", fields: &[("id", "value")] },
    EventSpec { event_type: "task.expired", summary: "Task expired", fields: &[("id", "value")] },
    EventSpec { event_type: "task.resolved", summary: "Task resolved", fields: &[("id", "value"), ("result", "value")] },
    EventSpec { event_type: "world.condition_met", summary: "An end-of-tick content condition started holding", fields: &[("condition", "string"), ("terminal", "bool")] },
    EventSpec { event_type: "world.condition_cleared", summary: "An end-of-tick content condition stopped holding", fields: &[("condition", "string"), ("terminal", "bool")] },
];

pub fn event(event_type: &str) -> Option<&'static EventSpec> {
    CORE_EVENTS.iter().chain(SOCIETY_EVENTS.iter()).find(|e| e.event_type == event_type)
}

/// The whole catalog as a value: core command and event signatures, expression operators, the commands
/// that are only active in society profiles (names only), and the domain profiles.
pub fn catalog() -> Value {
    let strs = |l: &[&str]| Value::List(l.iter().map(|s| Value::from(*s)).collect());
    let commands = CORE_COMMANDS
        .iter()
        .map(|c| {
            Value::map([
                ("command", c.command.into()),
                ("summary", c.summary.into()),
                (
                    "params",
                    Value::List(
                        c.params
                            .iter()
                            .map(|p| Value::map([("name", p.name.into()), ("kind", p.kind.into()), ("required", p.required.into())]))
                            .collect(),
                    ),
                ),
                ("emits", strs(c.emits)),
            ])
        })
        .collect();
    let fields = |f: &[(&str, &str)]| Value::List(f.iter().map(|(n, k)| Value::map([("name", (*n).into()), ("kind", (*k).into())])).collect());
    let events = CORE_EVENTS
        .iter()
        .map(|e| Value::map([("type", e.event_type.into()), ("summary", e.summary.into()), ("fields", fields(e.fields))]))
        .collect();
    let society: Vec<&str> = COMMAND_TYPES.iter().copied().filter(|c| crate::domain::is_command(c)).collect();
    Value::map([
        ("engine_version", crate::state::ENGINE_VERSION.into()),
        ("commands", Value::List(commands)),
        ("events", Value::List(events)),
        ("event_metadata", fields(EVENT_METADATA)),
        ("operators", strs(&crate::rules::OPS)),
        ("society_commands", strs(&society)),
        (
            "profiles",
            Value::List(
                DomainProfile::ALL
                    .iter()
                    .map(|p| Value::map([("id", p.as_str().into()), ("society", p.supports_society().into())]))
                    .collect(),
            ),
        ),
    ])
}
