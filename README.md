# BlackAxiom EDICT

Deterministic, headless authoritative world. Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`).

```
cargo test                                   # 23 tests
cargo run --release --bin edict -- scenario --ticks 30
cargo run --release --bin edict -- batch --from 1 --to 5
cargo run --release --bin edict -- bench 1000
```

Rule expressions read event payload keys via `event_field`; metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`.

## Implemented (spec sections)

- 6-7, 17-18, 20, 23: state, ticks, seeded RNG streams, journal with causal links, checkpoints with checksum and a v1 -> v2 migration (`tests/fixtures/checkpoint_v1.json`), deterministic replay.
- 8-10, 12-13, 19: individuals (create, availability, relocate, deactivate, archive), places with capacity and least-cost routing, institutions, memberships, offices, authority grants (deny overrides), institutional decisions (majority, weighted, consensus, delegated, external), commitments with settlement, facts and beliefs (corroboration, holder-scoped visibility), external tasks (idempotent resolution, expiry), relationship dimensions with decay, candidate scoring.
- 5.1, 24.2: executable modules (`edict::module`), dependency-ordered loader rejecting missing dependencies, cycles and duplicates; manifest-restricted effects; module state persisted in the checkpoint (`module_state`).
- 16: declarative rules (reaction trigger only).
- 27-28: `edict` CLI, counters (`diagnostics::counters`), and the `exchange_network` scenario (`scenario`).

## Not implemented

Be aware these spec items are open: rule triggers other than events (scheduled, state-transition, host), rule phases/cooldowns; the full 10-phase tick (only clock, maintenance, due commands, module decision phase, reactions); resource capacity/debt definitions; knowledge channels and propagation; goal conditions, action definitions, the 9-step action resolver, concurrent-intent arbitration, decision budgets and decision trace; `read_pending_tasks`, `close_world`, journal range filters, `WORK_LIMIT_REACHED`; content-pack manifests/overrides; reports and projections beyond `records`/`route`/`authorised`; invariant check after every transaction; AT-01..AT-28 are only partly covered by the tests.

## Benchmarks (release build, 10 ticks, 10% of individuals act per tick)

| Individuals | Setup | Worst tick | Events | Checkpoint |
| --- | --- | --- | --- | --- |
| 100 | 5 ms | 1 ms | 500 | 0.29 MB |
| 1000 | 55 ms | 34 ms | 5000 | 2.9 MB |
| 10000 | 515 ms | 265 ms | 50001 | 30 MB |

Tick cost is linear in world size because each tick snapshots state for rollback.
