# BLACKAXIOM / EDICT

## Addendum 01 — General-purpose state, rule composition, and hypothetical execution

**Document type:** Engineering specification addendum  
**Revision:** 1.0  
**Applies to:** Persistent World Simulation Engine, version 1.0  
**Status:** Proposed implementation requirements

## E1. Purpose and applicability

Extend the persistent world simulation engine to support general-purpose gameplay state and rule-governed operations. Support spatial and nonspatial domains, dynamic rules, compound effects, interruptible procedures, concealed information, and isolated hypothetical execution.

Retain the base transaction manager, entity registry, resource ledger, authority model, scheduler, event journal, and persistence contracts. Retain the social and institutional simulation as a reference domain profile. Do not require social or institutional records in domains that do not use them.

Read this addendum with the base specification. All base requirements remain applicable except where this addendum explicitly replaces or extends them. Use `shall` for mandatory requirements, `should` for preferred implementations, and `may` for optional capabilities. Keep requirement identifiers stable. The examples in this document define reference fixtures, not mandatory rules for all games.

### E1.1 Related specifications

| Component | Contract | Application |
|---|---|---|
| EDICT | Persistent World Simulation Engine v1.0 | Base requirements |
| ANIMUS | A-Life Middleware Engine and Addendum 01 | Optional persistent agency and decision collection |
| ORACLE | Decision Provider SDK §§6, 9–15, 19–22 | Optional decision providers and hypothetical models |
| NEXUS | Simulation Integration SDK §§7–16, 18–20 | Authority, messages, phase integration, and persistence |
| OMEN | Conditional Narrative Graph Engine | Optional progression and authorized narrative requests |

These references specify semantic compatibility. They do not establish mandatory compiled library dependencies.

### E1.2 Change map

| Base section | Extension |
|---|---|
| §§2–7 | Add domain profiles, generic typed records, optional domain collections, and authority partitions. |
| §§8–13 | Add generic lifecycle, collections, incarnation identity, derived values, and concealed state. |
| §14 | Add scoped replaceable decision providers and provisional decision state. |
| §§15–16 | Add compound operations, active rules, ordered effect resolution, and invariant stabilization. |
| §§17–20 | Add procedural windows, deferred work, fencing, and explicit commitment boundaries. |
| §§21–24 | Add capabilities, model interfaces, checkpoint extensions, and rule schemas. |
| §§25–31 | Add diagnostics, reference domains, verification, and implementation gates. |

## E2. System boundary and profiles

- ED-A001: EDICT shall run as a native library without a graphical host, ANIMUS, OMEN, ORACLE runtime, or NEXUS coordinator.
- ED-A002: EDICT shall accept game-native and external decision providers through a documented interface. It shall also operate without autonomous decision providers.
- ED-A003: EDICT shall own only the configured authoritative state scopes. A host may own physical transforms, collision, combat execution, or other state scopes. An external provider may own a distinct state partition.
- ED-A004: Only the transaction manager shall commit changes to EDICT-owned state. External results, decision proposals, rules, and progression requests shall use validated commands or effects.
- ED-A005: A domain profile shall declare required modules, record types, rule semantics, clock policy, authority scopes, capabilities, and configuration limits.
- ED-A006: A profile shall not require unused domain collections, entity attributes, decisions, or a geographic graph. The profile shall preserve all applicable base invariants.

Support the following reference profiles. A profile can combine other compatible capabilities.

| Profile | Required domain capabilities |
|---|---|
| Minimal | Typed records, transactions, commands, events, queries, persistence |
| Persistent society | Base individual, institution, relationship, geography, resource, and knowledge modules |
| Spatial gameplay | Generic entities, optional places, host execution tasks, timed operations, effects |
| Strategic simulation | Production, allocation, authority, commitments, optional autonomous decision collection |
| Abstract rules | Nonspatial records, collections, rule composition, procedural windows, optional hidden state |

The base `WorldState` collections in §7 remain supported in the persistent society profile. In other profiles, unused collections may be absent from physical storage if the schema declares them inactive. An inactive module shall reject its operations with `MISSING_CAPABILITY`. Do not interpret an inactive module as a successful empty operation.

ED-A007: An application shall be able to create an empty minimal world with only generic records, then load domain-specific content. It shall not create dummy individuals, places, institutions, or resource accounts to satisfy core requirements.

## E3. Generic records, collections, and identity

### E3.1 Records

Extend the entity registry to support arbitrary registered entity types. Each type shall declare field types, optional fields, reference constraints, default values, permitted lifecycle transitions, indexes, visibility, and mutation permissions. Permit composite records through schema-defined components. Use qualified type IDs.

A record shall contain a stable `id`, `type_id`, lifecycle state, schema version, creation reference, and authoritative fields. An entity may have a controller, owner, location, or associated account. None of these fields shall be mandatory for all types.

Distinguish identity, ownership, control, membership, and execution authority. A change of controller shall not automatically transfer ownership or resource balances. Use the applicable domain rules to determine related effects.

### E3.2 Collections

Support unordered sets, ordered sequences, bounded multisets, and keyed collections. A collection definition shall specify membership types, capacity, uniqueness, order semantics, visibility, and permitted mutations.

Provide typed operations for insertion, removal, movement, swap, reorder, and shuffle. Apply mutations through the transaction manager. Moving a record between exclusive collections shall remove and insert it atomically. Preserve order for sequence collections. Use canonical order for unordered collections. A shuffle shall use a designated deterministic random stream.

Permit observer-specific visibility of collection existence, size, order, membership, and record fields. A visible size shall not imply visible membership. Do not expose concealed order through pagination, sort order, IDs, or derived values.

### E3.3 Incarnation identity

ED-A008: Support domain-defined identity renewal on specified transitions. Keep a stable persistent record ID and an optional incarnation counter or object ID. A reference shall declare whether it identifies the persistent record or a specific incarnation.

For example, a card moving from one zone to another may become a new rules object while retaining the persistent card ID. A retired incarnation shall not satisfy an active object reference. A domain may configure explicit exceptions that preserve an incarnation across a transition.

Record transitions and preserve historical references. Do not apply incarnation renewal to all entity relocation operations. The persistent society profile shall preserve individual identity during relocation.

## E4. State, derived values, and rule sources

### E4.1 State categories

| Category | Definition | Commitment rule |
|---|---|---|
| Base state | Stored authoritative records and values | Transaction only |
| Derived state | Values calculated from base state and active rules | Recompute or invalidate; no independent mutation |
| Pending state | Accepted work, reservations, windows, and continuations | Transaction only |
| Observation | Authorized representation of state or belief | Read-only projection |
| Hypothetical state | Isolated alternative configuration | Model-local operation only |

ED-A009: A derived value shall not duplicate the authority of a base field. Expose base and derived values separately. Persist cached derived values only if the checkpoint can validate their dependency and content versions. A query shall not change authoritative state or consume random values.

### E4.2 Active rules

Extend the rule definition in base §16.1 with rule kind, activation condition, source binding, scope, duration, precedence group, dependencies, combination policy, application limits, and required authority. Retain trigger and effect templates for reaction rules.

A rule definition is immutable within its pinned content version. A rule instance identifies a definition, source, bound parameters, activation state, creation sequence, expiry condition, and scope. A rule instance may originate from content configuration, an entity, an institutional policy, a committed operation, or an authorized host command.

ED-A010: Activate and deactivate rule instances through validated effects. A rule instance shall not acquire authority beyond its source and registered definition. An entity lifecycle transition shall invalidate or deactivate its dependent rule instances according to content policy.

| Rule kind | Function |
|---|---|
| Eligibility | Determine applicability of an operation or target |
| Restriction | Prohibit an operation under specified conditions |
| Permission | Permit an operation within a declared authority scope |
| Cost modifier | Modify a proposed cost before commitment |
| Derived modifier | Modify a calculated value or capability |
| Replacement | Transform, split, redirect, or suppress a proposed event |
| Prevention | Remove a specified part of a proposed effect |
| Stabilization | Produce mandatory effects when a state condition holds |
| Reaction | Produce work after a qualifying event |
| Procedure modifier | Request an authorized change to a procedure schedule |

The rule evaluator shall support domain-specific combination policies. Do not assume that a permission always overrides a prohibition, or that a later modifier always overrides an earlier modifier. Validate precedence and conflict policies at content load.

### E4.3 Continuous derived state

Use an explicit ordered evaluation plan for derived values. A profile shall define evaluation groups, dependency order, stable tie-break order, and combination functions. A card-game profile may use layers and timestamps. A strategy profile may use base, additive, multiplicative, and limiting groups.

Track field reads and declared dependencies. Invalidate affected derived entries when a source, binding, field, or active rule changes. Recompute the affected dependency closure before authoritative use. Do not scan every rule and record on every query when indexes can identify the affected set.

ED-A011: Reject cyclic derived dependencies unless the profile declares a bounded, deterministic fixed-point procedure with convergence conditions. If evaluation does not converge, return a defined failure. Do not publish a partially evaluated value as valid authoritative state.

### E4.4 Example rule definition

The following fixture uses an active infrastructure entity to increase a derived production value. It does not define a mandatory economy rule.

```yaml
id: example:powered_workshop_bonus
kind: derived_modifier
source_type: example:generator
activation:
  op: eq
  args: [{field: source.status}, active]
scope:
  entity_type: example:workshop
  predicate: example:connected_to_source
writes: [production_rate]
depends_on: [source.status, network.connection, target.base_rate]
precedence_group: additive
combine: add
value: 2
```

When the generator becomes inactive, invalidate the affected workshop values. Do not implement an inverse subtraction from stored base production. Recalculate from the currently active rules.

## E5. Operation and effect resolution

Extend the resolution sequence in base §15.2. Preserve atomic commitment and authoritative precondition checks. Distinguish proposed events from committed events. A proposed event shall not enter the public event journal.

### E5.1 Operation definitions

An operation definition shall declare parameter schema, actor eligibility, permission, target constraints, cost calculation, reservation policy, effect program, outcome alternatives, timing policy, required procedure window, and failure disposition. A profile may define operations that have no autonomous actor.

Provide typed effect programs for conditional branches, bounded iteration, references to earlier effect results, local variables, and ordered sequences. Require explicit bounds on iteration and recursion. Reject unknown operations, effects, and invalid references before activation. Do not execute arbitrary strings as code.

ED-A012: Each effect handler shall declare affected record types, read and write scope, numeric semantics, failure policy, and invariant requirements. An extension shall use transaction-local state and authorized effect constructors, not direct mutable access to the state store.

### E5.2 Resolution stages

| Stage | Operation |
|---|---|
| 1 | Validate the command envelope, operation ID, issuer, lease epoch, and schema. |
| 2 | Validate the applicable procedure window, actor, permissions, and target references. |
| 3 | Evaluate authoritative preconditions and applicable restrictions. |
| 4 | Compute modified costs and reserve or pay them according to domain policy. |
| 5 | Generate proposed outcomes and effect events in the transaction-local view. |
| 6 | Apply applicable replacement and prevention rules before affected effects become final. |
| 7 | Apply the resulting effect group in the declared sequential or simultaneous mode. |
| 8 | Evaluate invariants and mandatory stabilization work at the applicable boundary. |
| 9 | Register triggered work and update receipts, schedules, and derived dependencies. |
| 10 | Commit the complete required unit and publish its committed events. |

A profile shall declare which stages occur at initiation and which occur at deferred resolution. Costs that were legally paid at an earlier committed initiation boundary shall not be refunded automatically if later resolution fails. Use the domain cancellation or refund policy.

The default persistent society profile may use the base §15 immediate action sequence when no extended rule kind is active. Its results shall remain equivalent to the base behavior.

### E5.3 Replacement and prevention

A proposed event shall contain a stable transaction-local proposal ID, type, actor, subjects, typed parameters, source operation, and transformation history. Match applicable rules against the current proposed event. After each transformation, evaluate newly applicable rules according to the profile.

ED-A013: A profile shall specify rule applicability, precedence, conflict selection, repeated-application limits, and termination conditions. A rule shall not apply twice to the same proposal lineage unless the profile explicitly permits it. A split event shall preserve parent lineage. Do not create a new proposal identity to evade an application limit.

If the domain permits an authorized participant to choose between competing replacement effects, establish a persisted choice request at a permitted transaction boundary. Do not select an arbitrary winner unless the domain policy permits automatic choice.

A replacement may cancel a proposed event. In that case, do not commit the original event as an occurrence. A profile may emit a separate authorized audit event describing suppression. Respect its visibility policy.

### E5.4 Atomic and simultaneous effects

An effect group shall specify whether effects use the prior group state or the result of earlier effects in the same group. For simultaneous effects, calculate from one declared snapshot, then combine writes using domain-defined conflict rules. Reject unresolved write conflicts. Validate the complete group before commitment.

ED-A014: If a required effect fails before the commitment boundary, restore transaction-local state, reservations, random counters, and provisional event IDs. Do not roll back unrelated earlier committed operations. A partially completed multi-boundary operation shall use its declared failure or compensation policy.

## E6. Invariants, stabilization, and reactions

Distinguish storage invariants from domain stabilization conditions. Storage invariants must hold at every commitment boundary. Domain rules may permit transient conditions inside an unresolved operation.

For example, a domain can allow an entity to have a nonpositive effective attribute during an effect group, then require its removal at the next stabilization boundary. Do not encode every game outcome as a universal storage invariant.

ED-A015: A stabilization rule shall specify its evaluation boundary, condition, effects, priority or simultaneous group, and termination policy. Reevaluate affected conditions after each stabilization group. Continue until no mandatory stabilization rule applies or a declared failure limit is reached.

If a mandatory stabilization process reaches its limit, do not expose an invalid final state or advance to unrelated decisions. Abort the uncommitted unit, or retain an isolated continuation with a locked procedure scope. The profile shall define the permitted recovery and terminal failure policy. Deferred reaction limits in base §16.3 remain applicable to work that can legally continue at a later boundary.

ED-A016: Triggered work shall identify the committed cause or the transaction-local event that will be committed with it. Collect triggers at the specified timing boundary. Evaluate conditions against the appropriate pre-event, post-event, or later resolution view. Preserve duplicate-application protection from base §16.3.

A profile shall distinguish immediate mandatory processing from optional or delayed reactions. Do not reorder required reactions to fit an unrelated tick schedule. Use a stable order for all ties that the domain does not assign to a participant.

## E7. Deferred operations and procedural state

### E7.1 Pending operation records

Extend scheduled actions and external tasks with a generic deferred operation service. Each operation shall contain operation ID, actor, owner, definition, parameters, target reference semantics, initiation revision, cost and reservation disposition, status, resume condition, interruption policy, continuation data, and correlation ID.

Use these lifecycle states where applicable: `proposed`, `accepted`, `waiting`, `ready`, `resolving`, `completed`, `failed`, `cancelled`, `expired`. A profile shall declare legal transitions and terminal states. Revalidate relevant conditions at resolution. Retain the distinction between failure of an operation and a successful operation with an unfavorable outcome.

Support FIFO, LIFO, priority, and explicitly selected pending-operation ordering. A profile may use a stack for responses to pending operations. Do not require a stack in the persistent society profile.

### E7.2 Procedure windows

A procedure window is a committed authorization context for a specified class of operations. It shall contain procedure ID, instance ID, phase or step, eligible actors, permitted operation classes, selection policy, deadline or work limit, and transition rules.

ED-A017: Support a host-command-driven procedure that does not advance the simulation clock for every player choice. Distinguish logical tick, operation sequence, procedure step, and committed revision. Several operation boundaries may share a logical tick. Preserve monotonically increasing revisions and event sequences.

Extend base §§17 and 21 to permit a `resolve_boundary` operation for profiles with procedural windows. The base `step` and `advance_to` behavior remains unchanged in the tick-based profile. A profile shall declare its permitted boundary types. Do not advance a clock in response to a query or a decision request.

A window may collect sequential choices, simultaneous declarations, or pass acknowledgments. A profile shall define when to reset passes, reveal declarations, advance priority, close a window, and resolve a pending operation. Validate every submitted choice against the current window and revision.

### E7.3 OMEN boundary

ED-A018: EDICT shall retain authoritative validation of world operations and rule-sensitive procedure gates. OMEN may own an authored progression graph and propose transitions. It shall not independently authorize a world operation that fails the EDICT rule evaluator.

For a procedure with world-rule-sensitive gates, register the minimal authoritative phase/window record in EDICT. An OMEN graph may observe this record and submit a transition request. Commit the transition through EDICT. OMEN shall consume the committed result and update its occurrence state. Do not maintain two independently mutable authoritative copies of the same phase.

A narrative-only sequence may remain entirely under OMEN authority when it has no world-rule implications. An EDICT deployment shall be able to execute the reference abstract procedure without OMEN.

### E7.4 Interruption and waiting

Do not retain an open storage transaction while waiting for a human choice, external response, or long-running computation. At an authorized boundary, commit a pending-operation record and its required resources, then release the transaction. On resumption, validate its current continuation, authority, and relevant revisions.

If a domain requires an atomic unit to remain incomplete until a choice arrives, retain its isolated provisional state and lock its affected scope. Expose only the previous committed state and the permitted choice projection. Persist the continuation or abort it under the declared recovery policy. Do not report provisional effects as committed.

## E8. Information and observer-scoped evaluation

Extend base §13 to generic records, collections, effects, procedure windows, operation receipts, and rule instances. Keep authoritative facts, observer knowledge, and hypothetical beliefs separate.

ED-A019: A legal-action enumeration for a decision owner shall use only the permitted observation context. The authoritative resolver may reject a proposed action because of a concealed condition, but the rejection shall expose only the information that the domain allows the actor to obtain. Do not disclose hidden state through diagnostic fields, candidate counts, error text, hashes, or query timing contracts.

Provide separate privileged and observer-scoped query surfaces. A privileged state hash shall not be distributed to unauthorized agents when the hash could disclose concealed information. Use a projection hash for an observer view when required.

Support explicit reveal, conceal, forget, observe, and disclose effects. Define whether a reveal permits later recall after a collection changes. Use persistent belief records when the domain requires memory. Do not substitute actual hidden state for a missing observation.

## E9. Decision authority and ORACLE integration

Retain the default scoring procedure in base §14.3 as a reference decision module. It shall not be mandatory for every profile.

ED-A020: Register one active decision authority per entity or collective and declared decision scope. Permit human controllers, host callbacks, native decision libraries, ANIMUS agents, and external deciders. Reject overlapping scopes unless an explicit partition establishes disjoint authority.

Provide observer-scoped contexts with identity, input frontier, available goals and beliefs, permitted candidate operations, procedure window, budget, and lease epoch. Accept typed proposals and revalidate their authority at resolution. A decision provider shall not commit world effects or modify EDICT random streams directly.

When ANIMUS owns agent motivations, plans, or decision state, EDICT shall not maintain a competing authoritative copy. EDICT may retain goals and beliefs for scopes assigned to its own domain modules. Register ownership and permitted update operations for each scope. When ANIMUS owns decision authority, disable the EDICT reference decision module for that scope only.

A generic constraint or optimization provider may propose an allocation for an EDICT institutional or economic rule. The rule evaluator shall validate the assignment, enforce hard constraints, and commit it through the normal transaction manager. A solver shall not become a resource authority.

### E9.1 Collection profiles

Implement the committed-frontier profile from NEXUS §11 and ORACLE §20. Collect decisions from the last committed frontier and apply them at the next permitted boundary. Reject or revalidate stale proposals according to the action policy. Do not insert late proposals into a committed tick.

Implement the optional same-tick profile by exposing a phase-6 collection hook in base §17. Construct immutable observer-scoped phase views after phases 1–5. Collect proposed intents before phase 7. Do not perform irreversible external execution in the hook. Use deterministic limits and stable intent IDs.

For stateful providers, use a decision transaction ID and prepare, commit, and abort semantics. A failed tick shall discard provisional provider changes and restore random counters. Persist a durable transaction decision before notifying remote participants. Make notification idempotent. Reconcile incomplete acknowledgments before dependent decision work resumes. If a provider cannot prepare provisional state, use stateless collection or the committed-frontier profile.

## E10. Hypothetical execution

Provide two separate capabilities: full isolated world branches and lightweight domain-specific models. The live transaction path remains the authority for actual consequences.

### E10.1 Full branches

ED-A021: An authorized analysis client shall be able to create an isolated branch from a compatible committed checkpoint. Preserve the baseline frontier, content hash, and model version. Use branch-local state, IDs, random streams, receipt tables, journals, and external task routes. Do not alter the parent on branch creation, execution, or destruction.

Disable live external dispatch in all analysis branches. Supply recorded or declared simulated task results. Do not reuse a recorded result for an incompatible task, actor, binding, or input. Report an incomplete branch when a required model or external result is absent.

A privileged full-world branch shall not become an agent decision context unless all exposed state is authorized. Require separate observer-root construction for hidden-information decision jobs.

### E10.2 Lightweight model interface

Implement the ORACLE §15 model contract or provide an adapter to a game-native model. Negotiate capabilities before a decision job begins.

| Operation | Result |
|---|---|
| `describe_model` | Supported operations, numeric semantics, model version |
| `create_root` | Isolated model from an authorized context |
| `enumerate_actions` | Bounded legal or declared candidate operations |
| `fork` | Independent child model |
| `apply` | Model-local transition or rejection |
| `undo` | Restored model state, when supported |
| `sample` | Model-local stochastic outcome, when supported |
| `observe` | Permitted perspective-specific representation |
| `evaluate` | Domain-defined score or objective vector |
| `terminal` | Terminal condition and modeled result |
| `hash` | Canonical model identity |
| `release` | Resource release |

Do not require full EDICT checkpoint serialization, public event journaling, or durable receipts for every hypothetical transition. Support immutable snapshots, copy-on-write state, or reversible operations. Allow application-specific board, graph, card, and economic representations.

ED-A022: An invalid model operation shall not change its input model. Undo, when advertised, shall restore all relevant state including model random counters. A model shall declare omitted rules, approximations, and applicable validity bounds. A model result shall not be treated as an authoritative prediction.

### E10.3 Hidden-state sampling

Construct decision roots from authorized observations and beliefs. A belief-sampling model shall generate possible hidden configurations consistent with the evidence and declared domain constraints. It shall not copy the actual concealed hand, deck order, or opponent knowledge into a decision provider's root.

Use separate model random streams. A sampled result shall not become an actual observation. Validate the selected operation against the current world authority before commitment.

## E11. Integration, authority, and external execution

Use the NEXUS authority, operation, receipt, and event contracts. Preserve base command IDs and canonical payload hashes. Map shared operation IDs to EDICT command IDs and maintain a durable status index. Expose original event identity and causal references through adapters.

ED-A023: A queued command receipt shall not represent a committed outcome. An identical retry shall return the recorded receipt without duplicating effects. A conflicting payload shall return `DUPLICATE_CONFLICT`. If a response is lost, reconcile status before retrying an irreversible external operation.

For each external task, register a single executor route, permitted result schema, operation ID, lease epoch, and authority scope. Validate the epoch at commitment of the result. Reject a result from a revoked executor. A physical executor that cannot fence irreversible external work shall reach a verified safe boundary before transfer or remain suspended for reconciliation.

Use the base external task protocol in §19. Extend task records with idempotency, result correlation, execution epoch, and reconciliation state. Preserve reservations until a declared terminal or compensation policy applies. Do not assume an external action is reversible because an EDICT transaction is reversible.

A host or external simulation may own a field that EDICT reads. Register its revision and authority. Use an explicit input event or permitted projection. Do not claim atomicity across independent authorities unless they implement a shared recoverable transaction protocol. Use durable compensation and explicit intermediate outcomes otherwise.

## E12. Public interfaces, content, and persistence

### E12.1 Public API extensions

Retain the operations in base §21. Add the following operations. Names identify semantic operations; an adapter may expose them through a versioned message interface.

| Operation | Input | Output |
|---|---|---|
| `describe` | World or runtime handle | Versions, capabilities, schemas, authority scopes |
| `get_frontier` | World handle, permitted scope | Committed revision, event cursor, tick |
| `get_command_status` | Command ID, observer context | Permitted receipt |
| `validate_operation` | Proposal, observer context, expected revision | Permitted validation result |
| `enumerate_operations` | Actor, scope, window, cursor | Observer-scoped candidate page |
| `resolve_boundary` | World handle, boundary request, work limit | Result and continuation status |
| `read_windows` | Observer context, filters | Permitted procedure windows |
| `read_pending_operations` | Observer context, filters | Permitted pending operation records |
| `register_decision_provider` | Provider descriptor, authority scope | Registration result |
| `transfer_decision_authority` | Scope, expected epoch, new provider | Transfer receipt |
| `create_branch` | Authorized checkpoint or retained frontier, model policy | Isolated branch handle |
| `close_branch` | Branch handle | Release result |

`validate_operation` shall not reserve resources or commit effects. Its result shall not guarantee future execution. Validate again at commitment. Bind all paginated reads to the declared frontier. For a provider that cannot retain historical frontiers, negotiate a read barrier or return `STALE_CURSOR`.

ED-A024: Expose the native API through a versioned C ABI with opaque handles and explicit buffer ownership. Use fixed-width status codes. Prevent exceptions from crossing the ABI. Define thread safety and lifetime rules. Preserve the JSON-compatible contract from base §5.2. A high-performance adapter may negotiate typed binary or bulk views with equivalent semantics.

### E12.2 Content and extensions

Extend the base content manifest with domain profile, rule kinds, entity schemas, collection schemas, procedure definitions, precedence groups, effect signatures, required capabilities, and optional model descriptors. Pin dependency and content hashes.

Validate reference types, authority, rule dependencies, lifecycle transitions, procedure gates, operation bounds, and visibility before loading a pack. Reject undefined combination policies, unresolved rule priority conflicts, and unsupported required capabilities.

ED-A025: Content shall not grant itself greater authority by defining an operation, permission rule, or extension. A host shall approve executable extension code. Declarative content shall use registered typed operations. Keep extension code outside the authoritative storage implementation. Do not permit untrusted code to bypass the transaction manager.

### E12.3 Checkpoints and replay

Extend the checkpoint envelope in base §23 with the domain profile, generic records, incarnation counters, collection order, active rule instances, pending operations, procedure windows, choice requests, continuation records, decision authority epochs, provider state references, and recoverable transaction decisions. Include all relevant random stream counters and content hashes.

ED-A026: A checkpoint shall contain all committed state necessary to resume a procedure. A suspended uncommitted operation shall either be excluded through a declared abort policy or stored as a separate recoverable provisional record. It shall not be represented as committed world state.

Rebuild derived indexes after restore. Verify the derived-state semantic hash when required. Restore without executing decisions, triggers, or external tasks. Reconcile pending external work and prepared decision transactions before dependent scopes resume.

Record ordered accepted inputs, selected provider outputs, external results, and any nondeterministic input to the resolver. Replay shall not contact a live external decider or executor. Use recorded results that match the original input and provider version, or an isolated deterministic provider. Report divergence at the first differing frontier.

Migrate old checkpoints on a copy. Preserve IDs, journal meaning, and existing resource and commitment records. Assign default profile values for legacy worlds. Reject a migration if it cannot preserve the required semantics. Keep the preceding valid checkpoint.

## E13. Operational limits and diagnostics

Use deterministic budgets for operation enumeration, effect evaluation, rule application, dependency recomputation, stabilization, procedure transitions, and hypothetical search. Each profile shall define its limits and failure dispositions.

ED-A027: Exhaustion of an optional work budget may defer work. Exhaustion of mandatory atomic resolution or stabilization work shall suspend or abort that unit according to the declared policy. The engine shall not report a partial mandatory result as a valid final outcome.

Use sparse typed indexes, incremental dependency updates, stable ordering, and bulk queries. Keep expensive debug trace construction outside the normal execution path when disabled. Do not require JSON serialization for each internal field access or hypothetical transition. Permit direct native algorithm interfaces within the approved trust boundary.

Expose rule activation, source binding, applicable restrictions, cost transformations, proposed event lineage, replacement selections, derived dependencies, stabilization iterations, pending operation status, decision epoch, budget use, and rejection cause. Keep privileged traces separate from observer-facing diagnostics. Inspection shall not change committed state or random streams.

Benchmark the base 100, 1000, and 10000 individual scenarios. Add rule-heavy nonspatial scenarios with configured active rule counts, collection sizes, dependency fan-out, and decision branching factors. Record transaction latency, memory, candidate enumeration throughput, model transitions per second, checkpoint size, and replay duration. Declare hardware, profile, content, and seed. Set performance acceptance thresholds from measured deployment requirements; do not use illustrative throughput values as guarantees.

## E14. Reference applications

Run these fixtures without rendering, a game engine, or another BlackAxiom runtime. Each fixture shall include content, initial state, ordered inputs, expected outcomes, invariants, and replay hashes. Use a host or external provider adapter in separate integration variants.

### E14.1 Existing persistent society

Retain `exchange_network` from base §28. Run the original 30-tick scenario. Verify the original delivery behavior and all base invariants. Run the same inputs with the extended rule service enabled but no additional active rules. Verify equivalent committed domain outcomes. Maintain a migration fixture for the base content and checkpoint formats.

### E14.2 Infrastructure network

Create generic generator, workshop, storage, and access-gate entities. Define connections as typed references. Configure production and access rules that depend on generator availability.

1. Activate the generator. Verify the derived production bonus and gate permission.
2. Start a production operation. Reserve its required inputs.
3. Deactivate the generator. Verify that the derived bonus and permission cease to apply.
4. Resolve the pending production according to its interruption policy. Verify resource disposition.
5. Restore the generator. Verify that derived values are recomputed without accumulated bonuses.

No individual or institution record shall be required for this fixture. A host adapter may execute a gate animation, but EDICT shall own the logical access condition.

### E14.3 Abstract card game

Define a small original card ruleset. Use two player entities, private ordered draw collections, private hands, a public active collection, a discard collection, typed resource accounts, and a pending-operation stack. Provide a configurable alternating priority procedure.

Define cards or abilities that modify an effective attribute, reduce a cost, prohibit an action, replace a damage effect, prevent part of an effect, trigger on removal, and request an additional procedure step. Define a rule that removes an active entity when its effective endurance reaches zero or less at a stabilization boundary.

Execute this reference sequence:

1. Establish a priority window. Reject a proposal from a participant without priority.
2. Accept a damage operation. Pay its cost and place it on the pending stack.
3. Accept a response operation that cancels a specified pending operation.
4. Collect the required passes and resolve the response. Verify that the cancelled operation does not resolve and that paid costs follow the declared policy.
5. Initiate another damage operation. Apply configured replacement and prevention effects. Resolve the resulting effect group.
6. Evaluate mandatory stabilization. Record the removal of a qualifying entity and register its triggered operation once.
7. Move the entity to the discard collection. Verify that its previous incarnation reference is invalid under this profile.
8. Resolve an additional procedure-step request through the authoritative window state.
9. Save with a pending operation. Restore and continue. Verify equivalent receipts, events, and terminal state.
10. Construct an observer-scoped hypothetical model. Sample possible concealed collections. Verify that the decision provider does not receive actual hidden contents.

The fixture is a test of reusable rule mechanisms. A complete implementation of any commercial card game requires its own complete domain ruleset, including specialized ordering, exceptions, and card definitions.

### E14.4 Strategic allocation

Create a resource network with competing requests for limited capacity. Register a reference decision module for one scope and a host callback for another. Introduce an external decision provider variant.

Collect proposals against the same permitted frontier. Resolve contention with stable ordering. Verify that no provider can allocate the same reserved resource twice. Transfer one decision scope to another provider without changing world identity or cancelling unrelated accepted work. Test both committed-frontier and same-tick collection profiles when the latter is enabled.

## E15. Verification requirements

All base acceptance tests remain applicable to their original profile. Implement the following additional tests. A test for an optional capability is mandatory when that capability is advertised.

| ID | Test | Required result |
|---|---|---|
| ED-AT-01 | Minimal nonspatial world | Generic operations execute without individual, place, or institution records. |
| ED-AT-02 | Legacy profile | Base reference scenario and original invariants remain valid. |
| ED-AT-03 | Exclusive collection move | Removal and insertion commit atomically. |
| ED-AT-04 | Ordered collection | Order survives save, restore, and deterministic shuffle replay. |
| ED-AT-05 | Incarnation renewal | Retired object reference fails; persistent identity and history remain accessible. |
| ED-AT-06 | Active rule source | Source removal invalidates dependent derived values without cumulative drift. |
| ED-AT-07 | Precedence | Conflicting modifiers resolve under the declared profile policy. |
| ED-AT-08 | Dependency cycle | Unsupported cycle is rejected; bounded nonconvergence does not publish invalid derived state. |
| ED-AT-09 | Cost and restriction | Modified costs and prohibitions apply before operation commitment. |
| ED-AT-10 | Replacement lineage | Each configured transformation applies only within its permitted limit. |
| ED-AT-11 | Suppressed event | Replaced or prevented occurrence is not falsely recorded as the original committed event. |
| ED-AT-12 | Effect group atomicity | Failed required effect restores the group's uncommitted state and random counters. |
| ED-AT-13 | Simultaneous effects | All effects use the declared snapshot and deterministic conflict rules. |
| ED-AT-14 | Stabilization | Mandatory effects complete before the next disallowed decision window opens. |
| ED-AT-15 | Stabilization limit | Nonterminating mandatory work aborts or suspends; no invalid final state is published. |
| ED-AT-16 | Trigger timing | Trigger matches the configured pre-event or post-event view and applies once. |
| ED-AT-17 | Deferred operation | Pending response resolves under configured ordering; costs follow the declared disposition. |
| ED-AT-18 | Procedure gates | Ineligible actor or operation is rejected without advancing the procedure. |
| ED-AT-19 | Choice and restart | Persisted choice resumes with correct context, authority, and resource claims. |
| ED-AT-20 | Logical time | Multiple procedure boundaries share a tick while committed revisions increase. |
| ED-AT-21 | OMEN request | Graph request cannot bypass authoritative operation restrictions. |
| ED-AT-22 | Hidden information | Unauthorized queries, action enumeration, receipts, and model roots do not disclose concealed state. |
| ED-AT-23 | Decision substitution | Host-native and external providers operate under the same intent and validation contract. |
| ED-AT-24 | Authority transfer | Revoked decision or execution epoch cannot commit a stale result. |
| ED-AT-25 | Same-tick abort | Failed tick discards provisional provider state and restores random counters. |
| ED-AT-26 | Analysis isolation | Branch execution and destruction leave parent state, journal, and random streams unchanged. |
| ED-AT-27 | Lightweight model | Invalid action leaves model unchanged; advertised undo restores the model hash. |
| ED-AT-28 | Hidden-state sampling | Hypothetical sampling uses permitted evidence and does not use actual concealed state. |
| ED-AT-29 | Lost response | Status reconciliation prevents duplicate external effects. |
| ED-AT-30 | Checkpoint continuity | Rules, pending operations, windows, and receipts restore and replay consistently. |
| ED-AT-31 | Content safety | Invalid effect, unsupported capability, or unauthorized rule extension is rejected before activation. |
| ED-AT-32 | Diagnostic isolation | Diagnostic queries and tracing do not change committed state or random draw counts. |
| ED-AT-33 | Standalone operation | Abstract and social fixtures execute with all other BlackAxiom runtimes absent. |
| ED-AT-34 | Native interface | Independent host clients observe equivalent semantics and correct buffer lifetimes. |

Use generated operation sequences to test conservation, reference integrity, lifecycle transitions, hidden-state noninterference, and rollback. Compare a reference rule evaluator with an optimized evaluator over the same inputs. Test fault injection before and after each commitment boundary. For hidden information tests, vary only concealed state and compare the permitted outputs except where the profile explicitly authorizes a disclosure.

## E16. Implementation sequence

Integrate this sequence with base §30. Do not delay the original minimal transaction and resource implementation until every optional rule mechanism is complete.

| Increment | Deliverables | Exit gate |
|---|---|---|
| 1. Generic foundation | Domain profiles, typed records, collections, identity, migration | ED-AT-01–05 |
| 2. Rule composition | Active rules, derived state, precedence, costs, replacement | ED-AT-06–11 |
| 3. Resolution | Effect groups, stabilization, trigger timing | ED-AT-12–16 |
| 4. Procedures | Deferred operations, windows, choices, interruption and persistence | ED-AT-17–21 |
| 5. Decision integration | Observer views, authority, ORACLE and NEXUS adapter contracts | ED-AT-22–25 |
| 6. Model execution | Branch isolation, lightweight model adapter, belief sampling | ED-AT-26–28 |
| 7. Operational integration | Recovery, content validation, diagnostics, native API, reference fixtures | ED-AT-29–34 and full applicable regression suite |

Each increment shall include schemas, interface documentation, deterministic fixtures, and tests. Keep the headless runner operational. Preserve the independent use of the minimal, society, and abstract profiles.

## E17. Definition of completion

The extended EDICT implementation is ready for integration when:

1. The applicable base and addendum acceptance tests pass.
2. A social simulation and a nonspatial rules game run through the same core transaction and journal interfaces.
3. Domain rules can be changed through registered content and extension contracts without modifying the transaction manager.
4. Entity-supplied rules activate, expire, and affect derived values and operation resolution correctly.
5. Deferred operations and procedural choices survive save and restore.
6. External and game-native deciders can submit valid proposals without obtaining write authority.
7. Hypothetical execution cannot change live state or disclose unauthorized hidden information.
8. The original persistent society reference profile remains available.
9. Native integration contracts, schema versions, supported capabilities, and measured operational limits are published.
10. Other BlackAxiom runtimes remain optional dependencies.
