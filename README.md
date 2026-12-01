# BlackAxiom EDICT

**What it is for.** EDICT holds authoritative state and decides which changes to it are permitted. The domain can be physical, social, economic, procedural or abstract: a door, a parliament, a tannery and a deck of cards are all definitions, relationships, operations and rules on the same machinery. The society features listed below are one use of it; `Minimal`, `SpatialGameplay` and `AbstractRules` profiles are others. EDICT does not decide what an actor wants (ANIMUS), judge what a development means (OMEN), or draw or move anything (the host). How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Deterministic, headless authoritative world simulation engine. Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`).

```
cargo test                                   # 44 tests (base AT-01..AT-28 + Addendum 01 ED-AT-01..ED-AT-34)
cargo build --release                        # builds rlib + cdylib (include/edict_sdk.h)
cargo run --release --bin edict -- scenario --ticks 30
cargo run --release --bin edict -- batch --from 1 --to 5
cargo run --release --bin edict -- bench 1000
```

Rule expressions read event payload keys via `event_field`; metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`. They read generic entities (`attr`), balances (`balance`) and domain records: `record` (one field of an individual, office, fact, commitment and so on), `dimension` (a directional relationship dimension; an absent edge reads as its initial value), `belief` (a holder's confidence; no belief reads as unknown) and the bounded queries `count` and `first` (records whose fields match, with a required `limit`). A rule can therefore adjust a relationship by an amount rather than only overwrite it.

Facts follow spec 13.1: `core:define_fact` gives a predicate its cardinality (`one` or `many`) and kind (`current` or `historical`); `core:assert_fact` records a validity interval (`valid_from`, `valid_until`) and a `source_event`. A historical fact never changes: `core:update_fact` refuses it, and a correction is a new fact that names the old one in `corrects` (the old one keeps its value and gains `superseded_by`).

## Implemented (full specification coverage)

- **Core, Time, Determinism, Persistence (§6–7, §17–18, §20, §23)**: 10-phase tick pipeline (`Phase` 1–10), phase-aware scheduled work (`schedule_work`), seeded SplitMix64 RNG streams, causal event journal with filtered queries (`EventFilter`, `query_events`), checkpoints with SHA-256 checksums, v1→v2 migration (`tests/fixtures/checkpoint_v1.json`), deterministic replay, full state/RNG/module rollback on tick failure, and `branch_clone`.
- **Social, Geographic, Economic & Knowledge Model (§8–13, §19)**: Individuals (create, availability, relocate, deactivate, archive), places with capacity and least-cost routing, institutions, memberships, offices with automatic appointment policies (`fill_vacancies`), scoped authority grants with revocation and validity windows (deny overrides), institutional decisions (majority, weighted, consensus, delegated, external), rich resource definitions (`ResourceDef` with account capacity & debt rules), commitments with settlement/expiry, facts (`assert_fact`, `update_fact`), delayed information channels (`create_channel`, `transmit_information`, Phase 5 delivery) and holder-scoped beliefs without duplicate-source corroboration, external tasks with atomic reservations, idempotent resolution, cancellation, and expiry (`read_pending_tasks`), and directional relationship dimensions with decay.
- **Goals, Actions, Decision Hook & Rules (§14–16)**: Declarative goal evaluation (completion & deadline expiry), declarative action catalog (`ActionDef`) with candidate scoring/budgets, Phase-6 `DecisionHook` + Phase-7 stable-order concurrent intent arbitration, and rules supporting event, scheduled, state-transition, and host triggers with per-tick limits, deduplication, and cooldowns.
- **Extension Modules (§5.1, §24.2)**: Executable modules (`edict::module`), dependency-ordered loader rejecting missing dependencies, cycles, and duplicates; manifest-restricted effects; module state persisted in checkpoints (`module_state`).
- **Projections, Reports, Invariants & CLI (§21, §25, §27–29)**: Revision-bound paginated queries (`query_paged`, `StaleCursor`), observer-scoped projections (`entity_status`, `institution_structure`, `local_resources`, `commitments`, `active_goals`, `scheduled_work`, `pending_tasks`, `changes_since`), read-only reports (`generate_reports`), non-authoritative decision traces (`DecisionTrace`), full invariant verification (`check_invariants`), headless `edict` CLI (`validate|scenario|batch|inspect|history|compare|invariants|reports|bench`), and the `exchange_network` reference scenario.

- **Addendum 01 (`edict::ext`, `edict::abi`, `include/edict_sdk.h`)**: Domain profiles (`Minimal`, `PersistentSociety`, `SpatialGameplay`, `StrategicSimulation`, `AbstractRules`), ordered/unordered/keyed collections with observer-scoped visibility and deterministic shuffle, incarnation identity renewal, active rules & continuous derived state with cycle rejection, proposed-event replacement/prevention lineage, simultaneous write conflict detection, mandatory stabilization loops, deferred pending operations (`FIFO`/`LIFO`/`Priority`), procedure windows advancing revisions within a tick, decision authority epoch fencing, reversible `LightweightModel`, and the `edict_*` C ABI.

## Benchmarks (release build, 10 ticks, 10% of individuals act per tick)

| Individuals | Setup | Worst tick | Events | Checkpoint |
| --- | --- | --- | --- | --- |
| 100 | 5 ms | 1 ms | 500 | 0.29 MB |
| 1000 | 55 ms | 34 ms | 5000 | 2.9 MB |
| 10000 | 515 ms | 265 ms | 50001 | 30 MB |

Tick cost is linear in world size because each tick snapshots state for rollback.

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
