# BlackAxiom EDICT

**What it is for.** EDICT holds authoritative state and decides which changes to it are permitted. The domain can be physical, social, economic, procedural or abstract: a door, a parliament, a tannery and a deck of cards are all definitions, relationships, operations and rules on the same machinery. The society features listed below are one use of it; `Minimal`, `SpatialGameplay` and `AbstractRules` profiles are others. EDICT does not decide what an actor wants (ANIMUS), judge what a development means (OMEN), or draw or move anything (the host). How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Deterministic, headless authoritative world simulation engine. Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`).

```
cargo test                                   # 227 tests (+ 4 ignored release benchmarks: base AT-01..AT-28, Addendum 01 ED-AT-01..ED-AT-34, contract, vocabulary, causes, appointments, initial records, scoped leases, narrative requests)
cargo build --release                        # builds rlib + cdylib (include/edict_sdk.h)
cargo run --release --bin edict -- scenario --ticks 30
cargo run --release --bin edict -- batch --from 1 --to 5
cargo run --release --bin edict -- bench 1000 --degree 4 --frequency 10
cargo test --release --test benchmarks -- --ignored --nocapture   # the spec 26 budgets of audit/ba-car-001/BUDGETS.md
```

Rule expressions read event payload keys via `event_field`; metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`. They read generic entities (`attr`), balances (`balance`) and domain records: `record` (one field of an individual, office, fact, commitment and so on), `dimension` (a directional relationship dimension; an absent edge reads as its initial value), `belief` (a holder's confidence; no belief reads as unknown) and the bounded queries `count` and `first` (records whose fields match, with a required `limit`). A rule can therefore adjust a relationship by an amount rather than only overwrite it, and mirror a change onto the reverse edge (below).

Facts follow spec 13.1: `core:define_fact` gives a predicate its cardinality (`one` or `many`) and kind (`current` or `historical`); `core:assert_fact` records a validity interval (`valid_from`, `valid_until`) and a `source_event`. A historical fact never changes: `core:update_fact` refuses it, and a correction is a new fact that names the old one in `corrects` (the old one keeps its value and gains `superseded_by`). A fact is read by who holds its observer policy (Addendum 01 E8): `visibility` on `core:define_fact` (every fact of the predicate) or on `core:assert_fact` (that fact; a correction keeps the policy of the fact it corrects). A fact whose policy an observer does not hold is in none of that observer's answers: the shared fact queries (`facts`, `world_fact`, a field of a fact record) at the current or a recorded frontier, the `records` query, the journal (`fact.asserted`, `fact.corrected`, `fact.updated` and `information.transmitted` carry the fact's policy; `information.delivered` for such a fact is read through the recipient's belief policy) and the lineage of a historical query (`tests/observer_scope.rs`). A fact that names no policy is public and its record is as before.

## Implemented

- **Core, Time, Determinism, Persistence (§6–7, §17–18, §20, §23)**: 10-phase tick pipeline (`Phase` 1–10), phase-aware scheduled work (`schedule_work`), sparse advancement (`advance_to` crosses ticks that have no due work and runs the boundary ticks; `WorldConfig::sparse_advancement = false` is the tick-by-tick reference path; below), seeded SplitMix64 RNG streams, causal event journal with filtered journal reads (`EventFilter`, `read_events`), checkpoints with SHA-256 checksums and accepted `command_log` (suffix after the checkpoint cursor by default, or full log via `WorldConfig::checkpoint_full_log`), v1→v2→v3→v4 migration (`tests/fixtures/checkpoint_v1.json`, `checkpoint_v2.json`, `checkpoint_v3.json`; format 3 adds the envelope's `decision_leases`, each lease's scope (whole-actor `actor` or disjoint partition `actor#operation`, keyed by NEXUS's `LeaseManager`), holder, epoch and active flag (Addendum 01 E12.3, "decision authority epochs"), which a restore, a recorded checkpoint's reconstruction, a replay (including same-epoch revocations) and a branch rebuild, so the command fence and the reference module's standing down survive a save and load without a format bump; a v1 or v2 checkpoint restores with none), deterministic replay (`replay`, `replay_from`), historical frontier queries with causal lineage and single-entry reconstruction cache (`record_checkpoint`, `query_at_frontier`, `Provider::query_at`; a recorded checkpoint keeps the state of its frontier and reads the world's own journal and log, so what history retains grows with the checkpoints' states and not with checkpoints times the journal; the receipt index (`state::Receipts`, spec 21.1) is kept in sealed segments that every copy shares (a tick's backup, a recorded checkpoint) and a small head of recent writes, so neither a tick's rollback copy nor a checkpoint copies the receipts the world has accumulated; a query's lineage is read off an index of the journal by subject and cause, kept as events commit; and a query's reconstruction holds the journal after its checkpoint and only the earlier events a tick may read again (a journal read at its frontier, `changes_since`, is answered from the world's own journal to the frontier's cursor, and its invariant checks under `invariant_check_interval` count the events before the checkpoint from the ledger the checkpoint kept, so a historical query reads every projection and runs every check a whole reconstruction would), and each receipt keeps its canonical JSON, which the state hash streams (the same canonical hash, `State::hash`), and a full segment (65,536 receipts) is never rebuilt, so neither a tick, nor the history retained per checkpoint, nor a warm historical query costs more as the world ages, and a cold one only by the hash of the receipts its state holds (BA-CAR-001 ED-01.T1, ED-04.T3; `history_footprint` measures what history retains, each shared part once, `tests/receipts.rs`); the log holds every accepted input a reconstruction re-executes: commands, procedure boundaries, cancellations (a queued command cancelled under NEXUS's withdraw reason, `tick aborted`, is withdrawn: answered `cancelled`, then forgotten, so `status` answers `UNKNOWN_REFERENCE` and the same id offered again runs as a new operation; any other reason keeps the `cancelled` receipt; `replay_from` with a log that begins with the checkpoint's own log suffix replays from where that suffix ends, so a withdrawal and its retry in the checkpoint's tick are not offered to its state again; `tests/contract.rs`), explicit host triggers, work a host schedules, the record of a contract reservation, and a decision hook's outputs, which a replay resolves at the tick that collected them without asking a decider; `tests/history.rs`), full state/RNG/module rollback on tick failure, and `branch_clone`. Rule reactions use an event-type index built once from the content; `WorldConfig::reference_rule_evaluator` runs the reference evaluator instead, a scan of every rule in content order for each committed event, and seeded generated sequences (commands, cancellations, transfers, boundaries, host triggers, decision leases and commands for leased actors, checkpoints) give the same state, journal and rule traces through both (Addendum 01 E15; `tests/verification.rs`).
- **Social, Geographic, Economic & Knowledge Model (§8–13, §19)**: Individuals (create, availability, relocate, deactivate, archive), places with capacity and least-cost routing, institutions, memberships, offices with an appointment procedure applied at the decision phase (`fill_vacancies`: a fixed-order default, or a question the host or a decision provider answers), appointments that record the event that authorised them, scoped authority grants with revocation and validity windows (deny overrides), institutional decisions (majority, weighted, consensus, delegated, external), rich resource definitions (`ResourceDef` with account capacity, debt, `conserved`/`conserved_total` enforced by the transaction manager at every commit (a unit that would change a conserved resource's accounts other than through the ledger events it commits, take a declared total above it, or consume any of a declared total is refused `INVALID_TRANSITION` and rolled back, by command, rule effect, host trigger or boundary; the total is issued by production in one unit or several; `tests/conservation.rs`) and checked by `check_invariants`, which `WorldConfig::invariant_check_interval` runs every n ticks in production (spec 29.1: a tick that fails it is refused whole), and `expiry_ticks`: each credit of the type expires that many ticks after it was made, in phase 3, with `resource.expired`; a debit takes the credit that expires first, a transfer credits the recipient afresh, a reserved quantity does not expire until it is released, an account's outstanding credits are its record's `expiring` field, and conservation counts an expired quantity as leaving through its own sink; `tests/resource_expiry.rs`), atomic single- and multi-leg `core:transfer` (`legs`), commitments with settlement/expiry, facts (`assert_fact`, `update_fact`), delayed information channels (`create_channel`, `transmit_information`, Phase 5 delivery) and holder-scoped beliefs without duplicate-source corroboration (`set_belief` about a fact record or about a proposition the holder names: subject, predicate, value, which is how an actor's belief reaches the world through the contract; the `belief.updated` event carries the committed content so a projection is written from it), external tasks with atomic reservations, idempotent resolution, cancellation, and expiry (`read_pending_tasks`), and directional relationship dimensions whose every change (command, intent, rule, decay) is committed with its earlier value, the change applied and its cause.
- **Goals, Actions, Decision Hook & Rules (§14–16)**: Declarative goal evaluation (completion & deadline expiry), declarative action catalog (`ActionDef`) with candidate scoring/budgets, Phase-6 `DecisionHook` + Phase-7 stable-order concurrent intent arbitration, and rules supporting event, scheduled, state-transition, and host triggers with per-tick limits, deduplication, and cooldowns.
- **Extension Modules (§5.1, §24.2)**: Executable modules (`edict::module`), dependency-ordered loader rejecting missing dependencies, cycles, and duplicates; manifest-restricted effects; module state persisted in checkpoints (`module_state`).
- **Projections, Reports, Invariants & CLI (§21, §25, §27–29)**: Revision-bound paginated queries (`query_paged`, `StaleCursor`), observer-scoped projections (`entity_status`, `institution_structure`, `local_resources`, `commitments`, `active_goals`, `scheduled_work`, `pending_tasks`, `changes_since`), read-only reports (`generate_reports`), non-authoritative decision traces (`DecisionTrace`), full invariant verification (`check_invariants`), headless `edict` CLI (`validate|scenario|batch|inspect|history|compare|invariants|reports|bench`), and the `exchange_network` reference scenario.

- **Addendum 01 (`edict::ext`, `edict::general`, `edict::abi`, `include/edict_sdk.h`)**: Domain profiles (`Minimal`, `PersistentSociety`, `SpatialGameplay`, `StrategicSimulation`, `AbstractRules`); incarnation identity; active rule evaluation (derived values, cost modifiers and restrictions with cycle rejection), proposed-event replacement/prevention lineage, simultaneous write conflict detection, decision authority epoch fencing, reversible `LightweightModel`, and the `edict_*` C ABI (version 2, `include/edict_sdk.h`: the section 21 and E12.1 operations, `validate_content`, `create`, `submit`, `step`, `advance_to`, `query`, `read_events`, `read_pending_tasks`, `checkpoint`, `restore` with the content it was written under, `state_hash`, `close`, `describe`, `get_frontier`, `command_status`, `cancel_command`, `validate_operation`, `resolve_boundary`, `read_windows`, `read_pending_operations`, `register_decision_provider`, `transfer_decision_authority` and `create_branch`, each JSON in and JSON out with a fixed-width status and spec 21.2's structured error, caller-freed buffers, a leak count, and the lifetime and threading rules in the header; an independent C client built against the header sees what the Rust client sees, `tests/c_abi.rs`; `enumerate_operations` is not exposed because the native API has no such operation). See "General-purpose state" below for collections, procedures, pending operations, stabilization and content invariants.

## Action definitions and their lifecycle (EDICT §14.2, §15, §19.1; Addendum 01 ED-A019)

An action definition carries the fields spec 14.2 names, each validated when the content loads (`ActionDef::parse`; an unknown field, a score term that is not an integer, a scheduled action without `duration_ticks`, an unknown execution mode or parameter type, a cost without its quantity, an outcome alternative with an unknown key, or a target selection over a collection expressions may not read is `INVALID_SCHEMA`): `required_capabilities`, `precondition`, the six score terms, `parameters` (expressions that supply parameters), `effects`, `execution_mode` (`immediate`, the default, `scheduled` with `duration_ticks`, or `external`), `reservations` and `costs` (lists of `{account, resource, quantity}` with expressions), `interruption_policy` (`cancel`, the default, or `complete`) with `interruption_effects`, `cancellation_effects` and `failure_effects`, `parameter_types` (each parameter `string`, `integer`, `bool` or `value`; a parameter of another type, or a required one that is absent, is refused at execution), `targets` (`{parameter, collection, where, limit}`: one candidate per matching record, in canonical order, at most `limit`, the precondition read with the binding in place; the reference module then never crosses ticks, ED-02), `requires_authority` with an optional `authority_scope` (the actor must hold a grant for the action, spec 10.4), `outcomes` (alternatives `{name, when, effects}`: the first whose condition holds names the outcome and supplies the effects, else the action's effects with outcome `default`; the receipt's `details.outcome` names it) and `on_rival` (`reject`, the default, or `defer`: spec 15.3).

- **Immediate** (spec 15.2): the command, the outcome's effects and the costs apply in one transaction; the reservations are checked and released within it.
- **Scheduled** (spec 15.4): at the start the required resources are reserved and a `scheduled_actions` record is stored (due tick, participants, parameters, remaining work, interruption policy, reservation ids, the causing events) with `action.scheduled`; at phase 3 of the due tick the action is validated again and completes with its command, effects and costs, releasing what it held (`action.completed`), or fails with its `failure_effects` (`action.failed`, code on the record). A participant who is deactivated interrupts it by its policy: `cancel` applies the `interruption_effects`, releases the hold and ends the record as cancelled (`action.interrupted`); `complete` completes it at once. `core:cancel_scheduled_action {id}` applies the `cancellation_effects` and releases the hold (`action.cancelled`); a second cancellation or one of an unknown record is refused. Sparse advancement stops at each due tick; a checkpoint while the action runs restores to the same completion, and the command log replays to it. The invariant checks refuse a running record whose due tick has passed (`tests/action_lifecycle.rs`).
- **External** (spec 14.2, 19.1): the intent becomes an external task of kind and `action_id` the action, holding the action's reservations; the host's result names the `outcome` the action's rule chose (refused with `INVALID_SCHEMA` if it names another), and that outcome's effects and the action's costs apply as the task completes, in the same transaction.
- **Rivals** (spec 15.3): intents of one tick resolve in priority order; when an earlier one removes a later one's precondition, the later intent is rejected (a failed receipt) or, by its action's `on_rival: "defer"`, kept in `deferred_intents` without a receipt and resolved again at the next tick until it resolves.
- **Legal actions** (`World::enumerate_operations(actor, observer)`, the `operations` query `{kind: "operations", actor}` through `Provider::query_at`, and `edict_enumerate_operations` in the C ABI): every content action of the world with the eligibility the observer may know: `true`, `false`, or `null` when the precondition depends on state the observer may not read (concealed facts, another holder's beliefs, private attributes). The precondition is read on the truth and on a projection that differs only in that concealed state; equal answers are the observer's and different ones are unknown, so two worlds that differ only in concealed state give one observer the same enumeration, counts and all. An observer enumerates only its own actions. A refusal receipt says "the precondition of X does not hold" whether the condition is false or unknown.

## Relationship stores: the present boundary (EDICT §11.1)

EDICT keeps two stores for relationships, and no write reaches both: `State.relationships` is authoritative for the existence and kind of a directed edge and its attributes (`core:relate`, `core:unrelate`, the `relationships` query, cleaned by `core:archive_entity`, counted by the diagnostics); `records["relationship_dimensions"]` is authoritative for the values of defined dimensions between two individuals (`core:set_dimension`, decay, the `dimension` expression, `SharedQuery::Relationship`), which §11.2 reads as its initial value when absent and which outlive an archived individual as history. Unifying them into §11.1's single record needs a saved-data migration, which is the owner's choice (`OWNER ED-R03.T6` in the BA-CAR-002 fix report). `tests/relationship_causes.rs` pins the boundary.

## Institutional procedures and external tasks (EDICT §10, §19)

- An appointment requires the office's `required_capabilities` (spec 10.3), whoever makes it: a command, the fixed-order default or the answer to a question.
- A grant (`core:grant_authority`) identifies its grantor (an individual, institution or office it names, else the issuer of the command) and its `revocation_conditions`; `core:revoke_authority` takes a `revoker`, who must be the grantor. A grant with a `scope` authorises only a request that names that `authority_scope`. Permission is resolved over the individual, its institutions and its offices with deny-overrides, unless the charter of every institution the individual belongs to that names a rule declares `authority_combination: "allow_overrides"` (`tests/institutions.rs`).
- The `external` procedure's question is a task (`institution_decision`) carrying the proposal, the procedure, the participants (the active members and their weights), an optional `expires_tick` and a `late_results` policy; its result names the `outcome` (`accepted` or `rejected`) and commits `institution.decided`. While another authority holds the decision scope of the institution (ED-A020), only that holder may answer. A vote is cast by an active member and is `yes`, `no` or `abstain`; anything else is refused, and the weighted, majority, consensus and delegated tallies are unchanged (frozen under D4 (a)).
- An office's `appointment_expires_ticks` gives its question a deadline. An expired task is `expired`: with `late_results: "reject"` (the default) a late result is refused; with `"accept"` it is still applied. A task may carry `action_id`, `participants` and a `permitted_result` schema (field: `string` | `integer` | `bool` | `value`) that its result must match. Task states are spec 19's: `pending`, `accepted`, `completed`, `failed`, `cancelled`, `expired`; the `resolved` of earlier formats is migrated to `completed` by checkpoint format 4 (`tests/fixtures/checkpoint_v3.json`).
- Reservations end with the work that held them: a pending or accepted task cancelled or expired, a task naming a deactivated individual, and a commitment reaching a terminal state (`core:create_commitment` takes `reservations`) give back what they held (spec 8.2, 12.2, 12.3).

## Topology queries (EDICT §9; ANIMUS §6.4; D6 follow-up)

The world answers the six shared `topology.*` queries through `Provider::query_at` (`nexus::TopologyQuery`: `location`, `connectivity`, `route`, `proximity`, `conditions`, `opportunities`) and advertises exactly those capabilities in the society profile; the minimal profile advertises none and answers `UNSUPPORTED`. An unknown query kind is `UNSUPPORTED` too (`tests/topology.rs`, which runs NEXUS's `check_topology_contract` and `check_topology_substitution` against a non-EDICT provider).

- A place carries `policies` (with an optional `access` record: `allow`, `deny`, `required_capabilities`), `conditions`, `hazards`, `affordances`, `tags`, `place_type` and a `visibility` policy; a link carries `available`, `access`, `distance`, `duration`, `risk` and `visibility` (EDICT §9: "A directed place link shall contain source, destination, travel cost, availability conditions, and access conditions"). `core:set_place`, `core:set_place_link` and `core:unlink_places` change them (`place.changed`, `place.link_changed`, `place.unlinked`).
- `route` is the least-cost path over available links whose access permits the named `who` (`deny` overrides; a missing capability refuses) and through places whose policy admits them; a tie breaks by the lexicographically smaller path. `proximity` is distance in link cost. `opportunities` lists the offers at a place (open, under capacity) and, for the account's owner or an unrestricted host, the owner's available resources there.
- Every answer is observer-scoped: a place, link, offer or slot under a `visibility` policy the observer does not hold is omitted from every topology query, the `records` query and `local_resources`; another individual's balances are not returned. Without a named actor, a restricted access is `permitted: null` (unknown), never true.

## Transaction, restore and resource-safety contracts

- Every mutating transaction uses the copy-on-write backup: a later failed effect or invariant restores all earlier writes in that unit. Module attachment and migration are atomic too.
- Restore validates with the content's resource definitions and the full §23.2/§29.1 invariant set before returning a world. `Checkpoint::restore_checkpoint` assigns the restored world only after those checks pass; unsupported versions and invalid state leave the live world unchanged. Golden fixtures cover v1 and v2 migration and explicit refusal of unsupported versions.
- A NEXUS reservation is tracked only after its reserve command succeeds, is fenced against the account owner's actor and the epoch of that actor's lease (whoever holds it: the reservation carries the epoch, NEXUS §13; another epoch or no epoch is `NOT_AUTHORISED`), disappears only after a successful release, and expires at `expiry_tick` in phase 3. Sparse advancement stops for reservation expiries and configured invariant-check ticks.
- Rule expression parsing and evaluation enforce `MAX_EXPR_DEPTH = 64`: deeper content is `INVALID_SCHEMA`, and deeper programmatic evaluation is `WORK_LIMIT_REACHED`.

### Retiring delivered receipts

By default EDICT answers an identical retry with its recorded result and refuses a changed payload.
An owner of an ordered stream such as `orders.1`, `orders.2` can call
`World::acknowledge_receipts(&ids, keep)` once it has accepted the terminal results.
Keep a stable prefix per producer and use canonical nonnegative decimal integers up to
`i64::MAX`. The window counts acknowledged receipts across streams, in delivery order.

When a result ages out, its number and any unused lower numbers in that stream close permanently.
An existing unacknowledged receipt still wins, including one that's queued. If lower numbers have
been allocated to senders that have yet to submit, use `acknowledge_receipts_with_pending` and
supply the complete outstanding list on each call. A closed id returns `STALE_CURSOR` for any
payload. Leave unordered ids and results that might still need reconciliation unacknowledged.

Checkpoint format 6 includes the closed numbers, exceptions and delivery order in the state hash.
Older saves continue to load. The live receipt index reclaims discarded entries, while recorded
historical checkpoints and replay logs retain their own history.

## General-purpose state (Addendum 01 E3.2, E4.2, E6, E7)

Declarative content in four optional sections of the content manifest, so a package carries them and a world loads
them without SCRIBE (`tests/general.rs` loads a package written as JSON):

- `collections`: collection definitions (E3.2): `kind` (`set`, `sequence`, `multiset` with a `capacity`, `keyed`),
  `members` (entity types), `capacity`, `exclusive`, `visibility` (the observer policy that reads an instance in full),
  `others` (`none`, `size` or `members` in canonical order), `mutations`, `renew_incarnation` (E3.3) and the `stream`
  a shuffle draws from.
- `procedures`: procedure definitions (E7.2): ordered `steps`, each with the `operations` it permits (a content action
  or a command, its `cost`, its `cost_policy`: `pay` (the default: paid when the operation is accepted, then kept or
  refunded on cancellation as `on_cancel` `keep` or `refund` says) or `reserve` (reserved when it is accepted, settled
  from the reservation when it completes, released when it is cancelled, expires or fails; E5.2 stage 4, E7.1,
  spec 12.2), a `resume_condition`), `selection` (`sequential` priority
  with passes, or `simultaneous` concealed declarations), `order` (`lifo`, `fifo`, `priority`, `selected`),
  `reset_passes_on_submit`, `work_limit` and `deadline_ticks`.
- `stabilization`: rules (ED-A015) with a `boundary` (`tick`, `procedure`, `both`), a `group`, an `entity_type` and a
  `condition` evaluated for each active entity of it (bound as the event field `entity`), `effects` (rule effect
  templates) and `max_iterations`; a rule that has not settled within it aborts the unit (`on_limit` `abort`).
- `invariants`: conditions (optionally per entity of a type) that hold at every commitment boundary: a transaction
  that would break one is refused, and a tick or a boundary that ends with one broken is rolled back.

What exists is state changed only through the transaction manager by the commands of `schema::GENERAL_COMMANDS`
(`core:create_collection`, `core:collection_insert`/`_remove`/`_move`/`_swap`/`_reorder`/`_shuffle`,
`core:activate_rule`/`core:deactivate_rule`, `core:open_window`, `core:submit_operation`, `core:pass_window`,
`core:cancel_operation`, `core:resolve_operation`, `core:close_window`), active in every profile, hashed,
checkpointed and replayed with the rest. `World::resolve_boundary(requests, work_limit)` is a procedure boundary
(ED-A017): the clock does not move, the revision does; the requests apply at once, every open window settles
(reveal, resolve in order with revalidation, advance a step, close), stabilization and reactions run, the invariants
are checked, and the whole is one atomic unit logged as one accepted input (`core:resolve_boundary`) that replay
reproduces. Reads are observer-scoped: `read_collection`, `read_windows`, `read_pending_operations` and the
`collection`, `windows`, `pending_operations` and `records` queries never show a concealed order or declaration.
The expression form `{"derived": {"entity": e, "field": "f"}}` reads an attribute with the active rule instances
applied (E4.3).

## Hypothetical execution (Addendum 01 E10)

Two capabilities, apart from each other and from the live world, which stays the authority for what happens.

**A full branch** (`World::create_branch(source, policy) -> Branch`, `World::close_branch`; E10.1, ED-A021). The
source is the world as it stands, a committed checkpoint of it (same world id and content hash, or the branch is
refused) or the frontier of a past tick the world can reconstruct. The branch keeps its baseline frontier and state
hash, the content hash and the policy's model version. Its state, identifiers, random streams (continued from the
source, or restarted from `BranchPolicy::seed`), receipts, journal and command log are its own: nothing the branch
runs and nothing done to it reaches its source, and the source goes on as a world that never had a branch. A branch
dispatches nothing live: the source's decision hook is not carried over, and `Branch::advance_to` answers an open
external task from the results the policy declares (`SimulatedTaskResult`: one kind, subject and request; never
reused for another). What it could not stand in for it reports in `Branch::incomplete`. A branch holds the whole
world, so it is not a decision context for an actor who may not read all of it. `World::branch_clone` is the bare
copy it always was; it shares a `CollectorHook`'s collector with its source.

**A lightweight model** (`edict::LightweightModel`; E10.2, E10.3, ED-A022). `create_root(provider, observer,
frontier, spec)` builds the root through the provider contract alone: the facts that observer may read at that
frontier (`SharedQuery::Facts` through `Provider::query_at`, the current frontier or a recorded one). A fact the
observer may not read is not in the root; the model can only suppose it, from the values its `ModelSpec` declares it
could have, with the model's own stream (`sample`), kept apart from what was read. The rest of the E10.2 table:
`describe_model` (operations, integer numbers, version, what the model omits and approximates and for how long it
holds), `enumerate_actions` (the declared actions legal in the model, bounded), `fork` (an independent child with
a stream of its own), `apply` (a transition, or a rejection that leaves the model as it was), `undo` (stream
counters included), `observe`, `evaluate`, `terminal`, `hash`, `release`. No model operation reads or changes a
world. ORACLE's own model is built from the same contract calls; EDICT links neither ORACLE nor any other engine.
`tests/hypothetical.rs` holds both, with a world that differs in a concealed fact alone giving a restricted observer
the same root, samples and results.

## Benchmarks (spec 26)

`edict bench <individuals> [--degree N] [--frequency P] [--ticks N]` runs the workload of `edict::benchmark` in
release: N individuals, each with an account, an active goal and `--degree` relationships, and a content action due
for `--frequency` percent of them each tick (a rotating subset), so every tick enumerates N candidates at the decision
phase and resolves the due intents. It records tick latency (mean, worst), event count, candidate count, checkpoint
size, the state and journal sizes, the working set and its peak, and the state hash. `tests/benchmarks.rs` (ignored
by default) asserts the same workloads against the budgets recorded in `audit/ba-car-001/BUDGETS.md` (BA-CAR-001
ED-01.T1).

Measured 2026-12-06 (AMD Ryzen 9 5900HX, 8 cores, Windows, release; degree 4, frequency 10%, 10 measured ticks),
with the deep-copy tick backup of 99c5d5c and the copy-on-write backup of 0ce952b:

| Individuals | Setup | Worst tick 99c5d5c → head | Mean tick (head) | Events | Candidates | Checkpoint | Peak working set |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 100 | 14 ms | 2.45 → 2.00 ms | 1.7 ms | 100 | 1,000 | 0.55 MB | 13.7 MB |
| 1000 | 139 ms | 32.3 → 26.4 ms | 23.8 ms | 1,000 | 10,000 | 5.5 MB | 56.0 MB |
| 10000 | 1,345 ms | 418 → 269 ms | 239 ms | 10,000 | 100,000 | 56.0 MB | 475 MB |

The tick's backup shares the domain records until the tick writes them (copy on write); entities, accounts,
relationships, receipts and the schedule are still copied each tick, and the journal is most of the memory.

## Sparse time advancement

Spec 26: "Apply periodic changes only when due." `World::advance_to` finds the next tick at which work is due and,
when that tick is not the next one, moves the clock across the idle ticks in between instead of running them; the
ticks it runs are the boundaries. `AdvanceResult::executed` counts the ticks that ran and `steps` the ticks the clock
moved; the work limit bounds both. The state and the journal are those the tick-by-tick path reaches (`tests/sparse_time.rs`):
a crossed tick is one at which every phase but the clock would have committed nothing. The reference path is
`WorldConfig::sparse_advancement = false`.

A tick is a boundary when any of these is due:

- a queued command or phase work (`scheduled`, `phase_work`), a task's `expires_tick`, a commitment the tick after
  its `due_tick`, a delivery's `delivery_tick`, an active goal's `deadline_tick`, each tick an interval rule
  (`scheduled` with an interval) falls on, an open window's `deadline_tick`, and a credited quantity's expiry
  (`Account::next_expiry`: the earliest `expires_tick` of an account's `expiring` credits, or the next tick for an
  expired credit no longer held by a reservation);
- a decision module (the phase-6 hook), deferred reactions, or a module that needs every tick, which is the default:
  a module that acts only when an event reaches it or when due work calls it returns `false` from `Module::needs_every_tick`;
- decay in progress (a relationship still moving toward its initial value: each tick commits an event, so the
  journals would differ);
- a vacant office with an appointment procedure;
- an active goal's condition, a projection or an end-of-tick condition that reads an event field or draws a random
  value (it is evaluated every tick, and its value or its draw is not the same between ticks);
- a declarative decision that could act now: an actor with an active goal and an eligible action whose precondition
  holds (evaluated on a copy of the state, as the next tick would; a precondition that reads the tick or draws is
  due every tick).

Random values are drawn only when a rule or a condition fires, so a crossed tick draws nothing.

## Autonomous intents that name content actions

An autonomous intent's `action_id` may name a content action definition (`Content::add_action`), not only a core
command. This is spec 14.2-14.3 and 15.2-15.3. At phase 7, intents resolve in stable order. For each one:

- The actor's `required_capabilities` are checked.
- The action's `precondition` is evaluated against the latest committed state. The precondition reads the
  intent's parameters and `actor_id` as event fields. If an earlier intent this tick removed the condition, this
  one fails with `PRECONDITION_FAILED`.
- The action's `command` and its optional `effects` (rule-style templates) are built from that same state. They
  are committed as one transaction.
- A `core:emit` command with no `event_type` emits an event named after the action. With no `payload`, that event
  carries the intent's parameters and actor. Phase-8 rules can react to it.

Every outcome leaves a receipt.

A host command may name a content action too (spec 14.2): it is resolved the same way, as `actor_ref` or the issuer,
without the capability check. `Provider::describe` registers as action `schemas` the built-in commands, `core:emit`
and every content action of the loaded world, so a narrative request for one (NEXUS 12.3: "Map graph requests to
world operations through registered action schemas") is routed by a composition to the world, which checks its
precondition and commits it at its next tick or fails it with the code; a request for an action the world does not
define is refused `UNKNOWN_REFERENCE` before the world sees it. `Provider::validate` agrees with `admit` and
`execute` for every registered schema (built-in commands, content actions and decision-provider lease commands),
evaluating preconditions, holds, offers, active restrictions, effects, content invariants and conservation on a
scratch state without changing committed state, RNG streams, receipts or leases (`tests/narrative_requests.rs`).

## Scoped decision authority and the command fence (Addendum 01 ED-A020; NEXUS §7, §9, §14, I-14)

Who holds decision or partitioned execution authority over an individual, institution or entity is registered and
revoked at the world through two synchronous society commands (admitted like any other command and answered at once,
leaving no committed event) or the matching Rust methods (`register_decision_provider`,
`register_decision_provider_scoped`, `transfer_decision_authority`, `transfer_decision_authority_scoped`,
`revoke_decision_provider`, `revoke_decision_provider_scoped`, `validate_decision_epoch`,
`validate_decision_epoch_scoped`):

| Command | Parameters | Behaviour |
|---|---|---|
| `core:register_decision_provider` | `scope` (individual, institution or entity), `provider` (issuer id), optional `operations` (non-empty list of action names) | Admitted through `admit` (`authorised_issuers`, `schema_version == 1`, profile, `expected_revisions`, `effective_tick`) and recorded in `state.receipts` for `operation_id` idempotency (EDICT §21.1, AT-04, AT-05, ED-A023). Absent or null `operations` registers the whole actor; a non-empty list establishes disjoint operation partitions (`scope#operation` via `nexus::LeaseManager`) all-or-nothing. Returns `Completed` with `authority_revision: "epoch:<n>"` (including on idempotent calls; for multi-op calls, when all share one epoch, plus `details.epochs`). Returns a stored `Rejected` receipt on refusal (another active holder `DUPLICATE_CONFLICT`, unauthorized issuer `NOT_AUTHORISED`, incompatible schema `INCOMPATIBLE_VERSION`, unknown scope `UNKNOWN_REFERENCE`, minimal profile `MISSING_CAPABILITY`), answers identical retries from the stored receipt without logging again, and returns `Err(DuplicateConflict)` if an existing `operation_id` is reused with a different payload. |
| `core:revoke_decision_provider` | `scope`, `provider`, optional `operations` | Admitted through `admit` and recorded in `state.receipts` for `operation_id` idempotency. Revokes the active whole-actor lease or the named operation partitions held by `provider`, all-or-nothing. Returns a stored `Rejected` receipt for another active holder or unauthorized issuer (`NOT_AUTHORISED`), incompatible schema (`INCOMPATIBLE_VERSION`), an already-revoked lease (`INVALID_TRANSITION`) or a missing lease (`UNKNOWN_REFERENCE`), answers identical retries (including delayed retries after re-grant) from the stored receipt without revoking a newer epoch, and returns `Err(DuplicateConflict)` on conflicting `operation_id` reuse. |

- **Fence rule (`lease_fence`, checked at `admit`, `execute`, `Provider::validate` and `resolve_boundary`):** for a
  command naming `actor_ref` — and for procedure-boundary commands (`core:pass_window`, `core:submit_operation`,
  `core:cancel_operation`, ...) naming the acting actor through either `actor_ref` or `parameters.actor` (mismatches
  refused `NOT_AUTHORISED`; `core:submit_operation` also respects an operation partition on its inner `operation`
  when `core:submit_operation` itself is unpartitioned) — the world looks up `LeaseManager::effective(actor,
  fence_action)`: an active partition `actor#fence_action` first, an active whole-actor lease `actor` second, then
  any revoked partition or whole-actor lease so stale epochs stay fenced (I-14). A command carrying `execution_epoch`
  must match that effective lease's active holder and epoch; a command without an epoch from a non-holder of an active
  lease is refused `NOT_AUTHORISED`. Revoking an operation partition stops any queued command of the old epoch at
  commit and returns that operation to the actor's active whole-actor authority if one stands.
- **Reference decision module:** stands down for an actor whose whole scope another authority holds, and for a scoped
  lease only for the operations in that scope (both at phase 6 and in `decision_idle` for sparse time advancement).
- **Persistence:** format-4 checkpoints (`decision_leases` and `state.receipts`; format 4 renames a completed task from `resolved` to spec 19's `completed`, and formats 1 to 3 migrate: `tests/fixtures/checkpoint_v1.json`, `checkpoint_v2.json`, `checkpoint_v3.json`), recorded checkpoints, branches,
  synchronous lease-command log entries and `core:decision_lease` replay entries carry both whole-actor and
  partitioned leases (active and revoked, including same-epoch revocations) and lease-command idempotency receipts.
  `tests/addendum_01.rs`, `tests/narrative_requests.rs`.

## Holds, witnesses and places that offer work

Three world-side parts of artificial life (see `blackaxiom-nexus/A_LIFE_REVIEW.md`, gaps G7, G6 and G2). Each is
generic: none names a game's content.

**Entity holds** (`tests/holds_and_witnesses.rs`). A hold keeps an entity available by refusing named operations
on it, for everyone, until its holder releases it or it lapses.

| Command | Parameters | Event |
|---|---|---|
| `core:place_hold` | `entity`, `holder`, `refuses` (core commands or content action ids, or `*`), optional `id`, `until` (tick), `reason` | `hold.placed` |
| `core:release_hold` | `hold`, `holder` (must be the hold's holder) | `hold.released` |

- A refused operation fails with `PRECONDITION_FAILED` and a message naming the holder, the reason and the end.
- A command that reaches a refused one indirectly is refused as well, and nothing changes.
- A content action is refused when any of its parameters names the held entity.
- What the hold does not name still works: the held individual keeps acting.

**Witnessed events.** An event is committed as `witnessed` when it is emitted with that visibility, or when its type
is listed in the content's `witnessed_events`. The world then records who saw it:

- `witnessed_at`: the payload's `place`, else a subject that is a place, else where the actor or a subject
  individual is (or left from in the same transaction).
- `witnesses`: the active individuals at that place, with the actor and the subject individuals.
- An observer reads a witnessed event only if it is unrestricted or its id is among the witnesses
  (`edict::event_readable`).

**Places that offer work** (`tests/place_offers.rs`). A place declares a world action it offers and how many may do
it at once.

| Command | Parameters | Event |
|---|---|---|
| `core:offer_work` | `place`, `action`, optional `id`, `capacity` (default 1), `open`, `tags` | `offer.opened` |
| `core:set_offer` | `offer`, optional `open`, `capacity` | `offer.opened` or `offer.closed` |
| `core:take_offer` | `offer`, `individual` (must be at the place) | `offer.taken` |
| `core:leave_offer` | `offer`, `individual`, optional `reason` | `offer.left` |

- Once any offer exists for an action, an actor must hold a slot in one before the world lets it do that action.
- A slot is freed when the individual leaves it, moves to another place, or is deactivated.
- Closing an offer stops new takers; those already working keep their slots.
- Every offer event carries `remaining` and `available`, so one perception rule keeps actors' beliefs current.

**Report templates.** Content may say how an event reads as news (spec 25):

```json
"reports": [{"id": "report:raid", "event_type": "example:raid", "severity": "warning", "where": {"loud": true},
             "title": "Raid at {place}", "body": "{leader} led a raid at {place} on tick {tick}."}]
```

- `{name}` is a payload field; `{actor}`, `{subject}`, `{place}` and `{tick}` are the event's own. `where` limits
  the template to events whose payload has those values. Severity is `info`, `notice`, `warning` or `critical`.
- `diagnostics::content_reports(world, after_seq, observer)` returns the reports of the events that observer may
  read. An unrestricted observer gets all of them. An individual gets only the reports of events it witnessed or
  was otherwise permitted to read, so the same call says what one person could tell of.
- Each report names its `sources`: the event's witnesses.

**What was said.** `information.transmitted` carries the channel, sender, recipient and fact. `information.delivered`
carries the recipient, the fact with its subject, predicate and value, the sender, whose word it is (`source`) and
the confidence the channel carried. A host or an actor can act on what arrived without reading the fact records.

## Causes, and who made a change

Spec 11.2 step 6 ("Record the cause and actual applied change") and spec 20, for every change and not only relationships:

- Any command or intent may name the committed event that caused it in a `cause_event_id` parameter (the intent
  field of spec 15.1; `nexus::Intent` has no field of its own, so it travels in the parameters, like
  `require_authority`). Every event the command commits then carries it in `cause_event_ids`. A cause that is
  not an event of this world, or not committed yet, is refused at submission (`UNKNOWN_REFERENCE`); nothing is
  guessed. A rule's events name the event that triggered them, as before.
- `relationship.dimension_changed` carries `from`, `to`, `dimension`, `previous` (the initial value
  for an edge that did not exist), `value`, `change` (what was applied after clamping to the bounds) and
  `reason`: `command`, `intent`, `rule`, `module` or `decay`.
- Decay is applied in the periodic phase with one event per edge it changes.
- A reciprocal change happens only through an explicit rule (spec 11.2, AT-09). One is written with the operators that
  exist: on `relationship.dimension_changed`, where `dimension` is the one to mirror and `reason` is not `rule`,
  set the reverse edge to its value plus `change`. It does not mirror its own work. No operator was added.

## Filling an office by its institution's procedure

Spec 10.3 and 10.5, built as a message with a fixed-order default. The vote procedures of `core:institution_decide`
were frozen under decision D4 until 2026-12-17; decision D11 (`blackaxiom-nexus/ARCHITECTURE.md`) withdrew the freeze.

- `core:create_office` takes an optional `appointment_procedure`. Without it the institution's charter
  `appointment_procedure` applies (spec 10.1); without that, `auto_appoint` means `automatic`; without
  that the office has no procedure and only a command fills it, as before. (The office's own `appointment` field is
  unchanged: the id of its current appointment record.)
- At the next decision phase each vacant office's procedure is applied, caused by the event that made it vacant
  (`office.created` or `office.vacated`). `automatic` is the default: the first eligible candidate in identifier
  order (an active member with the required capabilities), exactly as before.
- Any other procedure is a question put to the host or a decision provider: an external task of kind
  `office_appointment` whose `request` holds the office, the institution, the procedure and the `candidates` in
  that fixed order. It is put once per vacancy, is read with the `pending_tasks` query (filter: `task_kind`), and
  is answered with the existing `core:resolve_external_task`: the result's `individual` is appointed if a
  candidate now (else `PRECONDITION_FAILED` and the question stays open); a result naming nobody declines and the
  office stays vacant; `core:cancel_external_task` closes it; `core:appoint` by hand closes it too. A decision
  provider at phase 6 reads it through the contract and answers with a `core:resolve_external_task` intent, resolved
  in the same tick (`tests/appointments.rs`).
- A vote is one way the host answers: record it with `core:institution_decide`, then resolve the question naming the
  `institution.decided` event in `cause_event_id`. Likewise `core:vacate_office` on the strength of a decision.
- An appointment record carries `appointment_procedure` and `authorised_by` (the event that authorised it: the
  answer's or command's cause, or the vacation for the default); `office.filled` carries `appointment_procedure` and
  its `cause_event_ids`. With no candidate the office stays vacant and nothing is asked (AT-11).
- Specified and not built (no longer held back by a ruling): quorum, tie resolution, abstention, decision expiry and
  unavailable-member handling inside the vote procedures; consent, term and maximum occupants of an office.

## The initial state as data

A world package says what exists and what is true at the start one of two ways, and both come to the same world
(spec 21: `create_world` takes "configuration, seed, initial records"; AGENTS.md rule 1: the package is not a list
of commands for one engine). `tests/initial_records.rs`; `edict::initial`.

- `setup`: the ordered commands the engine runs at tick 1, which every package had before. Still accepted, unchanged.
- `initial_records`: the records themselves by collection, each saying what it is. No command is named and nothing
  is ordered across the collections, so a host that fills the world slot with its own code reads the same records:

```json
"initial_records": {
  "entities":     [{"id": "store:a", "type": "example:store", "attrs": {"example:open": true}}],
  "individuals":  [{"id": "person:keeper", "display_name": "Keeper", "place": "place:yard", "capabilities": ["example:carry"]}],
  "accounts":     [{"id": "account:store:a", "owner": "store:a", "balances": {"example:grain": 12}}],
  "facts":        [{"id": "fact:1", "subject": "store:a", "predicate": "example:inspected", "value": true}],
  "commitments":  [{"id": "commitment:1", "debtor": "person:keeper", "creditor": "person:hand",
                    "resource": "example:grain", "quantity": 1, "status": "accepted"}]
}
```

- The collections are spec 7's where it has them (`entities`, `places`, `place_links`, `institutions`, `offices`,
  `appointments`, `memberships`, `relationships`, `accounts`, `facts`, `beliefs`, `goals`, `commitments`,
  `external_tasks`), spec 8's `individuals`, and the engine's own for the rest: `dimensions` and
  `relationship_dimensions` (11.1), `fact_definitions` (13.1), `channels` (13.3), `authority_grants` (10.4),
  `offers`, `holds`. `edict::INITIAL_COLLECTIONS` lists them with the command each lowers to.
- An entry's fields are its command's parameters (`edict::schema`), so a record names a shared symbol exactly
  where the command does. Two fields say more than a command does: an account's `balances` (one `core:produce`
  per resource; 0 is left out) and a commitment's `status` (a transition after it is proposed; `fulfilled` is
  history and is refused).
- EDICT lowers the section to the commands a setup list would hold (`WorldPackage::commands()`: the records,
  then `setup`): one collection at a time, in an order that keeps what depends on something after it (an account
  after its owner, an appointment after its membership, a belief after its fact), each record as
  `initial:<collection>:<key>` under the issuer `host:initial_records`. They run at tick 1 through the same
  validation as any command, so the state hash and the events are those of the setup list an author would write
  (`the_same_world_declared_as_data_and_as_commands_has_the_same_hash_and_events`). With ids of its own, a setup
  list makes the same records and the same history, but for the ids the receipts and the correlations name.
- Either section may be left out when it holds nothing. An empty `initial_records` is left out of the document
  and of the hashed body, so a package written before it existed keeps its `package_hash` and loads as before
  (`a_setup_only_package_keeps_its_package_hash` pins two).
- At load (`WorldPackage::from_value`) an unknown collection, a field the record does not have, a missing
  identifying field, a malformed parameter, a duplicate id, a command id that `setup` reuses, or a society record
  in a world whose profile does not activate it (`MISSING_CAPABILITY`) is refused with the entry's place,
  `initial_records/<collection>/<key>`. A record that names something that does not exist (a place, an owner)
  is well shaped and loads; the world refuses it when it is brought about, naming the command, as for `setup`.
- What the data form does not say stays in `setup`: a content action done at the start (it has an actor), an
  event emitted before the first tick, a change made to a record after it was created, work scheduled for a later
  tick. A goal's `condition` is kept as written and not parsed at load, as for `setup`.

## The shared vocabulary

The world, the actors, the narrative and the game use one name for one thing (NEXUS specification 15; authoring
guidance 6). EDICT's part of that is three functions. None of them changes what a world does, and a package still
loads with no vocabulary at all.

- `edict::builtin_vocabulary()` returns the names the engine itself defines as a `nexus::Vocabulary`, owned by
  `edict:core`: an `action` for each command with its parameters, the events it can commit and, as its `authority`,
  the shared state families it changes (`CommandSpec::writes`, NEXUS's `authority_scope` names: `core:set_belief` and
  `core:set_beliefs` `agent.beliefs`, `core:set_goal` `agent.goals`, every other command the world families it
  writes; `vocabulary::RECORD_FAMILIES` places each part of the state in a family, and `tests/vocabulary.rs` runs
  every command and checks that it changes only what it declares), an `event` for each event type the engine commits
  by itself with its fields, the `entity_type` `individual`, the default `unit`, and the six topology `capability`
  names (owned `edict:topology`). The observer policies `public` and `witnessed` are NEXUS's. A composition reads the
  `authority` to judge who may ask for a command (NEXUS 7; `nexus::compose::Composition::declare_operations`). It is
  built from `schema::CORE_COMMANDS`, `schema::SOCIETY_COMMANDS`, `schema::GENERAL_COMMANDS` and the event catalogs.
  `to_file` on it gives a plain JSON symbol file; its `authority` names resolve with `nexus::builtin_vocabulary()`.
- `WorldPackage::references()` lists every use of a shared name in a package as `(kind, name, at)`, where `at` is
  `<section>/<definition id>`: `rules/example:reorder`, `initial_records/accounts/account:store:a`,
  `setup/setup:004`. `Content::references()` does the same for the content alone.
- `WorldPackage::from_value_with_vocabulary(value, &vocabulary)` loads a package only if every name it uses is in
  the vocabulary. `WorldPackage::check_vocabulary(&vocabulary)` checks one already loaded. Both fail with
  `UNKNOWN_REFERENCE`; the error's details hold `unresolved`, a list of `{kind, id, at}`. The vocabulary is taken
  as given, so add the built-ins to it.

| Kind | Where a package names it |
|---|---|
| `entity_type` | `type` of `core:create_entity` |
| `attribute` | `key` of an `attr` expression and of `core:set_attr`; keys of `attrs` (`core:create_entity`) and of `attributes` (`core:create_individual`) |
| `resource` | `resources`, `resource_defs`, a `balance` expression, a `resource` parameter, `reservations` of a task, `where: {resource}` on `commitments` |
| `unit` | `unit` of a resource definition |
| `relationship` | `kind` of `core:relate`; a `dimension` expression; `core:define_dimension`, `core:set_dimension`; `where` on `dimensions` and `relationship_dimensions` |
| `predicate` | `core:define_fact`, `core:assert_fact`; `where: {predicate}` on `facts` and `fact_definitions` |
| `action` | a command type in a rule or action effect, an action's `command`, a setup command; a content action's own id; `action` of `core:grant_authority` and `core:offer_work`; `refuses` of `core:place_hold`; `operations` of `core:register_decision_provider` and `core:revoke_decision_provider` |
| `event` | a rule's trigger; `event_type` of `core:emit`; `witnessed_events`; a report template's `event_type`; the id of an action that only emits |
| `capability` | `required_capabilities` of an action and of an office; `capabilities` of an individual |
| `authority_scope` | `scope` of `core:grant_authority` |
| `observer_policy` | `visibility` of `core:emit` |

The same parameter in an initial record names the same kind, at `initial_records/<collection>/<key>`, and an
account's `balances` name resources (`tests/initial_records.rs`). A name is collected where it is written out. An
argument that is computed (`{"event_field": "resource"}`) names nothing that can be read from the package. Identifiers of single records and names private to the engine (rules,
projections, end-of-tick conditions, report templates, goals) are not shared names.
