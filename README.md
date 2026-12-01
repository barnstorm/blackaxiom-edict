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

## The shared vocabulary

The world, the actors, the narrative and the game use one name for one thing (NEXUS specification 15; authoring
guidance 6). EDICT's part of that is three functions. None of them changes what a world does, and a package still
loads with no vocabulary at all.

- `edict::builtin_vocabulary()` returns the names the engine itself defines as a `nexus::Vocabulary`, owned by
  `edict:core`: an `action` for each command with its parameters, an `event` for each event type the engine
  commits by itself with its fields, the `entity_type` `individual`, the `observer_policy` names `public` and
  `witnessed`, and the default `unit`. It is built from `schema::CORE_COMMANDS`, `schema::SOCIETY_COMMANDS`,
  `schema::CORE_EVENTS` and `schema::SOCIETY_EVENTS`. `to_file` on it gives a plain JSON symbol file.
- `WorldPackage::references()` lists every use of a shared name in a package as `(kind, name, at)`, where `at` is
  `<section>/<definition id>`: `rules/example:reorder`, `setup/setup:004`. `Content::references()` does the same
  for the content alone.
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
| `action` | a command type in a rule or action effect, an action's `command`, a setup command; a content action's own id; `action` of `core:grant_authority` and `core:offer_work`; `refuses` of `core:place_hold` |
| `event` | a rule's trigger; `event_type` of `core:emit`; `witnessed_events`; a report template's `event_type`; the id of an action that only emits |
| `capability` | `required_capabilities` of an action and of an office; `capabilities` of an individual |
| `authority_scope` | `scope` of `core:grant_authority` |
| `observer_policy` | `visibility` of `core:emit` |

A name is collected where it is written out. An argument that is computed (`{"event_field": "resource"}`) names
nothing that can be read from the package. Identifiers of single records and names private to the engine (rules,
projections, end-of-tick conditions, report templates, goals) are not shared names.
