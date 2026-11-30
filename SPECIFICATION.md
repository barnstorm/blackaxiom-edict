# Persistent World Simulation Engine

**Document type:** Engineering specification  
**Version:** 1.0  
**Status:** Implementation baseline

## 1. Purpose

Build a reusable simulation engine that maintains a persistent world of individuals, institutions, places, resources, relationships, and events.

The engine shall update the world when time passes or when the host application submits an event. The engine shall resolve the effects of each event against the current world state. The engine shall make the results available to the host application through a defined interface.

Use the engine in games, interactive narratives, agent simulations, and other applications that require persistent social or institutional state.

### 1.1 Writing conventions

- `SHALL` identifies a mandatory requirement.
- `SHOULD` identifies a preferred implementation.
- `MAY` identifies an optional capability.
- An identifier in backticks identifies a data field, type, operation, or configuration value.
- Use logical time units. The host application determines the meaning of a time unit.
- Use the same term for the same concept throughout the implementation.

## 2. Design objectives

The engine shall:

1. Maintain durable identities for individuals and institutions.
2. Represent the distribution and use of resources and authority.
3. Represent directional relationships between entities.
4. Resolve actions from goals, conditions, capabilities, and available resources.
5. Record events and their causes.
6. Produce changes that persist across host sessions.
7. Give the host application control of time and external interactions.
8. Produce repeatable results from the same initial state, configuration, random seed, and ordered inputs.
9. Permit replacement of individual simulation components.
10. Support execution without a graphical interface.
11. Support multiple independent world instances.
12. Separate the world state from information that an observer can access.

## 3. Scope and ownership

The engine owns simulated state and the rules that change that state. The host owns its presentation, input, interaction mechanics, and external execution.

| Engine owns | Host owns |
|---|---|
| Individual and institution records | Rendering and animation |
| Relationships and memberships | User interface |
| Goals, beliefs, and capabilities | Input processing |
| Resource accounts and allocation | Real-time movement and physics |
| Appointments and local authority | External task execution |
| Logical time and scheduled events | Mapping logical time to application time |
| Event history and observer knowledge | Presentation of reports and dialogue |
| Simulation checkpoints | Storage location and application lifecycle |

The engine shall not require a particular game framework, rendering system, genre, political structure, combat system, or narrative setting.

## 4. Terms

| Term | Definition |
|---|---|
| Entity | A record with a stable identifier and a defined type. |
| Individual | An entity that can hold goals, beliefs, resources, and relationships. |
| Institution | An entity that coordinates individuals, resources, policies, and offices. |
| Office | A defined position with authority, duties, and eligibility rules. |
| Appointment | A time-bounded association between an individual and an office. |
| Place | An entity that represents a location or an administrative area. |
| Account | A record that holds quantities of one or more resource types. |
| Relationship | A directional association between two entities. |
| Fact | A typed statement about simulated world state. |
| Belief | An entity's recorded assessment of a fact or proposition. |
| Goal | A desired condition with a priority and completion criteria. |
| Action | A defined operation that can change world state. |
| Intent | A proposal to execute an action with specified participants and parameters. |
| Command | A request from a host or authorised subsystem to perform an operation. |
| Event | An immutable record of an accepted occurrence. |
| Effect | A proposed state change caused by an action or event. |
| Tick | One discrete simulation time unit. |
| Rule | A defined condition and the operation that follows when the condition is true. |
| Projection | A read-only representation derived from committed state. |
| Observer | An entity or authorised host role that can receive a projection. |
| Checkpoint | A complete restorable representation of committed state. |
| Adapter | A host-specific component that translates between the host and engine interfaces. |

## 5. Architecture

Use a deterministic simulation core with replaceable modules. Use explicit interfaces between modules.

```text
Host application
    |
Host adapter
    |
Public engine API
    |
Command gateway ---- Query gateway
    |                     |
Simulation coordinator    Observer projections
    |
    +-- Clock and scheduler
    +-- Entity registry
    +-- Relationship service
    +-- Institution service
    +-- Geography service
    +-- Resource service
    +-- Knowledge service
    +-- Goal and decision service
    +-- Action resolver
    +-- Rule service
    +-- External task service
    +-- Event journal
    |
Transaction manager
    |
State store and checkpoint service
```

### 5.1 Dependency rules

- Domain modules shall depend on domain types and service interfaces.
- Domain modules shall not import host application types.
- Only the transaction manager shall commit changes to authoritative state.
- Modules shall produce intents, effects, or events. Modules shall not directly change another module's records.
- Read operations shall use immutable views of committed state or a transaction-local view.
- The coordinator shall control the order of module execution.
- A module shall declare its dependencies, supported operations, configuration schema, and state schema version.
- The module loader shall reject missing dependencies and cyclic dependency graphs.

### 5.2 Reference implementation

Use a language-neutral contract. Implement the first runtime as a library with an in-memory state store and JSON-compatible serialization.

Separate the public API, domain model, simulation modules, adapters, content packs, and tests.

```text
engine/
  api/
  core/
    coordinator
    transaction
    clock
    random
    validation
  domain/
    entities
    places
    institutions
    relationships
    resources
    knowledge
    goals
    actions
  modules/
    lifecycle
    appointments
    economy
    decision
    rules
    external_tasks
    reporting
  persistence/
  adapters/
  schemas/
  examples/
  tests/
```

## 6. Common data conventions

### 6.1 Identifiers

Use immutable string identifiers. Each identifier shall be unique within its entity type and world. Use qualified identifiers for content definitions, for example `core:individual` or `example:food`.

Generate runtime identifiers from a world-local sequence or a deterministic identifier generator. Persist the generator state. Do not reuse an identifier after an entity is removed.

### 6.2 Values and time

Use signed 64-bit integer ticks and nonnegative integer resource quantities. Use fixed-point integers for scores and rates. Define the scale in the schema. Use a default scale of 1000, where 1000 represents 1.0.

Use checked arithmetic. Reject overflow, invalid denominators, and negative resource balances unless the resource definition explicitly permits debt.

Use canonical ordering of identifiers for all operations that require a stable order.

### 6.3 References

Validate references when records enter the engine. Preserve references to historical entities through archived records. Do not delete an entity that has active references. Archive the entity and terminate its active associations instead.

### 6.4 Record metadata

Each mutable record shall contain `id`, `type`, `created_tick`, `updated_tick`, `revision`, and `extensions`. Increment `revision` when a transaction changes the record. Namespace extension keys. Validate registered extensions with their schema.

## 7. World state

The state store shall contain these record collections:

```text
WorldState
  world_id
  schema_version
  content_manifest
  tick
  revision
  seed
  random_streams
  next_id
  next_event_sequence
  entities
  places
  place_links
  institutions
  offices
  appointments
  memberships
  relationships
  accounts
  facts
  beliefs
  goals
  scheduled_work
  external_tasks
  command_receipts
  module_state
```

The event journal shall be associated with the world. The checkpoint shall identify the journal position that corresponds to its state.

Each world shall use separate state, schedules, random streams, and event sequences. Operations on one world shall not change another world.

## 8. Individuals and lifecycle

### 8.1 Individual record

| Field | Type | Function |
|---|---|---|
| `id` | ID | Stable identity |
| `display_name` | string | Presentation label |
| `status` | enum | Active, unavailable, inactive, archived |
| `place_id` | ID or null | Current recorded location |
| `capabilities` | map | Skills and permitted activity |
| `attributes` | map | Configured characteristics |
| `dispositions` | map | Decision score modifiers |
| `needs` | map | Current need levels |
| `account_ids` | ID array | Resource accounts |
| `tags` | string array | Content-defined classifications |

Use separate records for goals, beliefs, relationships, memberships, and appointments. Do not duplicate their authoritative state in the individual record.

### 8.2 Lifecycle operations

Implement `create_individual`, `set_availability`, `relocate_individual`, `deactivate_individual`, and `archive_individual`.

On deactivation:

1. Stop new autonomous actions for the individual.
2. Cancel or suspend scheduled work according to its definition.
3. Resolve active appointments and memberships according to institutional policy.
4. Release resource reservations that are no longer valid.
5. Apply the configured asset disposition rule.
6. Record the cause of deactivation.
7. Preserve historical records.

The host or content pack shall define the causes and meaning of availability and deactivation. Use a generic lifecycle state, not setting-specific assumptions.

## 9. Geography and access

Represent places as a graph. A place may belong to a parent place. Parent associations shall not contain cycles.

A place shall contain a type, tags, capacity values, and references to applicable policies. A directed place link shall contain source, destination, travel cost, availability conditions, and access conditions.

Support overlapping institutional jurisdictions through separate authority records. Do not equate geographic containment with institutional authority.

Provide operations to:

- Find accessible adjacent places.
- Calculate a least-cost permitted route.
- Determine which policies apply to a place and activity.
- Reserve capacity for a scheduled activity.
- Record arrival or departure.

Use a configured tie-break rule for routes with equal cost. If the host owns movement, use an external task to request the movement and wait for its result.

## 10. Institutions, offices, and authority

### 10.1 Institution record

An institution shall contain an identifier, type, charter definition, objectives, resource accounts, policy references, status, and tags.

A charter shall define membership eligibility, decision procedures, appointment rules, resource permissions, and procedures for dissolution.

### 10.2 Membership

A membership shall contain `individual_id`, `institution_id`, `role_id`, `status`, `start_tick`, and optional `end_tick`.

Allow multiple memberships if their eligibility rules permit them. Detect conflicting duties through the rule service.

### 10.3 Offices

An office shall define its institution, duties, scope, required capabilities, maximum occupants, appointment procedure, term, and delegated permissions.

An appointment shall contain `office_id`, `individual_id`, `start_tick`, `end_tick`, `status`, and the event that authorised it.

When an office becomes vacant, emit `office.vacated`. Apply its configured appointment procedure at the next eligible decision phase. Use eligibility, consent, available candidates, and the institution's selection procedure. Leave the office vacant if no valid candidate exists.

Do not create an individual solely to fill a vacancy unless a configured population rule authorises creation.

### 10.4 Authority

Represent authority as scoped grants. A grant shall identify the grantor, grantee, permitted operations, scope, validity period, and revocation conditions.

Resolve permission from valid grants and applicable policy. Use deny-overrides as the default policy-combination rule. Permit an alternative explicit rule in the charter.

Record all grant, revocation, appointment, and policy-change events.

### 10.5 Institutional decisions

Support these interchangeable decision procedures:

| Procedure | Resolution |
|---|---|
| Delegated | An authorised office holder selects an eligible action. |
| Majority | Eligible members vote. The proposal passes at the configured threshold. |
| Weighted | The procedure sums configured vote weights. |
| Consensus | The procedure requires the configured consent condition. |
| External | The host returns the decision through an external task. |

Define quorum, tie resolution, abstention, decision expiry, and unavailable-member handling in each procedure.

## 11. Relationships

### 11.1 Relationship record

Represent relationships as directed edges. A relationship from A to B shall not imply the same relationship from B to A.

```json
{
  "id": "relationship:42",
  "source_id": "individual:1",
  "target_id": "individual:2",
  "kind": "social",
  "dimensions": {"trust": 200, "affinity": -100, "obligation": 300},
  "last_interaction_tick": 18,
  "revision": 4
}
```

Define dimensions in content. Each dimension shall specify its bounds, initial value, decay rule, and permitted update sources. The example dimensions are optional definitions, not required engine constants.

### 11.2 Update rules

1. Receive a committed event or action effect.
2. Find the applicable relationship rules.
3. Determine the direction and magnitude of each change.
4. Apply all valid changes within one transaction.
5. Clamp the result to the configured bounds.
6. Record the cause and actual applied change.

Support reciprocal changes only through explicit rules. Apply decay at configured intervals. Do not create an edge until a rule or input requires one. Treat an absent edge as its configured initial value for queries.

Maintain source and target indexes. Return edges in stable order. Archive inactive edges when the retention policy permits it.

## 12. Resources and commitments

### 12.1 Resource definition

Each resource type shall define unit, precision, storage constraints, transfer rules, production rules, consumption rules, and optional expiry rules.

An account shall identify its owner, resource balances, reserved quantities, capacity, and access policy.

### 12.2 Ledger operations

Support `produce`, `consume`, `transfer`, `reserve`, `release`, and `settle`.

Every operation shall identify the resource, quantity, accounts, authorising action, and cause event. A transfer shall debit and credit the same quantity in one transaction. Production and consumption shall use explicit source and sink records.

Available quantity equals balance minus reserved quantity. Reject a reservation or debit that exceeds available quantity. A settlement shall consume the associated reservation. Release unused reservations on cancellation or expiry.

### 12.3 Commitments

A commitment shall identify a provider, recipient, resource or service, due tick, completion condition, and noncompletion rule. Use commitments to represent agreements and future obligations.

A commitment shall have one of these states: `proposed`, `accepted`, `fulfilled`, `breached`, `cancelled`, `expired`.

Apply transitions only from permitted predecessor states. Record each transition. Release reservations when a terminal state occurs.

## 13. Facts, beliefs, and information flow

### 13.1 Facts

A fact shall contain a subject, predicate, typed value, validity interval, and source event. Fact definitions shall specify cardinality and whether the fact represents current state or historical state.

Facts derived from authoritative records shall be projections. Do not store duplicate authoritative facts for mutable fields.

### 13.2 Beliefs

A belief shall contain observer, proposition, confidence, provenance, learned tick, last updated tick, and status.

Use a confidence scale from 0 to 1000. A belief can differ from authoritative state. Do not automatically update beliefs when an unobserved fact changes.

### 13.3 Information propagation

An information channel shall define permitted senders, recipients, delay, access requirements, capacity, and reliability.

When an event produces information:

1. Determine the direct observers.
2. Create information records for those observers.
3. Schedule permitted transmission through configured channels.
4. Resolve delivery against current access conditions.
5. Update recipient beliefs with provenance and confidence.
6. Record delivery or failure.

Use content-defined confidence-combination rules. Define how independent sources, repeated reports, corrections, and conflicting reports affect confidence. Repeated delivery of the same source event shall not count as independent corroboration.

### 13.4 Observer views

Provide separate authoritative and observer-scoped query interfaces. The observer interface shall return only authorised records or recorded beliefs. Unknown values shall remain unknown. Do not substitute the authoritative value for an unknown belief.

## 14. Goals and autonomous decisions

### 14.1 Goal record

A goal shall contain `id`, `owner_id`, `definition_id`, `target_bindings`, `priority`, `created_tick`, `deadline_tick`, `status`, and progress data.

Define completion, failure, cancellation, and expiry conditions in the goal definition. Evaluate these conditions at configured decision intervals and after relevant events.

### 14.2 Candidate actions

An action definition shall specify:

- Actor eligibility and required capabilities.
- Parameter types and target selection rules.
- Preconditions and permission requirements.
- Resource and time costs.
- Reservation requirements.
- Expected effects and outcome alternatives.
- Goal contributions and decision score terms.
- Execution mode: immediate, scheduled, or external.
- Cancellation, interruption, and failure effects.

### 14.3 Decision procedure

For each eligible decision owner:

1. Read the permitted state and its beliefs.
2. Evaluate active goals.
3. Enumerate applicable action definitions and parameter bindings.
4. Remove candidates that fail eligibility or known preconditions.
5. Estimate goal contribution, expected benefit, cost, risk, and preference.
6. Calculate an integer score for each candidate.
7. Select the highest eligible score above the configured minimum.
8. Submit an intent to the coordinator.
9. If no action qualifies, submit no intent.

Use this default scoring model:

```text
score = goal_contribution + expected_benefit + preference
        - resource_cost - expected_risk - time_cost
```

Each term shall have a content-defined scale and weight. Normalize terms before summation. Use a stable tie-break order: score, action definition ID, actor ID, canonical target bindings. Use seeded random selection only if the decision policy explicitly requests it.

Autonomous decision modules shall use observer-scoped information. The resolver shall use authoritative state to validate execution.

### 14.4 Decision budgets

Define maximum candidates per decision, maximum intents per owner per tick, and a decision interval. Enumerate targets using indexes and bounded queries. Use deterministic truncation when a candidate limit is reached. Record a budget diagnostic.

## 15. Action resolution

### 15.1 Intent record

```json
{
  "intent_id": "intent:87",
  "actor_id": "individual:1",
  "action_id": "example:deliver_goods",
  "parameters": {"recipient_id": "institution:2", "quantity": 5},
  "requested_tick": 12,
  "priority": 100,
  "cause_event_id": "event:61"
}
```

### 15.2 Resolution sequence

1. Validate the intent schema.
2. Validate actor status and action permission.
3. Validate target references and authoritative preconditions.
4. Reserve required resources and capacity.
5. Determine the outcome with the action's configured resolution rule.
6. Generate the effect set.
7. Validate the complete effect set against invariants.
8. Commit effects and events atomically.
9. Publish the committed result.

On failure before commitment, roll back the transaction. Record a rejection receipt. Do not emit a success event.

### 15.3 Concurrent intents

Collect autonomous intents from the same phase snapshot. Sort intents by configured priority, due tick, actor ID, and intent ID. Resolve them in that order. Recheck preconditions against the latest committed state before each resolution.

If an earlier intent removes the conditions for a later intent, reject or defer the later intent according to its action definition.

### 15.4 Scheduled actions

A scheduled action shall reserve its required resources at start. Store its due tick, participants, remaining work, interruption policy, and reservation IDs.

At completion, validate the action again. Apply completion effects or the defined interruption effects. Release unused reservations.

## 16. Rules and effects

### 16.1 Rule definition

A rule shall contain an identifier, trigger, phase, priority, condition, effect templates, maximum applications, and optional cooldown.

Support event triggers, scheduled triggers, state-transition triggers, and explicit host triggers.

Use a typed expression tree for conditions. Support Boolean operations, comparisons, arithmetic, bounded collection queries, and record references. Do not evaluate arbitrary content strings as executable source code.

Example:

```json
{
  "id": "example:low_stock_notice",
  "trigger": "resource.balance_changed",
  "phase": "reactions",
  "priority": 100,
  "condition": {"op": "lt", "args": [{"event_field": "balance"}, 10]},
  "effects": [{"type": "emit_event", "event_type": "example:stock_low"}],
  "max_applications_per_tick": 1
}
```

### 16.2 Effect vocabulary

Provide typed effects for record creation, field updates, relationship adjustments, ledger operations, membership transitions, appointment transitions, permission changes, scheduling, goal transitions, information delivery, and event emission.

Each effect handler shall declare its schema, permissions, affected records, and invariants. Reject unknown effect types during content validation.

### 16.3 Reaction processing

Process reactions in stable order: phase, priority, rule ID, triggering event sequence. Track the tuple of rule ID, event ID, and canonical bindings to prevent duplicate application.

Define a maximum reaction depth and maximum events per tick. If a limit is reached, retain remaining work in a deterministic deferred queue and record a diagnostic. Do not silently discard required work.

## 17. Time and scheduling

The host shall control logical time. Do not read wall-clock time in domain logic.

The engine shall support `step()` and `advance_to(target_tick)`. Reject a target earlier than the current tick. Treat a request for the current tick as a no-op.

Use this default tick sequence:

| Phase | Operation |
|---|---|
| 1 | Advance the logical clock. |
| 2 | Apply due host commands and external results. |
| 3 | Resolve due scheduled actions and expirations. |
| 4 | Apply configured periodic resource and relationship updates. |
| 5 | Process information delivery and belief updates. |
| 6 | Evaluate goals and collect autonomous intents. |
| 7 | Resolve intents in stable order. |
| 8 | Process reactions to committed events. |
| 9 | Evaluate terminal conditions and update projections. |
| 10 | Commit the tick, journal entries, and diagnostics. |

The coordinator shall use an atomic tick transaction or an equivalent recoverable transaction protocol. If a tick fails, restore its initial state and random stream positions.

Work scheduled during a tick for a phase that has already passed shall execute at the next eligible tick. Immediate reactions shall use the reaction queue.

Persist all scheduled work. Use a priority queue ordered by due tick, phase, priority, and sequence.

## 18. Randomness and determinism

Use a specified, versioned pseudorandom generator. Provide independent named streams for modules or configured domains. Derive stream seeds from the world seed and canonical stream identifiers with a specified stable hash algorithm.

Persist each stream state and draw count. Do not use host random functions, wall-clock values, object addresses, unordered iteration, or locale-dependent ordering in simulation decisions.

Define canonical serialization: UTF-8, sorted object keys, integer numeric representation, and stable collection ordering. Compute a state hash from canonical committed state. Exclude presentation-only caches and runtime diagnostics that do not affect decisions.

Record the engine version, content manifest, initial seed, and ordered accepted commands for reproducible execution.

## 19. External task protocol

Use external tasks for actions that require the host to execute an interaction.

An external task shall contain `task_id`, `action_id`, participants, parameters, permitted result schema, creation tick, optional deadline, reservations, and status.

States: `pending`, `accepted`, `completed`, `failed`, `cancelled`, `expired`.

### 19.1 Task loop

1. The engine resolves an action that requires external execution.
2. The engine creates a pending task and reserves required resources.
3. The host reads the task and optionally acknowledges it.
4. The host executes the interaction.
5. The host submits `resolve_external_task` with the task ID and result.
6. The engine validates the result and applies the configured outcome.
7. The engine commits a terminal task state and publishes the result.

A duplicate result with the same idempotency key shall return its original receipt. A different result for a terminal task shall return a conflict. Late results shall follow the configured expiry policy.

The host may save and restore while a task is pending. The restored engine shall expose the same task ID and state. The host adapter shall reconcile outstanding tasks on startup.

## 20. Event journal and causality

Each committed event shall contain:

```json
{
  "event_id": "event:102",
  "sequence": 102,
  "tick": 24,
  "type": "resource.transferred",
  "actor_id": "individual:1",
  "subject_ids": ["account:1", "account:2"],
  "payload": {"resource_id": "example:food", "quantity": 5},
  "cause_event_ids": ["event:101"],
  "correlation_id": "operation:32",
  "visibility": {"policy_id": "example:transaction_participants"},
  "schema_version": 1
}
```

Assign event sequences only at commitment. Sequences shall increase within a world. Events shall be immutable. Corrections shall use additional events.

Use cause IDs to trace dependencies. Use a correlation ID to group related operations. Reject forward cause references and causal cycles.

Support journal queries by sequence range, time range, entity, event type, and correlation ID. Apply observer access rules before returning payloads.

The journal is an audit record. Re-execute accepted input commands from a known checkpoint to reproduce state. Do not assume that replay of presentation events alone reconstructs all state.

## 21. Public API

Expose these operations through the native library interface. An adapter may expose the same contracts through a process or network interface.

| Operation | Input | Output |
|---|---|---|
| `validate_content` | Content manifest and definitions | Validation report |
| `create_world` | Configuration, seed, initial records | World handle |
| `submit_command` | World handle, command envelope | Command receipt |
| `step` | World handle | Tick result |
| `advance_to` | World handle, target tick, optional work limit | Advance result |
| `query` | World handle, query specification, observer context | Projection page |
| `read_events` | World handle, cursor, filters, observer context | Event page |
| `read_pending_tasks` | World handle, filters | External task page |
| `export_checkpoint` | World handle | Checkpoint envelope |
| `restore_world` | Checkpoint, compatible content | World handle |
| `get_state_hash` | World handle | Canonical hash |
| `close_world` | World handle | Close result |

### 21.1 Command envelope

```json
{
  "command_id": "host:command:29",
  "type": "core:record_observation",
  "schema_version": 1,
  "issuer_id": "host:controller",
  "effective_tick": 25,
  "expected_revision": 108,
  "payload": {"observer_id": "individual:1", "proposition_id": "fact:8"}
}
```

Validate the issuer against the host's configured authority. Reject commands with invalid schemas, unknown types, expired effective ticks, or incompatible revisions. Queue accepted commands for their effective tick.

Use `command_id` as an idempotency key. Store its canonical payload hash and receipt. Repeated identical submissions shall return the stored receipt. Reject reuse of the ID with a different payload.

A queued receipt shall not indicate successful execution. Provide a final receipt after resolution.

### 21.2 Result and error contracts

Return structured results with `status`, `code`, `message`, `details`, and relevant identifiers. Use stable machine-readable error codes.

Required codes include `INVALID_SCHEMA`, `UNKNOWN_REFERENCE`, `NOT_AUTHORISED`, `PRECONDITION_FAILED`, `INSUFFICIENT_RESOURCE`, `REVISION_CONFLICT`, `DUPLICATE_CONFLICT`, `INVALID_TRANSITION`, `INCOMPATIBLE_VERSION`, and `WORK_LIMIT_REACHED`.

### 21.3 Query contracts

Queries shall not change state or consume random values. Support filters, explicit sort order, limit, and cursor. Bind cursors to a committed revision. Return a stale-cursor error if the requested revision is no longer available.

Return copies or immutable values. Do not return mutable internal record references.

## 22. Host integration

The adapter shall translate host identifiers to engine identifiers. Maintain stable mappings across sessions.

### 22.1 Initialization

1. Load content definitions.
2. Validate the manifest and all references.
3. Create a world or restore a checkpoint.
4. Reconcile pending external tasks.
5. Read the initial projection.
6. Start the host interaction loop.

### 22.2 Interaction loop

```text
Read projection
  -> Present available interactions
  -> Receive host occurrence
  -> Submit command or external task result
  -> Advance logical time when required
  -> Read committed events and projections
  -> Apply presentation changes
  -> Save at the host's persistence boundary
```

The adapter shall not write directly to the engine state store. Use commands to request changes.

### 22.3 Integration profiles

| Profile | Host integration |
|---|---|
| Observation | Read world developments and reports. |
| Reactive | Submit host events and read simulated consequences. |
| Interactive | Execute external tasks and return results. |
| Full simulation | Use world projections for available interactions, local conditions, and scenario progression. |

All profiles shall use the same engine data model. A host can add integration capabilities without replacing its existing world checkpoint.

## 23. Persistence and migration

### 23.1 Checkpoint envelope

Store format version, engine version, world ID, content manifest with hashes, logical time, committed revision, state, journal cursor, random streams, pending work, and checksum.

Export only committed state. Use atomic replacement or equivalent transactional storage in the host adapter. Preserve the preceding valid checkpoint until the new checkpoint is verified.

### 23.2 Restore procedure

1. Validate format and checksum.
2. Validate content compatibility.
3. Apply registered migrations in version order.
4. Validate references and invariants.
5. Restore random streams and schedules.
6. Rebuild derived indexes and projections.
7. Verify the restored state hash against the expected hash when the schema is unchanged.
8. Make the world available to the host.

Do not execute autonomous decisions during restore.

### 23.3 Migration rules

Each migration shall declare source version and target version. Apply migrations to a copy. Keep stable IDs and historical event meanings. Supply defaults for new fields. Validate the output before commitment.

Reject a checkpoint when no compatible migration path exists. Return the incompatible version and content identifiers.

## 24. Content packs and extension modules

### 24.1 Content manifest

A content pack shall declare ID, version, dependencies, schema versions, definition files, and extension requirements. Use qualified definition IDs. Reject conflicting IDs unless an explicit override contract permits them.

Content packs may define entity types, resources, attributes, dispositions, relationship dimensions, institutions, places, goals, actions, rules, information channels, and report templates.

### 24.2 Module contract

Each executable extension module shall implement:

```text
manifest() -> ModuleManifest
validate_config(config) -> ValidationReport
initialize(context, config) -> InitialModuleState
handle_phase(context, phase) -> IntentOrEffectBatch
handle_event(context, event) -> IntentOrEffectBatch
export_state() -> SerializableState
restore_state(state) -> RestoreResult
migrate_state(from_version, state) -> SerializableState
```

The module context shall expose read-only state views, authorised effect constructors, deterministic random streams, and scheduling requests. It shall not expose direct mutable state access.

The coordinator shall invoke modules in declared dependency order and stable priority order. Execute extension code within the host's approved trust boundary. Use declarative content for untrusted content packs.

## 25. Reports and projections

Generate structured developments from committed events. A report record shall contain template ID, event IDs, participants, place, logical time, severity, and typed template parameters.

Keep language generation outside the simulation's authoritative decisions. A report renderer may use templates, localisation, or other presentation methods. It shall not change world state.

Provide projections for:

- Entity status and permitted history.
- Institution structure and current appointments.
- Local resources and applicable policies.
- Relationships and commitments.
- Active goals and scheduled work for authorised observers.
- Known developments and pending external tasks.
- Changes since a supplied journal cursor.

## 26. Performance and operational limits

Use sparse relationship storage. Index entities by type, place, membership, active status, and due work. Index events by sequence and relevant subjects. Do not scan all possible entity pairs each tick.

Use deterministic work budgets for candidate enumeration, event reactions, and scheduled actions. Time-slice large host requests between committed ticks. Return the last completed tick and continuation information.

Support decision intervals by entity or module. Apply periodic changes only when due. Cache projections by committed revision. Rebuild caches after restore.

Provide benchmark scenarios for 100, 1000, and 10000 individuals, with configured average relationship degree and action frequency. Record tick latency, memory, event count, candidate count, and checkpoint size. Set deployment-specific performance thresholds from the benchmark results.

## 27. Diagnostics and authoring tools

Provide a headless command-line runner with operations to validate content, create a scenario, advance time, export a checkpoint, inspect records, inspect causal history, and compare state hashes.

Provide a decision trace that identifies candidate actions, rejected conditions, score terms, selected intent, and resolution result. Keep traces separate from observer-facing data.

Expose counters for rejected commands, failed actions, deferred work, resource totals, active entities, relationship count, office vacancies, pending tasks, and events per tick.

Support batch execution across a specified seed range. Export structured metrics for analysis. Do not change simulation rules when diagnostic logging is enabled.

## 28. Reference scenario

Create a neutral scenario named `exchange_network`.

Use three settlements, two supply institutions, one transport institution, and twelve individuals. Define food, materials, and currency resources. Define producer, coordinator, and carrier capabilities. Define institutional offices, directional trust relationships, delivery commitments, and delayed information channels.

Implement actions to produce supplies, consume supplies, offer a commitment, accept a commitment, deliver supplies, publish a report, appoint a coordinator, and request an external delivery result.

Set the initial resource balances so that one settlement requires an incoming delivery. Give the transport institution limited capacity. Configure two eligible suppliers with different costs and delivery times.

Run the scenario for 30 ticks. Verify that eligible actions depend on available supplies, transport capacity, commitments, and known information. Introduce a host event that makes one carrier unavailable. Verify that the engine resolves outstanding work according to policy and that later decisions use the resulting state.

Do not require any graphical interface for this scenario.

## 29. Acceptance tests

| ID | Test | Required result |
|---|---|---|
| AT-01 | Create two worlds with identical seed and inputs. | State hashes and committed event sequences match. |
| AT-02 | Restore a checkpoint and advance both original and restored worlds. | Subsequent hashes and events match. |
| AT-03 | Run two worlds with different commands. | No state crosses world boundaries. |
| AT-04 | Submit a duplicate command. | Exactly one application; same receipt. |
| AT-05 | Reuse command ID with different payload. | Conflict; no additional effect. |
| AT-06 | Transfer more than available balance. | Rejection; balances unchanged. |
| AT-07 | Submit two intents for one limited resource. | Stable resolution; no negative balance. |
| AT-08 | Force a failure after a reservation. | Transaction rollback; no leaked reservation. |
| AT-09 | Change A's relationship to B. | B's relationship to A changes only if an explicit rule applies. |
| AT-10 | Vacate an office. | Appointment policy executes; historical appointment remains. |
| AT-11 | Remove all eligible candidates. | Office remains vacant. |
| AT-12 | Revoke a required permission. | Subsequent action fails permission validation. |
| AT-13 | Change an unobserved fact. | Observer belief remains unchanged until information arrives. |
| AT-14 | Deliver duplicate information from one source. | No independent corroboration increase. |
| AT-15 | Query as an unauthorised observer. | Restricted records and payloads are absent. |
| AT-16 | Save with a pending external task. | Restore exposes the same task ID and reservation. |
| AT-17 | Submit a duplicate external result. | One terminal transition only. |
| AT-18 | Resolve a terminal task with different data. | Conflict; state unchanged. |
| AT-19 | Create a repeating reaction chain. | Work limit applies; remaining work persists; diagnostic emitted. |
| AT-20 | Schedule work for an already completed phase. | Work executes at the next eligible tick. |
| AT-21 | Load an invalid content reference. | Validation rejects the pack before simulation begins. |
| AT-22 | Load modules with cyclic dependencies. | Loader rejects the dependency graph. |
| AT-23 | Migrate an earlier checkpoint. | Valid records, IDs, and history remain accessible. |
| AT-24 | Run with diagnostics on and off. | Committed state hashes match. |
| AT-25 | Interrupt a tick before commitment. | State and random stream positions restore. |
| AT-26 | Archive an individual with active commitments. | Configured termination effects execute; history remains. |
| AT-27 | Execute queries between ticks. | State hash and random draw counts do not change. |
| AT-28 | Run the reference scenario for 30 ticks. | All invariants hold and the configured delivery loop executes. |

### 29.1 Invariant checks

Run invariant checks after each committed transaction in tests. Run them at configurable intervals in production.

Check unique IDs, valid references, valid lifecycle states, valid memberships and appointments, resource conservation, reservation bounds, authority validity, relationship bounds, monotonic event sequence, causal acyclicity, and schedule consistency.

### 29.2 Test methods

Use unit tests for each module. Use integration tests for phase order and cross-module effects. Use property-based tests for resource conservation, state transitions, and reference integrity. Use generated command sequences to test replay and restore. Use fault injection to test rollback and checkpoint recovery.

## 30. Implementation sequence

| Increment | Deliverables | Exit condition |
|---|---|---|
| 1. Core | Data schemas, registry, transaction manager, clock, deterministic random streams, journal | AT-01, AT-03, AT-21, AT-25 pass. |
| 2. Resources and persistence | Accounts, ledger, reservations, checkpoints, migration | AT-02, AT-06 through AT-08, AT-23 pass. |
| 3. Social and institutional model | Individuals, places, relationships, memberships, offices, authority | AT-09 through AT-12, AT-26 pass. |
| 4. Decision and rule runtime | Goals, candidate selection, action resolver, scheduler, reactions | AT-19, AT-20, AT-22 pass. |
| 5. Information model | Facts, beliefs, channels, observer views | AT-13 through AT-15, AT-27 pass. |
| 6. Host boundary | Commands, external tasks, queries, adapter example | AT-04, AT-05, AT-16 through AT-18 pass. |
| 7. Integration | Reference scenario, runner, reporting, benchmarks | AT-24, AT-28 and full regression suite pass. |

Each increment shall include its schemas, tests, API documentation, and migration changes. Keep the headless runner executable after each increment.

## 31. Definition of done

The engine is ready for host integration when:

1. The public API implements the specified contracts.
2. All mandatory modules execute without a host application.
3. The reference scenario runs from configuration alone.
4. All acceptance tests pass.
5. Identical inputs produce identical committed state.
6. Checkpoints restore pending work and reproduce subsequent execution.
7. Observer views enforce access rules.
8. A host adapter can submit occurrences, advance time, receive developments, and resolve external tasks.
9. A new content pack can define a different setting without changes to domain modules.
10. A replacement module can implement a documented interface without changes to the coordinator.
11. Performance benchmark results and operational limits are recorded.
12. The repository contains the schemas, example content, test fixtures, and integration instructions required to reproduce the results.
