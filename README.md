# BlackAxiom EDICT

Deterministic, headless authoritative world simulation engine. Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`).

```
cargo test                                   # 39 tests (including AT-01..AT-28)
cargo run --release --bin edict -- scenario --ticks 30
cargo run --release --bin edict -- batch --from 1 --to 5
cargo run --release --bin edict -- bench 1000
```

Rule expressions read event payload keys via `event_field`; metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`.

## Implemented (full specification coverage)

- **Core, Time, Determinism, Persistence (§6–7, §17–18, §20, §23)**: 10-phase tick pipeline (`Phase` 1–10), phase-aware scheduled work (`schedule_work`), seeded SplitMix64 RNG streams, causal event journal with filtered queries (`EventFilter`, `query_events`), checkpoints with SHA-256 checksums, v1→v2 migration (`tests/fixtures/checkpoint_v1.json`), deterministic replay, full state/RNG/module rollback on tick failure, and `branch_clone`.
- **Social, Geographic, Economic & Knowledge Model (§8–13, §19)**: Individuals (create, availability, relocate, deactivate, archive), places with capacity and least-cost routing, institutions, memberships, offices with automatic appointment policies (`fill_vacancies`), scoped authority grants with revocation and validity windows (deny overrides), institutional decisions (majority, weighted, consensus, delegated, external), rich resource definitions (`ResourceDef` with account capacity & debt rules), commitments with settlement/expiry, facts (`assert_fact`, `update_fact`), delayed information channels (`create_channel`, `transmit_information`, Phase 5 delivery) and holder-scoped beliefs without duplicate-source corroboration, external tasks with atomic reservations, idempotent resolution, cancellation, and expiry (`read_pending_tasks`), and directional relationship dimensions with decay.
- **Goals, Actions, Decision Hook & Rules (§14–16)**: Declarative goal evaluation (completion & deadline expiry), declarative action catalog (`ActionDef`) with candidate scoring/budgets, Phase-6 `DecisionHook` + Phase-7 stable-order concurrent intent arbitration, and rules supporting event, scheduled, state-transition, and host triggers with per-tick limits, deduplication, and cooldowns.
- **Extension Modules (§5.1, §24.2)**: Executable modules (`edict::module`), dependency-ordered loader rejecting missing dependencies, cycles, and duplicates; manifest-restricted effects; module state persisted in checkpoints (`module_state`).
- **Projections, Reports, Invariants & CLI (§21, §25, §27–29)**: Revision-bound paginated queries (`query_paged`, `StaleCursor`), observer-scoped projections (`entity_status`, `institution_structure`, `local_resources`, `commitments`, `active_goals`, `scheduled_work`, `pending_tasks`, `changes_since`), read-only reports (`generate_reports`), non-authoritative decision traces (`DecisionTrace`), full invariant verification (`check_invariants`), headless `edict` CLI (`validate|scenario|batch|inspect|history|compare|invariants|reports|bench`), and the `exchange_network` reference scenario.

## Benchmarks (release build, 10 ticks, 10% of individuals act per tick)

| Individuals | Setup | Worst tick | Events | Checkpoint |
| --- | --- | --- | --- | --- |
| 100 | 5 ms | 1 ms | 500 | 0.29 MB |
| 1000 | 55 ms | 34 ms | 5000 | 2.9 MB |
| 10000 | 515 ms | 265 ms | 50001 | 30 MB |

Tick cost is linear in world size because each tick snapshots state for rollback.
