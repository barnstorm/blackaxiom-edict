//! Schema discovery: signatures of the core commands and the events they commit.
//!
//! This is the engine's own description of its operation surface, for tools that generate controls or
//! validate references. It describes; it does not enforce. Enforcement stays in `Op::parse` and `ops::apply`.
//! `tests/package.rs` checks every entry here against the behaviour of the real operations.

use crate::ext::DomainProfile;
use crate::ops::{COMMAND_TYPES, EMIT};
use nexus::ownership::family;
use nexus::{SymbolKind, Value};

/// Parameter kinds: `entity`, `account`, `resource`, `relationship` (existing identifiers), `new_id`
/// (optional identifier for the record being created), `entity_type`, `relationship_kind`, `event_type`,
/// `quantity` (positive integer), `string`, `value` (any typed value), `map`, `string_list`.
///
/// The society commands add: `individual` and `record` (the identifier of an existing individual, or of another
/// domain record such as a place, an office or a fact), `integer`, `bool`, `predicate` (the predicate of a
/// fact), `dimension` (a relationship dimension), `capability_list`, `action` and `action_list` (a command
/// type or a content action; `*` is every operation), `authority_scope`, `attribute_map` (an object keyed by
/// attribute name), `expression` (a typed expression tree) and `reservation_list` (objects with `account`,
/// `resource` and `quantity`).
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
    /// The shared state families (`nexus::ownership::family`) a successful application can change: its `authority`
    /// in the shared vocabulary (NEXUS 7: "Register ownership of each mutable field family and operation type"; NEXUS
    /// 15: the registry's action signatures), by which a composition judges who may ask for it. The record collections
    /// each family covers are [`crate::vocabulary::RECORD_FAMILIES`]; the journal events every command commits are
    /// `world.history` and are not listed, except for `core:emit`, which changes nothing else.
    pub writes: &'static [&'static str],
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
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:set_attr",
        summary: "Set one attribute of an entity",
        params: &[req("entity", "entity"), req("key", "string"), req("value", "value")],
        emits: &["entity.attribute_set"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:archive_entity",
        summary: "Archive an entity; its holdings move to another account",
        params: &[req("entity", "entity"), opt("transfer_to", "account")],
        emits: &["entity.archived", "resource.transferred", "relationship.removed"],
        writes: &[family::ENTITIES, family::RESOURCES, family::RELATIONSHIPS],
    },
    CommandSpec {
        command: "core:create_account",
        summary: "Open an account owned by an entity",
        params: &[opt("id", "new_id"), req("owner", "entity")],
        emits: &["account.created"],
        writes: &[family::RESOURCES],
    },
    CommandSpec { command: "core:produce", summary: "Add a quantity of a resource to an account", params: LEDGER, emits: &["resource.produced"], writes: &[family::RESOURCES] },
    CommandSpec { command: "core:consume", summary: "Remove a quantity of a resource from an account", params: LEDGER, emits: &["resource.consumed"], writes: &[family::RESOURCES] },
    CommandSpec {
        command: "core:transfer",
        summary: "Move a quantity of a resource between two accounts",
        params: &[req("from", "account"), req("to", "account"), req("resource", "resource"), req("quantity", "quantity")],
        emits: &["resource.transferred"],
        writes: &[family::RESOURCES],
    },
    CommandSpec { command: "core:reserve", summary: "Hold part of a balance so it cannot be spent", params: LEDGER, emits: &["resource.reserved"], writes: &[family::RESOURCES] },
    CommandSpec { command: "core:release", summary: "Release a held quantity", params: LEDGER, emits: &["resource.released"], writes: &[family::RESOURCES] },
    CommandSpec {
        command: "core:relate",
        summary: "Create a relationship of a kind between two entities",
        params: &[opt("id", "new_id"), req("kind", "relationship_kind"), req("from", "entity"), req("to", "entity"), opt("attrs", "map")],
        emits: &["relationship.created"],
        writes: &[family::RELATIONSHIPS],
    },
    CommandSpec {
        command: "core:unrelate",
        summary: "Remove a relationship",
        params: &[req("id", "relationship")],
        emits: &["relationship.removed"],
        writes: &[family::RELATIONSHIPS],
    },
    CommandSpec {
        command: EMIT,
        summary: "Commit an event of a declared type",
        params: &[req("event_type", "event_type"), opt("payload", "value"), opt("subjects", "string_list"), opt("visibility", "string")],
        emits: &[],
        writes: &[family::HISTORY],
    },
];

const LEDGER_FIELDS: &[(&str, &str)] = &[("account", "account"), ("resource", "resource"), ("quantity", "integer"), ("balance", "integer")];

pub const CORE_EVENTS: &[EventSpec] = &[
    EventSpec { event_type: "entity.created", summary: "An entity was created", fields: &[("id", "entity"), ("type", "entity_type"), ("attrs", "map")] },
    EventSpec {
        event_type: "entity.attribute_set",
        summary: "An attribute changed",
        fields: &[("entity", "entity"), ("key", "string"), ("value", "value"), ("previous", "value"), ("changes", "change_list")],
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
    EventSpec { event_type: "resource.expired", summary: "A quantity reached its expiry and left the account (balance = what is left)", fields: LEDGER_FIELDS },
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
    EventSpec {
        event_type: "module.effect_failed",
        summary: "An effect a module asked for failed; nothing it attempted was committed",
        fields: &[("module", "string"), ("command", "string"), ("code", "string"), ("message", "string")],
    },
    EventSpec {
        event_type: "diagnostic.reactions_deferred",
        summary: "The reaction limit was reached; the remaining reactions run on a later tick",
        fields: &[("deferred", "integer"), ("reason", "string")],
    },
];

/// Event metadata readable through `event_field` on every event.
pub const EVENT_METADATA: &[(&str, &str)] =
    &[("$type", "event_type"), ("$tick", "integer"), ("$event_id", "string"), ("$actor_id", "entity"), ("$subjects", "string_list")];

/// The signature of a core, society or general command.
pub fn command(command: &str) -> Option<&'static CommandSpec> {
    CORE_COMMANDS.iter().chain(SOCIETY_COMMANDS.iter()).chain(GENERAL_COMMANDS.iter()).find(|c| c.command == command)
}

const INDIVIDUAL: &[ParamSpec] = &[req("individual", "individual")];
const TASK: &[ParamSpec] = &[req("task", "record")];

/// Signatures of the commands of the society domain (spec 8 to 15, 19), in the order of `domain::DOMAIN_COMMANDS`.
/// `tests/catalog.rs` checks the required parameters against `domain::check`.
pub const SOCIETY_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        command: "core:create_individual",
        summary: "Create an individual, optionally at a place",
        params: &[
            opt("id", "new_id"),
            req("display_name", "string"),
            opt("place", "record"),
            opt("capabilities", "capability_list"),
            opt("attributes", "attribute_map"),
            opt("dispositions", "map"),
            opt("needs", "map"),
            opt("tags", "string_list"),
        ],
        emits: &["entity.created", "individual.created"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:set_availability",
        summary: "Make an individual active or unavailable",
        params: &[req("individual", "individual"), req("status", "string")],
        emits: &["individual.availability_changed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:relocate_individual",
        summary: "Move an individual to an adjacent place",
        params: &[req("individual", "individual"), req("place", "record"), opt("force", "bool")],
        emits: &["offer.left", "individual.departed", "individual.arrived"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:deactivate_individual",
        summary: "Deactivate an individual and end what depends on it",
        params: INDIVIDUAL,
        emits: &["commitment.cancelled", "task.cancelled", "resource.released", "action.interrupted", "action.completed", "action.failed", "office.vacated", "membership.ended", "offer.left", "individual.departed", "individual.deactivated"],
        writes: &[family::ENTITIES, family::RESOURCES, family::MEMBERSHIPS, family::OFFICES, family::HISTORY],
    },
    CommandSpec {
        command: "core:archive_individual",
        summary: "Archive an inactive individual; its holdings move to another account",
        params: &[req("individual", "individual"), opt("deactivate", "bool"), opt("transfer_to", "account")],
        emits: &[
            "commitment.cancelled",
            "task.cancelled",
            "office.vacated",
            "membership.ended",
            "offer.left",
            "individual.departed",
            "individual.deactivated",
            "resource.transferred",
            "relationship.removed",
            "entity.archived",
            "individual.archived",
        ],
        writes: &[family::ENTITIES, family::RESOURCES, family::RELATIONSHIPS, family::MEMBERSHIPS, family::OFFICES, family::HISTORY],
    },
    CommandSpec {
        command: "core:create_place",
        summary: "Create a place, optionally inside another",
        params: &[opt("id", "new_id"), req("name", "string"), opt("parent", "record"), opt("capacity", "integer"), opt("policies", "map"), opt("conditions", "map"), opt("visibility", "string"), opt("place_type", "string"), opt("tags", "string_list"), opt("affordances", "action_list"), opt("hazards", "string_list")],
        emits: &["place.created"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:set_place",
        summary: "Update a place's policies, access, conditions and visibility",
        params: &[req("place", "record"), opt("capacity", "integer"), opt("policies", "map"), opt("conditions", "map"), opt("visibility", "string"), opt("place_type", "string"), opt("tags", "string_list"), opt("affordances", "action_list"), opt("hazards", "string_list")],
        emits: &["place.changed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:link_places",
        summary: "Link two places with a travel cost, availability and access conditions",
        params: &[req("from", "record"), req("to", "record"), opt("cost", "integer"), opt("bidirectional", "bool"), opt("available", "bool"), opt("access", "map"), opt("visibility", "string"), opt("distance", "integer"), opt("duration", "integer"), opt("risk", "integer")],
        emits: &["place.linked"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:set_place_link",
        summary: "Update a directed place link's cost, availability, access or visibility",
        params: &[req("from", "record"), req("to", "record"), opt("cost", "integer"), opt("available", "bool"), opt("access", "map"), opt("visibility", "string"), opt("distance", "integer"), opt("duration", "integer"), opt("risk", "integer")],
        emits: &["place.link_changed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:unlink_places",
        summary: "Remove a directed place link",
        params: &[req("from", "record"), req("to", "record"), opt("bidirectional", "bool")],
        emits: &["place.unlinked"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:create_institution",
        summary: "Create an institution with a charter",
        params: &[opt("id", "new_id"), req("name", "string"), opt("charter", "map")],
        emits: &["institution.created"],
        writes: &[family::INSTITUTIONS],
    },
    CommandSpec {
        command: "core:add_member",
        summary: "Make an individual a member of an institution",
        params: &[req("institution", "record"), req("individual", "individual"), opt("weight", "integer")],
        emits: &["membership.started"],
        writes: &[family::MEMBERSHIPS],
    },
    CommandSpec {
        command: "core:remove_member",
        summary: "End a membership and vacate the offices it held",
        params: &[req("institution", "record"), req("individual", "individual")],
        emits: &["office.vacated", "membership.ended"],
        writes: &[family::MEMBERSHIPS, family::OFFICES],
    },
    CommandSpec {
        command: "core:create_office",
        summary: "Create an office of an institution; its appointment procedure is its own, else the charter's appointment_procedure, else automatic when auto_appoint is set",
        params: &[
            opt("id", "new_id"),
            req("institution", "record"),
            req("title", "string"),
            opt("required_capabilities", "capability_list"),
            opt("auto_appoint", "bool"),
            opt("appointment_procedure", "string"),
            opt("appointment_expires_ticks", "integer"),
        ],
        emits: &["office.created"],
        writes: &[family::OFFICES],
    },
    CommandSpec {
        command: "core:appoint",
        summary: "Appoint a member to a vacant office, on account of the command's cause_event_id; closes an open appointment question",
        params: &[req("office", "record"), req("individual", "individual")],
        emits: &["office.filled", "task.cancelled"],
        writes: &[family::OFFICES, family::HISTORY],
    },
    CommandSpec { command: "core:vacate_office", summary: "Vacate an office", params: &[req("office", "record")], emits: &["office.vacated"], writes: &[family::OFFICES] },
    CommandSpec {
        command: "core:grant_authority",
        summary: "Allow or deny an operation to an individual, an institution or an office",
        params: &[
            opt("id", "new_id"),
            req("subject", "record"),
            req("action", "action"),
            req("effect", "string"),
            opt("grantor", "record"),
            opt("scope", "authority_scope"),
            opt("valid_from", "integer"),
            opt("valid_until", "integer"),
            opt("revocation_conditions", "string_list"),
        ],
        emits: &["authority.granted"],
        writes: &[family::CAPABILITIES],
    },
    CommandSpec { command: "core:revoke_authority", summary: "Revoke a grant of authority: the host, or the grantor when a revoker is named", params: &[req("grant", "record"), opt("revoker", "record")], emits: &["authority.revoked"], writes: &[family::CAPABILITIES] },
    CommandSpec {
        command: "core:institution_decide",
        summary: "Decide a proposal by the procedure of the institution",
        params: &[req("institution", "record"), req("proposal", "string"), opt("procedure", "string"), opt("votes", "map"), opt("expires_tick", "integer"), opt("late_results", "string")],
        emits: &["institution.decided", "task.created"],
        writes: &[family::INSTITUTIONS, family::HISTORY],
    },
    CommandSpec {
        command: "core:create_commitment",
        summary: "Propose that one individual owes another a quantity of a resource",
        params: &[opt("id", "new_id"), req("debtor", "individual"), req("creditor", "individual"), req("resource", "resource"), req("quantity", "quantity"), opt("due_tick", "integer"), opt("reservations", "reservation_list")],
        emits: &["resource.reserved", "commitment.proposed"],
        writes: &[family::RESOURCES],
    },
    CommandSpec {
        command: "core:transition_commitment",
        summary: "Move a commitment to accepted, breached, cancelled or expired",
        params: &[req("commitment", "record"), req("to", "string")],
        emits: &["resource.released", "commitment.accepted", "commitment.breached", "commitment.cancelled", "commitment.expired"],
        writes: &[family::RESOURCES],
    },
    CommandSpec {
        command: "core:settle_commitment",
        summary: "Fulfil an accepted commitment by transferring what is owed",
        params: &[req("commitment", "record"), req("from_account", "account"), req("to_account", "account")],
        emits: &["resource.transferred", "resource.released", "commitment.fulfilled"],
        writes: &[family::RESOURCES],
    },
    CommandSpec {
        command: "core:define_fact",
        summary: "Define a predicate: its cardinality, whether its facts are current or historical, and the observer policy that reads them (everyone when none is named)",
        params: &[req("predicate", "predicate"), opt("cardinality", "string"), opt("kind", "string"), opt("visibility", "string")],
        emits: &["fact.defined"],
        writes: &[family::FACTS],
    },
    CommandSpec {
        command: "core:assert_fact",
        summary: "Assert a fact about a subject, or a correction of an earlier fact; read by its own observer policy, else that of the fact it corrects, else its definition's",
        params: &[
            opt("id", "new_id"),
            req("subject", "string"),
            req("predicate", "predicate"),
            opt("value", "value"),
            opt("kind", "string"),
            opt("valid_from", "integer"),
            opt("valid_until", "integer"),
            opt("source_event", "string"),
            opt("corrects", "record"),
            opt("visibility", "string"),
        ],
        emits: &["fact.asserted", "fact.corrected"],
        writes: &[family::FACTS],
    },
    CommandSpec { command: "core:update_fact", summary: "Change the value of a current fact", params: &[req("fact", "record"), opt("value", "value")], emits: &["fact.updated"], writes: &[family::FACTS] },
    CommandSpec {
        command: "core:set_belief",
        summary: "Record how strongly an individual believes a fact, or a proposition it names (subject, predicate, value)",
        params: &[req("holder", "individual"), opt("fact", "record"), opt("proposition", "map"), req("confidence", "integer"), opt("mode", "string"), opt("source", "string"), opt("channel", "string")],
        emits: &["belief.updated"],
        writes: &[family::BELIEFS],
    },
    CommandSpec {
        command: "core:set_beliefs",
        summary: "Record several beliefs of one holder as one command (a fact or a proposition, a confidence, a source and a channel each)",
        params: &[req("holder", "individual"), req("beliefs", "belief_list")],
        emits: &["beliefs.updated"],
        writes: &[family::BELIEFS],
    },
    CommandSpec {
        command: "core:create_channel",
        summary: "Create an information channel with a delay and a reliability",
        params: &[req("id", "new_id"), opt("delay", "integer"), opt("reliability", "integer"), opt("senders", "string_list"), opt("recipients", "string_list")],
        emits: &["channel.created"],
        writes: &[family::FACTS],
    },
    CommandSpec {
        command: "core:transmit_information",
        summary: "Send a fact to an individual over a channel",
        params: &[req("channel", "record"), req("sender", "individual"), req("recipient", "individual"), req("fact", "record"), opt("confidence", "integer"), opt("source", "string")],
        emits: &["information.transmitted"],
        writes: &[family::FACTS],
    },
    CommandSpec {
        command: "core:set_dimension",
        summary: "Set one dimension of the relationship from one individual to another (clamped to its bounds; the event records the earlier value and the change applied)",
        params: &[req("from", "individual"), req("to", "individual"), req("dimension", "dimension"), req("value", "integer")],
        emits: &["relationship.dimension_changed"],
        writes: &[family::RELATIONSHIPS],
    },
    CommandSpec {
        command: "core:define_dimension",
        summary: "Define a relationship dimension: its bounds, initial value and decay",
        params: &[req("name", "dimension"), opt("min", "integer"), opt("max", "integer"), opt("initial", "integer"), opt("decay", "integer")],
        emits: &["dimension.defined"],
        writes: &[family::RELATIONSHIPS],
    },
    CommandSpec {
        command: "core:set_goal",
        summary: "Give an individual a goal, with an optional completion condition; status cancelled ends it (an authorised update from the actor's agency)",
        params: &[req("individual", "individual"), req("name", "string"), opt("weight", "integer"), opt("priority", "integer"), opt("deadline_tick", "integer"), opt("condition", "expression"), opt("status", "string")],
        emits: &["goal.set", "goal.cancelled"],
        writes: &[family::GOALS],
    },
    CommandSpec {
        command: nexus::contract::REGISTER_DECISION_PROVIDER_ACTION,
        summary: "Register who holds decision or partitioned execution authority over an actor (ED-A020): optional operations establish a disjoint partition; absent or null covers the whole actor; answered at once, and the same authority may register again",
        params: &[req("scope", "individual"), req("provider", "string"), opt("operations", "action_list")],
        emits: &[],
        writes: &[family::DECISIONS],
    },
    CommandSpec {
        command: nexus::contract::REVOKE_DECISION_PROVIDER_ACTION,
        summary: "Revoke an active decision or partitioned execution authority lease held by a provider (ED-A020; NEXUS 9, I-14): optional operations revoke those partitions; absent or null revokes the whole actor; answered at once",
        params: &[req("scope", "individual"), req("provider", "string"), opt("operations", "action_list")],
        emits: &[],
        writes: &[family::DECISIONS],
    },
    CommandSpec {
        command: "core:create_external_task",
        summary: "Ask the host to carry something out, holding the resources it needs",
        params: &[opt("id", "new_id"), req("kind", "string"), opt("subject", "string"), opt("request", "value"), opt("action_id", "action"), opt("participants", "string_list"), opt("permitted_result", "map"), opt("reservations", "reservation_list"), opt("expires_tick", "integer"), opt("late_results", "string")],
        emits: &["resource.reserved", "task.created"],
        writes: &[family::RESOURCES, family::HISTORY],
    },
    CommandSpec { command: "core:accept_external_task", summary: "Acknowledge a pending task", params: TASK, emits: &["task.accepted"], writes: &[family::HISTORY] },
    CommandSpec { command: "core:cancel_scheduled_action", summary: "Cancel a running scheduled action (spec 14.2, 15.4) with its cancellation effects and the release of what it held", params: &[req("id", "record")], emits: &["resource.released", "action.cancelled"], writes: &[family::HISTORY, family::RESOURCES] },
    CommandSpec { command: "core:cancel_external_task", summary: "Cancel a task and release what it held", params: TASK, emits: &["resource.released", "task.cancelled"], writes: &[family::RESOURCES, family::HISTORY] },
    CommandSpec {
        command: "core:resolve_external_task",
        summary: "Report the result of a task; for an appointment question, the result's individual is appointed if a candidate, and a result naming nobody declines",
        params: &[req("task", "record"), req("idempotency_key", "string"), opt("result", "value")],
        emits: &["resource.released", "task.resolved", "office.filled"],
        writes: &[family::RESOURCES, family::OFFICES, family::HISTORY],
    },
    CommandSpec {
        command: "core:place_hold",
        summary: "Put an entity under a hold that refuses named operations",
        params: &[opt("id", "new_id"), req("entity", "entity"), req("holder", "string"), req("refuses", "action_list"), opt("until", "integer"), opt("reason", "string")],
        emits: &["hold.placed"],
        writes: &[family::CAPABILITIES],
    },
    CommandSpec { command: "core:release_hold", summary: "Release a hold; only its holder may", params: &[req("hold", "record"), req("holder", "string")], emits: &["hold.released"], writes: &[family::CAPABILITIES] },
    CommandSpec {
        command: "core:offer_work",
        summary: "Have a place offer an action to a limited number of takers",
        params: &[opt("id", "new_id"), req("place", "record"), req("action", "action"), opt("capacity", "integer"), opt("open", "bool"), opt("tags", "string_list")],
        emits: &["offer.opened", "offer.closed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:set_offer",
        summary: "Open or close an offer, or change its capacity",
        params: &[req("offer", "record"), opt("open", "bool"), opt("capacity", "integer")],
        emits: &["offer.opened", "offer.closed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec { command: "core:take_offer", summary: "Take a slot in an offer", params: &[req("offer", "record"), req("individual", "individual")], emits: &["offer.taken"], writes: &[family::ENTITIES] },
    CommandSpec {
        command: "core:leave_offer",
        summary: "Give up or finish a slot in an offer",
        params: &[req("offer", "record"), req("individual", "individual"), opt("reason", "string")],
        emits: &["offer.left"],
        writes: &[family::ENTITIES],
    },
];

/// The commands of Addendum 01's general-purpose state (`crate::general`): collection instances (E3.2), active rule
/// instances (E4.2, ED-A010), procedure windows (E7.2) and pending operations (E7.1). Active in every profile. The
/// definitions they name are content (`collections`, `procedures`); the instances are state.
pub const GENERAL_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        command: "core:create_collection",
        summary: "Create an instance of a content collection definition, optionally with its first members (and their keys)",
        params: &[req("id", "new_id"), req("definition", "string"), opt("owner", "entity"), opt("items", "string_list"), opt("keys", "string_list")],
        emits: &["collection.created", "incarnation.renewed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec {
        command: "core:collection_insert",
        summary: "Put a record into a collection: at a position of a sequence, under a key of a keyed collection, else in canonical order",
        params: &[req("collection", "record"), req("item", "entity"), opt("position", "integer"), opt("key", "string")],
        emits: &["collection.inserted", "incarnation.renewed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec { command: "core:collection_remove", summary: "Take a record out of a collection", params: &[req("collection", "record"), req("item", "entity")], emits: &["collection.removed"], writes: &[family::ENTITIES] },
    CommandSpec {
        command: "core:collection_move",
        summary: "Move a record from one collection to another, removing and inserting it atomically",
        params: &[req("from", "record"), req("to", "record"), req("item", "entity"), opt("position", "integer"), opt("key", "string")],
        emits: &["collection.removed", "collection.inserted", "incarnation.renewed"],
        writes: &[family::ENTITIES],
    },
    CommandSpec { command: "core:collection_swap", summary: "Swap two members of a sequence", params: &[req("collection", "record"), req("a", "entity"), req("b", "entity")], emits: &["collection.reordered"], writes: &[family::ENTITIES] },
    CommandSpec { command: "core:collection_reorder", summary: "Put the members of a sequence in a named order", params: &[req("collection", "record"), req("items", "string_list")], emits: &["collection.reordered"], writes: &[family::ENTITIES] },
    CommandSpec { command: "core:collection_shuffle", summary: "Shuffle a sequence with its designated random stream", params: &[req("collection", "record")], emits: &["collection.shuffled"], writes: &[family::ENTITIES] },
    CommandSpec {
        command: "core:activate_rule",
        summary: "Activate a rule instance (derived modifier, cost modifier, restriction, replacement, prevention) bound to a source and a target",
        params: &[
            req("id", "new_id"),
            req("kind", "string"),
            opt("source", "entity"),
            opt("target", "entity"),
            opt("field", "string"),
            opt("precedence", "string"),
            opt("combine", "string"),
            opt("value", "integer"),
            opt("event_type", "string"),
            opt("suppress", "bool"),
            opt("max_applications", "integer"),
            opt("depends_on", "string_list"),
        ],
        emits: &["rule.activated"],
        writes: &[family::CAPABILITIES],
    },
    CommandSpec { command: "core:deactivate_rule", summary: "Deactivate a rule instance", params: &[req("id", "record")], emits: &["rule.deactivated"], writes: &[family::CAPABILITIES] },
    CommandSpec {
        command: "core:open_window",
        summary: "Open a window of a content procedure for its eligible actors, at its first step or a named one, with an optional deadline",
        params: &[req("id", "new_id"), req("procedure", "string"), req("actors", "string_list"), opt("step", "string"), opt("deadline_tick", "integer")],
        emits: &["window.opened"],
        writes: &[family::HISTORY],
    },
    CommandSpec {
        command: "core:submit_operation",
        summary: "Submit an operation the window's step permits: paid now, then waiting (or concealed until revealed) as a pending operation",
        params: &[
            req("id", "new_id"),
            req("window", "record"),
            req("actor", "entity"),
            req("operation", "action"),
            opt("parameters", "value"),
            opt("targets", "value"),
            opt("account", "account"),
            opt("owner", "entity"),
            opt("priority", "integer"),
            opt("continuation", "value"),
        ],
        emits: &["resource.consumed", "operation.accepted", "operation.declared"],
        writes: &[family::RESOURCES, family::HISTORY],
    },
    CommandSpec { command: "core:pass_window", summary: "Pass priority (or declare nothing) in a window", params: &[req("window", "record"), req("actor", "entity")], emits: &["window.passed"], writes: &[family::HISTORY] },
    CommandSpec {
        command: "core:cancel_operation",
        summary: "Cancel a pending operation; its paid cost follows its class's disposition",
        params: &[req("operation", "record")],
        emits: &["resource.produced", "operation.cancelled"],
        writes: &[family::RESOURCES, family::HISTORY],
    },
    CommandSpec {
        command: "core:resolve_operation",
        summary: "Name the waiting operation a window in selected order resolves next",
        params: &[req("window", "record"), req("operation", "record")],
        emits: &["operation.selected"],
        writes: &[family::HISTORY],
    },
    CommandSpec {
        command: "core:close_window",
        summary: "Close a window; its open operations are cancelled with their costs' dispositions",
        params: &[req("window", "record"), opt("reason", "string")],
        emits: &["resource.produced", "operation.cancelled", "window.closed"],
        writes: &[family::RESOURCES, family::HISTORY],
    },
];

/// The events of Addendum 01's general-purpose state: those its commands commit, and those a procedure boundary
/// (`World::resolve_boundary`), a deadline or a stabilization rule commits.
pub const GENERAL_EVENTS: &[EventSpec] = &[
    EventSpec { event_type: "collection.created", summary: "A collection instance was created", fields: &[("id", "value"), ("definition", "value"), ("owner", "value"), ("size", "integer")] },
    EventSpec { event_type: "collection.inserted", summary: "A record entered a collection", fields: &[("collection", "value"), ("item", "value"), ("position", "integer"), ("key", "value"), ("size", "integer")] },
    EventSpec { event_type: "collection.removed", summary: "A record left a collection", fields: &[("collection", "value"), ("item", "value"), ("size", "integer")] },
    EventSpec { event_type: "collection.reordered", summary: "A sequence's members were swapped or put in a named order", fields: &[("collection", "value"), ("items", "value")] },
    EventSpec { event_type: "collection.shuffled", summary: "A sequence was shuffled with its designated stream (its order is not in the event)", fields: &[("collection", "value"), ("stream", "value"), ("size", "integer")] },
    EventSpec { event_type: "incarnation.renewed", summary: "A record became a new incarnation on entering a collection; references to the old one no longer resolve", fields: &[("item", "value"), ("incarnation", "integer"), ("collection", "value")] },
    EventSpec { event_type: "rule.activated", summary: "A rule instance was activated", fields: &[("id", "value"), ("definition", "value")] },
    EventSpec { event_type: "rule.deactivated", summary: "A rule instance was deactivated", fields: &[("id", "value")] },
    EventSpec { event_type: "window.opened", summary: "A procedure window opened", fields: &[("id", "value"), ("procedure", "value"), ("step", "value"), ("actors", "value"), ("priority", "value")] },
    EventSpec { event_type: "window.passed", summary: "An eligible actor passed in a window", fields: &[("window", "value"), ("actor", "value"), ("passes", "integer")] },
    EventSpec { event_type: "window.advanced", summary: "A window moved to its procedure's next step", fields: &[("window", "value"), ("step", "value")] },
    EventSpec { event_type: "window.closed", summary: "A window closed", fields: &[("window", "value"), ("reason", "value")] },
    EventSpec { event_type: "window.expired", summary: "A window reached its deadline", fields: &[("window", "value"), ("reason", "value")] },
    EventSpec {
        event_type: "operation.accepted",
        summary: "An operation was accepted into a window, its cost paid, and waits to resolve",
        fields: &[("id", "value"), ("window", "value"), ("actor", "value"), ("operation", "value"), ("parameters", "value"), ("cost", "value")],
    },
    EventSpec { event_type: "operation.declared", summary: "An actor declared an operation that stays concealed until every actor has", fields: &[("id", "value"), ("window", "value"), ("actor", "value")] },
    EventSpec { event_type: "operation.revealed", summary: "A concealed declaration was revealed and waits to resolve", fields: &[("id", "value"), ("window", "value"), ("actor", "value"), ("operation", "value"), ("parameters", "value")] },
    EventSpec { event_type: "operation.selected", summary: "The operation a window resolves next was named", fields: &[("id", "value"), ("window", "value")] },
    EventSpec { event_type: "operation.cancelled", summary: "A pending operation was cancelled", fields: &[("id", "value"), ("window", "value"), ("refunded", "bool")] },
    EventSpec { event_type: "operation.expired", summary: "A pending operation expired with its window", fields: &[("id", "value"), ("window", "value"), ("refunded", "bool")] },
    EventSpec { event_type: "operation.completed", summary: "A pending operation resolved; the events its operation committed", fields: &[("id", "value"), ("window", "value"), ("events", "value")] },
    EventSpec { event_type: "operation.failed", summary: "A pending operation could not resolve, and why", fields: &[("id", "value"), ("window", "value"), ("code", "value"), ("message", "value")] },
    EventSpec { event_type: "stabilization.applied", summary: "A stabilization rule applied to an entity in a round of a boundary", fields: &[("rule", "value"), ("entity", "value"), ("round", "integer")] },
];

/// How a parameter holds the names it gives: one name, a list of names, the keys of an object, or one field of
/// each object in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameShape {
    One,
    List,
    Keys,
    ListField(&'static str),
}

/// Parameters whose catalog kind is general (`string`, `map`) and which hold shared names all the same.
/// Their catalog kinds are left as they are, because tools build their controls from them.
const NAMING_CORE_PARAMS: &[(&str, &str, &str)] = &[
    ("core:set_attr", "key", "attribute"),
    ("core:create_entity", "attrs", "attribute_map"),
    (EMIT, "visibility", "observer_policy"),
    ("core:define_fact", "visibility", "observer_policy"),
    ("core:assert_fact", "visibility", "observer_policy"),
];

/// The kind of shared symbol a command parameter names, and how it holds the names. `None` for a parameter that
/// names no shared symbol: the identifier of one record, a number, free text.
pub fn param_symbol(command: &str, param: &str) -> Option<(SymbolKind, NameShape)> {
    let spec = self::command(command)?.params.iter().find(|p| p.name == param)?;
    let kind = NAMING_CORE_PARAMS.iter().find(|(c, p, _)| *c == command && *p == param).map_or(spec.kind, |(_, _, k)| *k);
    Some(match kind {
        "entity_type" => (SymbolKind::EntityType, NameShape::One),
        "attribute" => (SymbolKind::Attribute, NameShape::One),
        "attribute_map" => (SymbolKind::Attribute, NameShape::Keys),
        "resource" => (SymbolKind::Resource, NameShape::One),
        "reservation_list" => (SymbolKind::Resource, NameShape::ListField("resource")),
        "relationship_kind" | "dimension" => (SymbolKind::Relationship, NameShape::One),
        "predicate" => (SymbolKind::Predicate, NameShape::One),
        "action" => (SymbolKind::Action, NameShape::One),
        "action_list" => (SymbolKind::Action, NameShape::List),
        "event_type" => (SymbolKind::Event, NameShape::One),
        "capability_list" => (SymbolKind::Capability, NameShape::List),
        "authority_scope" => (SymbolKind::AuthorityScope, NameShape::One),
        "observer_policy" => (SymbolKind::ObserverPolicy, NameShape::One),
        _ => return None,
    })
}

/// Events the society domain and the end-of-tick phase emit (spec 10-15, 9). Field kinds are `value` where the
/// payload carries record ids or mixed values.
pub const SOCIETY_EVENTS: &[EventSpec] = &[
    EventSpec { event_type: "authority.granted", summary: "Authority granted", fields: &[("id", "value"), ("effect", "value")] },
    EventSpec { event_type: "authority.revoked", summary: "Authority revoked", fields: &[("id", "value")] },
    EventSpec { event_type: "belief.updated", summary: "A holder's belief recorded or revised", fields: &[("id", "value"), ("holder", "value"), ("subject", "value"), ("predicate", "value"), ("value", "value"), ("confidence", "value"), ("sources", "value")] },
    EventSpec { event_type: "beliefs.updated", summary: "Several of a holder's beliefs recorded as one command", fields: &[("holder", "value"), ("beliefs", "value")] },
    EventSpec { event_type: "channel.created", summary: "Channel created", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.accepted", summary: "Commitment accepted", fields: &[("id", "value"), ("from", "value")] },
    EventSpec { event_type: "commitment.breached", summary: "Commitment breached", fields: &[("id", "value"), ("from", "value")] },
    EventSpec { event_type: "commitment.cancelled", summary: "Commitment cancelled", fields: &[("id", "value"), ("reason", "value")] },
    EventSpec { event_type: "commitment.expired", summary: "Commitment expired", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.fulfilled", summary: "Commitment fulfilled", fields: &[("id", "value")] },
    EventSpec { event_type: "commitment.proposed", summary: "Commitment proposed", fields: &[("id", "value")] },
    EventSpec { event_type: "dimension.defined", summary: "Dimension defined", fields: &[("id", "value")] },
    EventSpec { event_type: "fact.asserted", summary: "Fact asserted", fields: &[("id", "value"), ("kind", "value")] },
    EventSpec { event_type: "fact.corrected", summary: "Fact corrected", fields: &[("fact", "value"), ("correction", "value")] },
    EventSpec { event_type: "fact.defined", summary: "Fact defined", fields: &[("id", "value"), ("predicate", "value")] },
    EventSpec { event_type: "fact.updated", summary: "Fact updated", fields: &[("id", "value"), ("value", "value")] },
    EventSpec { event_type: "goal.cancelled", summary: "Goal cancelled by the authority that set it", fields: &[("id", "value"), ("individual", "value"), ("name", "value")] },
    EventSpec { event_type: "goal.completed", summary: "Goal completed", fields: &[("id", "value"), ("individual", "value"), ("name", "value")] },
    EventSpec { event_type: "goal.expired", summary: "Goal expired", fields: &[("id", "value"), ("individual", "value"), ("name", "value")] },
    EventSpec { event_type: "goal.set", summary: "Goal set", fields: &[("id", "value"), ("individual", "value"), ("name", "value")] },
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
    EventSpec {
        event_type: "office.filled",
        summary: "Office filled: by the fixed-order default (automatic), by a command, or by the answer to the appointment question; caused by the event that authorised it",
        fields: &[("office", "value"), ("individual", "value"), ("appointment_procedure", "value")],
    },
    EventSpec { event_type: "office.vacated", summary: "Office vacated", fields: &[("office", "value"), ("former_holder", "value"), ("reason", "value")] },
    EventSpec { event_type: "place.created", summary: "Place created", fields: &[("id", "value")] },
    EventSpec { event_type: "place.changed", summary: "Place policies, access or visibility changed", fields: &[("id", "value")] },
    EventSpec { event_type: "place.linked", summary: "Place linked", fields: &[("from", "value"), ("to", "value"), ("cost", "value")] },
    EventSpec { event_type: "place.link_changed", summary: "Place link availability, cost or access changed", fields: &[("id", "value")] },
    EventSpec { event_type: "place.unlinked", summary: "Place link removed", fields: &[("id", "value")] },
    EventSpec {
        event_type: "relationship.dimension_changed",
        summary: "A directional relationship dimension changed: by whom (reason), from what (previous) to what (value), and the change applied after clamping",
        fields: &[("from", "individual"), ("to", "individual"), ("dimension", "dimension"), ("previous", "integer"), ("value", "integer"), ("change", "integer"), ("reason", "string")],
    },
    EventSpec { event_type: "task.accepted", summary: "Task accepted", fields: &[("id", "value")] },
    EventSpec { event_type: "task.cancelled", summary: "Task cancelled", fields: &[("id", "value")] },
    EventSpec { event_type: "offer.opened", summary: "A place offers work (or offers it again)", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool")] },
    EventSpec { event_type: "offer.closed", summary: "A place stopped offering work to new takers", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool")] },
    EventSpec { event_type: "offer.taken", summary: "An individual took a slot in a place's offer", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool"), ("individual", "value")] },
    EventSpec { event_type: "offer.left", summary: "An individual gave up or finished a slot", fields: &[("offer", "value"), ("place", "value"), ("action", "value"), ("capacity", "integer"), ("remaining", "integer"), ("available", "bool"), ("individual", "value"), ("reason", "value")] },
    EventSpec { event_type: "task.created", summary: "Task created", fields: &[("id", "value")] },
    EventSpec { event_type: "task.expired", summary: "Task expired", fields: &[("id", "value")] },
    EventSpec { event_type: "task.resolved", summary: "Task resolved", fields: &[("id", "value"), ("result", "value")] },
    EventSpec { event_type: "action.scheduled", summary: "A scheduled action started: its resources are reserved until its due tick (spec 15.4)", fields: &[("id", "value"), ("action_id", "action"), ("due_tick", "integer")] },
    EventSpec { event_type: "action.completed", summary: "A scheduled action completed at its due tick, or at its interruption by policy complete", fields: &[("id", "value"), ("action_id", "action"), ("outcome", "string"), ("policy", "string")] },
    EventSpec { event_type: "action.failed", summary: "A scheduled action failed its validation at completion; its failure effects applied", fields: &[("id", "value"), ("action_id", "action"), ("code", "string")] },
    EventSpec { event_type: "action.interrupted", summary: "A scheduled action was interrupted by its participant deactivating, by policy cancel; its interruption effects applied", fields: &[("id", "value"), ("action_id", "action")] },
    EventSpec { event_type: "action.cancelled", summary: "A scheduled action was cancelled by command; its cancellation effects applied", fields: &[("id", "value"), ("action_id", "action")] },
    EventSpec { event_type: "world.condition_met", summary: "An end-of-tick content condition started holding", fields: &[("condition", "string"), ("terminal", "bool")] },
    EventSpec { event_type: "world.condition_cleared", summary: "An end-of-tick content condition stopped holding", fields: &[("condition", "string"), ("terminal", "bool")] },
];

pub fn event(event_type: &str) -> Option<&'static EventSpec> {
    CORE_EVENTS.iter().chain(SOCIETY_EVENTS.iter()).chain(GENERAL_EVENTS.iter()).find(|e| e.event_type == event_type)
}

/// The whole catalog as a value: core command and event signatures, expression operators, the commands
/// that are only active in society profiles (names only), and the domain profiles.
pub fn catalog() -> Value {
    let strs = |l: &[&str]| Value::List(l.iter().map(|s| Value::from(*s)).collect());
    let commands = CORE_COMMANDS
        .iter()
        .chain(GENERAL_COMMANDS.iter())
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
        .chain(GENERAL_EVENTS.iter())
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
