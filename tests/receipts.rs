//! The receipt index (`edict::state::Receipts`; spec 21.1) behaves as a map from operation id to stored receipt, and
//! its copies share what they have in common (BA-CAR-001 ED-01.T1, ED-04.T3): a copy taken before a run of writes is
//! not changed by them, and a copy of an index of many receipts shares its sealed segments instead of copying them.

use edict::state::{Receipts, StoredReceipt};
use nexus::{Receipt, Status};
use std::collections::BTreeMap;

fn stored(id: &str, status: Status, n: u64) -> StoredReceipt {
    let mut r = Receipt::new(id, status);
    r.message = format!("m{n}");
    StoredReceipt { payload_hash: format!("h{n}"), receipt: r }
}

/// SplitMix64, seeded.
struct Gen(u64);
impl Gen {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn same(index: &Receipts, model: &BTreeMap<String, StoredReceipt>) {
    assert_eq!(index.len(), model.len());
    let listed: Vec<(String, StoredReceipt)> = index.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let expected: Vec<(String, StoredReceipt)> = model.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(listed, expected, "the index lists what the map holds, in id order");
    for (k, v) in model {
        assert_eq!(index.get(k), Some(v));
    }
}

/// Inserts, updates through `get_mut`, repeated inserts of an id, and removals (a withdrawn operation), drawn at
/// random over a key space small enough for every operation to meet ids held in every segment; after each, the index
/// answers what a plain map answers. Copies taken along the way keep answering what the map answered when they were
/// taken.
#[test]
fn the_receipt_index_answers_as_a_map_and_its_copies_are_unchanged_by_later_writes() {
    for seed in 1..=6u64 {
        let mut g = Gen(seed);
        let mut index = Receipts::default();
        let mut model: BTreeMap<String, StoredReceipt> = BTreeMap::new();
        let mut copies: Vec<(Receipts, BTreeMap<String, StoredReceipt>)> = Vec::new();
        for n in 0..6_000u64 {
            let id = format!("op:{}", g.next() % 1_500);
            match g.next() % 10 {
                0..=4 => {
                    let r = stored(&id, Status::Queued, n);
                    index.insert(id.clone(), r.clone());
                    model.insert(id.clone(), r);
                }
                5..=6 => {
                    let got = index.get_mut(&id).map(|r| {
                        r.receipt.status = Status::Completed;
                        r.receipt.message = format!("done{n}");
                        r.clone()
                    });
                    let want = model.get_mut(&id).map(|r| {
                        r.receipt.status = Status::Completed;
                        r.receipt.message = format!("done{n}");
                        r.clone()
                    });
                    assert_eq!(got, want);
                }
                7 => assert_eq!(index.remove(&id), model.remove(&id)),
                8 => assert_eq!(index.contains_key(&id), model.contains_key(&id)),
                _ => assert_eq!(index.get(&id), model.get(&id)),
            }
            if n % 700 == 0 {
                copies.push((index.clone(), model.clone()));
            }
            if n % 97 == 0 {
                same(&index, &model);
            }
        }
        same(&index, &model);
        for (copy, then) in &copies {
            same(copy, then);
        }
    }
}

/// A copy shares the sealed segments of the index it copies (no receipt is copied), the segments stay few as the
/// index grows (O(n / 65,536 + log n)), and a full segment is never rebuilt: a copy taken late shares every full
/// segment a copy taken earlier holds.
#[test]
fn copies_of_a_large_receipt_index_share_its_segments() {
    let mut index = Receipts::default();
    let mut counts = Vec::new();
    let mut early: Option<Receipts> = None;
    for n in 0..200_000u64 {
        index.insert(format!("auto:{n}"), stored("x", Status::Completed, n));
        if n % 50_000 == 49_999 {
            counts.push(index.segments().count());
        }
        if n == 70_000 {
            early = Some(index.clone());
        }
    }
    assert_eq!(index.len(), 200_000);
    assert!(counts.iter().all(|&c| c <= 12), "segments stay few: {counts:?}");
    let early = early.unwrap();
    let full: Vec<_> = early.segments().filter(|s| s.len() == 65_536).collect();
    assert!(!full.is_empty(), "the early copy holds a full segment");
    for f in full {
        assert!(index.segments().any(|s| std::sync::Arc::ptr_eq(s, f)), "a full segment is shared by every later copy, never rebuilt");
    }
    let copy = index.clone();
    let shared = index.segments().zip(copy.segments()).all(|(a, b)| std::sync::Arc::ptr_eq(a, b));
    assert!(shared, "a copy shares every sealed segment");
    // A copy is unchanged by writes to the original, and the original's writes do not reach it.
    index.get_mut("auto:7").unwrap().receipt.status = Status::Failed;
    index.remove("auto:8");
    assert_eq!(copy.get("auto:7").unwrap().receipt.status, Status::Completed);
    assert!(copy.contains_key("auto:8") && !index.contains_key("auto:8"));
    assert_eq!((copy.len(), index.len()), (200_000, 199_999));
}

/// The state hash streams the receipts from the JSON each keeps (`State::hash`) and is the canonical hash all the same:
/// SHA-256 of the canonical JSON of the whole state value, on a world whose receipt index has sealed segments, receipts
/// updated after they were sealed (queued, then completed), receipts withdrawn (NEXUS `WITHDRAW_REASON`) after they
/// were sealed, and copies (a checkpoint restored).
#[test]
fn the_streamed_state_hash_is_the_canonical_hash_of_the_state_value() {
    use edict::benchmark::{self, Workload};
    use edict::{World, WorldConfig};
    let wl = Workload::new(100, 4, 10, 40);
    let mut cfg = WorldConfig::new("bench", 1);
    cfg.max_events_per_tick = usize::MAX;
    let mut w = World::create(cfg.clone(), benchmark::content(wl.frequency).unwrap()).unwrap();
    benchmark::setup(&mut w, &wl).unwrap();
    let canonical = |w: &World| nexus::json::hash(&w.state().to_value());
    assert_eq!(w.state_hash(), canonical(&w), "queued setup receipts only, in the head and in segments");
    for t in 0..40 {
        w.step().unwrap();
        if t % 7 == 0 {
            // Queued for a later tick, so its receipt is sealed before it is withdrawn.
            let mut c = nexus::Intent {
                operation_id: format!("late:{t}"),
                issuer_id: "host:test".into(),
                actor_ref: None,
                action_type: "core:produce".into(),
                schema_version: 1,
                effective_tick: Some(w.tick() + 30),
                expected_revisions: Default::default(),
                execution_epoch: None,
                parameters: nexus::Value::map([("account", "account:person:1".into()), ("resource", benchmark::FOOD.into()), ("quantity", 1.into())]),
            };
            w.submit_command(&c).unwrap();
            if t >= 14 {
                c.operation_id = format!("late:{}", t - 14);
                nexus::Provider::cancel(&mut w, &c.operation_id, nexus::contract::WITHDRAW_REASON).unwrap();
            }
        }
        assert_eq!(w.state_hash(), canonical(&w), "tick {}", w.tick());
    }
    assert!(w.state().receipts.segments().count() >= 2 && w.state().receipts.len() > 1_000);
    let restored = World::restore(cfg, w.content().clone(), &w.export_checkpoint()).unwrap();
    assert_eq!((restored.state_hash(), canonical(&restored)), (w.state_hash(), w.state_hash()));
}
