//! Hypothetical execution in EDICT alone (Addendum 01 E10; ED-AT-26, ED-AT-27, ED-AT-28; BA-CAR-001 OR-04).
//!
//! Two capabilities, each through the public contract:
//! - a full branch (E10.1, ED-A021): isolated from its source in state, identifiers, random streams, receipts and
//!   journal, with its baseline kept, no live dispatch, and declared results standing in for external tasks;
//! - a lightweight model (E10.2, E10.3): its root built through `&dyn nexus::Provider` from what one observer may
//!   read at one frontier, with the whole interface of the E10.2 table.

use edict::{AutonomousIntent, Branch, BranchPolicy, BranchSource, DecisionHook, LightweightModel, ModelAction, ModelSpec, SimulatedTaskResult, World, WorldPackage};
use nexus::{json, ErrorCode, Intent, Observer, Provider, Status, Tick, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    }
}

/// A mine whose yield is drawn every second tick, a survey the host is asked to carry out, and two camps: one
/// whose strength everyone reads and one whose reserve only the staff read.
fn package(reserve: i64) -> String {
    r#"{
  "format": "edict.world_package",
  "format_version": 1,
  "package_id": "example:mine",
  "version": "0.1.0",
  "world": {"world_id": "mine", "seed": 41, "profile": "persistent_society"},
  "content": {
    "resources": ["example:ore"],
    "rules": [
      {"id": "example:dig", "trigger": {"scheduled": {"every": 2}},
       "effects": [{"type": "core:produce", "args": {"account": "account:mine", "resource": "example:ore",
                    "quantity": {"op": "add", "args": [1, {"rand": {"stream": "dig", "bound": 6}}]}}}]}
    ]
  },
  "initial_records": {
    "entities": [{"id": "mine:1", "type": "example:mine"}],
    "accounts": [{"id": "account:mine", "owner": "mine:1"}],
    "fact_definitions": [
      {"predicate": "example:strength", "cardinality": "one"},
      {"predicate": "example:reserve", "cardinality": "one", "visibility": "example:staff"}
    ],
    "facts": [
      {"id": "fact:strength", "subject": "camp:a", "predicate": "example:strength", "value": 7},
      {"id": "fact:reserve", "subject": "camp:b", "predicate": "example:reserve", "value": RESERVE}
    ],
    "external_tasks": [{"id": "task:survey", "kind": "example:survey", "subject": "mine:1", "request": {"depth": 3}}]
  },
  "setup": []
}"#
    .replace("RESERVE", &reserve.to_string())
}

fn world(reserve: i64) -> World {
    WorldPackage::from_value(&json::parse(&package(reserve)).unwrap()).unwrap().instantiate(false).unwrap()
}

/// Everything of a world that a branch must not touch.
fn fingerprint(w: &World) -> (Tick, String, String, String, Vec<(String, u64, u64)>, usize, u64) {
    let streams = w.state().rng.iter().map(|(k, r)| (k.clone(), r.state, r.draws)).collect();
    (w.tick(), w.revision(), w.state_hash(), w.journal_hash(), streams, w.state().receipts.len(), w.state().next_id)
}

fn ore(w: &World) -> i64 {
    w.state().accounts["account:mine"].balance("example:ore")
}

struct Counting(Arc<AtomicUsize>);

impl DecisionHook for Counting {
    fn collect(&mut self, _view: &dyn Provider, _observer: &Observer, _tick: Tick, _budget: usize) -> nexus::Result<Vec<AutonomousIntent>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }

    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(Counting(self.0.clone()))
    }
}

#[test]
fn a_branch_shares_no_state_ids_streams_receipts_or_journal_with_its_source() {
    let mut w = world(4);
    let mut hash_at = BTreeMap::new();
    for t in 2..=5 {
        w.advance_to(t, None).unwrap();
        hash_at.insert(t, w.state_hash());
        if t == 3 {
            w.record_checkpoint();
        }
    }
    let checkpoint = w.export_checkpoint();
    let before = fingerprint(&w);
    assert!(before.4.iter().any(|(name, _, draws)| name == "dig" && *draws > 0), "the source has drawn from its stream");

    // Creation keeps the baseline and changes nothing.
    let policy = BranchPolicy { model_version: "analysis:1".into(), ..Default::default() };
    let mut branch: Branch = w.create_branch(BranchSource::Current, policy.clone()).unwrap();
    assert_eq!(branch.baseline(), &w.frontier());
    assert_eq!(branch.baseline_state_hash(), w.state_hash());
    assert_eq!(branch.content_hash(), w.content().manifest_hash());
    assert_eq!(branch.model_version(), "analysis:1");
    assert_eq!(fingerprint(&w), before);

    // Execution: the branch draws, commits events, takes a command, allocates an id and leaves a receipt.
    let r = branch.world_mut().submit_command(&cmd("b:probe", "core:create_entity", Value::map([("type", s("example:probe"))]))).unwrap();
    assert_eq!(r.status, Status::Queued);
    branch.advance_to(12).unwrap();
    assert_eq!(branch.world().command_status("b:probe").unwrap().status, Status::Completed);
    assert_eq!(branch.world().tick(), 12);
    assert!(branch.world().events().len() > w.events().len());
    assert!(branch.world().state().next_id > w.state().next_id, "the branch allocated an identifier of its own");
    let draws = |w: &World| w.state().rng["dig"].draws;
    assert!(draws(branch.world()) > draws(&w));
    assert!(ore(branch.world()) > ore(&w));
    assert_eq!(fingerprint(&w), before, "branch execution changed its source");
    assert_eq!(w.command_status("b:probe").unwrap_err().code, ErrorCode::UnknownReference, "a branch receipt is not the source's");
    assert_eq!(branch.baseline(), &w.frontier(), "the baseline is kept while the branch runs");

    // Destruction: the release says what the branch was, and the source is as it was.
    let released = World::close_branch(branch);
    assert_eq!(released.get("baseline_tick"), Some(&Value::Int(5)));
    assert_eq!(released.get("tick"), Some(&Value::Int(12)));
    assert_eq!(released.get("model_version"), Some(&s("analysis:1")));
    assert_eq!(released.get("content_hash"), Some(&s(&w.content().manifest_hash())));
    assert_eq!(fingerprint(&w), before, "releasing a branch changed its source");

    // The source goes on exactly as a world that never had a branch.
    let mut twin = world(4);
    twin.advance_to(12, None).unwrap();
    w.advance_to(12, None).unwrap();
    assert_eq!((w.state_hash(), w.journal_hash()), (twin.state_hash(), twin.journal_hash()));

    // From a committed checkpoint: the branch starts at the checkpoint's frontier and runs what the source ran.
    let from_cp = w.create_branch(BranchSource::Checkpoint(&checkpoint), policy.clone()).unwrap();
    assert_eq!((from_cp.baseline().tick, from_cp.baseline_state_hash()), (5, hash_at[&5].as_str()));
    // A checkpoint of another world, or one tampered with, is not compatible.
    let mut other = checkpoint.clone();
    if let Value::Map(m) = &mut other {
        m.insert("tick".into(), 6.into());
    }
    assert_eq!(w.create_branch(BranchSource::Checkpoint(&other), policy.clone()).err().unwrap().code, ErrorCode::InvalidSchema);

    // From a frontier the source can reconstruct: the state the source had there, then the branch's own future.
    let mut past = w.create_branch(BranchSource::Frontier(4), policy.clone()).unwrap();
    assert_eq!((past.baseline().tick, past.baseline_state_hash()), (4, hash_at[&4].as_str()));
    past.advance_to(5).unwrap();
    assert_eq!(past.world().state_hash(), hash_at[&5], "the same inputs from the same frontier give the source's next state");
    assert_eq!(w.create_branch(BranchSource::Frontier(40), policy.clone()).err().unwrap().code, ErrorCode::PreconditionFailed);

    // A branch given a seed of its own draws from streams of its own.
    let mut reseeded = w.create_branch(BranchSource::Current, BranchPolicy { seed: Some(977), ..policy.clone() }).unwrap();
    let mut same = w.create_branch(BranchSource::Current, policy).unwrap();
    reseeded.advance_to(30).unwrap();
    same.advance_to(30).unwrap();
    w.advance_to(30, None).unwrap();
    assert_eq!(same.world().state_hash(), w.state_hash(), "a branch that keeps the streams follows the source's future");
    assert_ne!(ore(reseeded.world()), ore(&w), "a reseeded branch draws differently");
}

#[test]
fn a_branch_dispatches_nothing_live_and_answers_tasks_from_declared_results() {
    let mut w = world(4);
    let asked = Arc::new(AtomicUsize::new(0));
    w.set_decision_hook(Box::new(Counting(asked.clone())));
    w.advance_to(3, None).unwrap();
    let asked_by_source = asked.load(Ordering::SeqCst);
    assert_eq!(asked_by_source, 2, "the source asks its decision provider every tick");
    let pending = |w: &World| w.state().rec("external_tasks", "task:survey").unwrap().get("status").and_then(Value::as_str).unwrap().to_string();
    assert_eq!(pending(&w), "pending");
    let before = fingerprint(&w);

    // No declared result: the live provider is not asked, the task stays open, and the branch says it is incomplete.
    let mut bare = w.create_branch(BranchSource::Current, BranchPolicy::default()).unwrap();
    bare.advance_to(8).unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), asked_by_source, "a branch asked the source's live decision provider");
    assert_eq!(pending(bare.world()), "pending");
    assert_eq!(bare.incomplete().len(), 2, "{:?}", bare.incomplete());
    assert!(bare.incomplete().iter().any(|n| n.contains("decision provider")));
    assert!(bare.incomplete().iter().any(|n| n.contains("task:survey") && n.contains("example:survey")));

    // A result declared for another request, another subject or another kind of task is not reused.
    let result = |kind: &str, subject: &str, depth: i64| SimulatedTaskResult { kind: kind.into(), subject: Some(subject.into()), request: Value::map([("depth", depth.into())]), result: Value::map([("seam", s("iron"))]) };
    for wrong in [result("example:survey", "mine:1", 9), result("example:survey", "mine:2", 3), result("example:assay", "mine:1", 3)] {
        let mut b = w.create_branch(BranchSource::Current, BranchPolicy { task_results: vec![wrong], ..Default::default() }).unwrap();
        b.advance_to(6).unwrap();
        assert_eq!(pending(b.world()), "pending");
        assert!(b.incomplete().iter().any(|n| n.contains("task:survey")));
    }

    // The declared result for this task is committed in the branch, as the host's answer would be.
    let mut b = w.create_branch(BranchSource::Current, BranchPolicy { task_results: vec![result("example:survey", "mine:1", 3)], ..Default::default() }).unwrap();
    b.advance_to(6).unwrap();
    let task = b.world().state().rec("external_tasks", "task:survey").unwrap().clone();
    assert_eq!(task.get("status"), Some(&s("completed")));
    assert_eq!(task.get("result"), Some(&Value::map([("seam", s("iron"))])));
    assert!(b.world().events().iter().any(|e| e.event_type == "task.resolved" && e.subject_ids.contains(&"task:survey".to_string())));
    assert_eq!(b.incomplete().len(), 1, "only the decision provider is left unmodelled: {:?}", b.incomplete());
    assert_eq!(World::close_branch(b).get("tasks_answered"), Some(&Value::Int(1)));

    // None of it reached the source.
    assert_eq!(asked.load(Ordering::SeqCst), asked_by_source);
    assert_eq!(fingerprint(&w), before);
    assert_eq!(pending(&w), "pending");
}

fn spec() -> ModelSpec {
    let own = "camp:a|example:strength".to_string();
    let theirs = "camp:b|example:reserve".to_string();
    ModelSpec {
        version: "skirmish:1".into(),
        actions: vec![
            ModelAction { id: "raid".into(), requires: vec![(own.clone(), 3), (theirs.clone(), 1)], changes: vec![(own.clone(), -3), (theirs.clone(), -2)] },
            ModelAction { id: "rest".into(), requires: vec![], changes: vec![(own.clone(), 1)] },
            ModelAction { id: "charge".into(), requires: vec![(own.clone(), 100)], changes: vec![(theirs.clone(), -100)] },
        ],
        objective: vec![(own.clone(), 1), (theirs.clone(), -1)],
        terminal_at_or_below: vec![(theirs.clone(), 0)],
        unknowns: BTreeMap::from([(theirs, vec![2.into(), 4.into(), 6.into(), 8.into()])]),
        seed: 9,
        omitted_rules: vec!["weather".into()],
        approximations: vec!["losses are fixed".into()],
        valid_for_ticks: Some(10),
    }
}

#[test]
fn a_model_root_is_built_through_the_contract_from_what_the_observer_may_read() {
    let mut w = world(4);
    w.advance_to(3, None).unwrap();
    let scout = Observer::scoped("person:scout", &[]);
    let staff = Observer::scoped("person:quartermaster", &["example:staff"]);
    let (own, theirs) = ("camp:a|example:strength", "camp:b|example:reserve");
    let before = fingerprint(&w);

    // describe_model, before a job begins: the operations, the numbers, the version and what the model declares.
    let d = LightweightModel::describe(&spec());
    let ops: Vec<&str> = d.get("operations").and_then(Value::as_list).unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(ops, ["describe_model", "create_root", "enumerate_actions", "fork", "apply", "undo", "sample", "observe", "evaluate", "terminal", "hash", "release"]);
    assert_eq!((d.get("numeric_semantics"), d.get("model_version"), d.get("undo"), d.get("sample")), (Some(&s("integer")), Some(&s("skirmish:1")), Some(&true.into()), Some(&true.into())));
    assert_eq!(d.get("omitted_rules"), Some(&Value::List(vec![s("weather")])));
    assert_eq!(d.get("valid_for_ticks"), Some(&Value::Int(10)));

    // create_root through the contract: a provider, an observer and a frontier.
    let provider: &dyn Provider = &w;
    let frontier = provider.get_frontier(nexus::journal::WORLD).unwrap();
    let mut model = LightweightModel::create_root(provider, &scout, &frontier, spec()).unwrap();
    assert_eq!(model.frontier(), &frontier);
    assert_eq!(model.describe_model(), d);
    assert_eq!(model.value(own), Some(&Value::Int(7)));
    assert_eq!(model.value(theirs), None, "the root holds a fact its observer may not read");
    let seen = json::encode(&model.observe());
    assert!(seen.contains("camp:a") && !seen.contains("camp:b"), "{seen}");
    // Whoever may read the reserve gets it in the root, and a different model.
    let informed = LightweightModel::create_root(provider, &staff, &frontier, spec()).unwrap();
    assert_eq!(informed.value(theirs), Some(&Value::Int(4)));
    assert_ne!(informed.hash(), model.hash());

    // Noninterference (E15: "vary only concealed state and compare the permitted outputs"): a world that differs
    // in the concealed reserve alone gives the scout the same root, the same samples and the same results.
    let mut other = world(8);
    other.advance_to(3, None).unwrap();
    let mut twin = LightweightModel::create_root(&other, &scout, &other.frontier(), spec()).unwrap();
    assert_eq!(twin.hash(), model.hash());

    // enumerate_actions is bounded and legal in the model: a raid needs a reserve the model does not have yet.
    assert_eq!(model.enumerate_actions(10), ["rest"]);
    // sample: the reserve is supposed from the declared values, with the model's own stream, apart from what was read.
    let h0 = model.hash();
    let supposed = model.sample().unwrap();
    assert_eq!(supposed.len(), 1);
    assert_eq!(supposed[0].0, theirs);
    assert!([2, 4, 6, 8].contains(&supposed[0].1.as_int().unwrap()));
    assert_eq!(twin.sample().unwrap(), supposed, "the sample depended on the concealed value");
    assert_eq!(model.rng_draws(), 1);
    assert!(model.observe().get("sampled").unwrap().get(theirs).is_some() && model.observe().get("facts").unwrap().get(theirs).is_none());
    assert_eq!(model.enumerate_actions(10), ["raid", "rest"]);
    assert_eq!(model.enumerate_actions(1), ["raid"]);
    assert_eq!(informed.clone().sample().unwrap_err().code, ErrorCode::Unsupported, "what the observer can read is never sampled");

    // apply: a transition, or a rejection that leaves the model as it was.
    let h1 = model.hash();
    let reserve = supposed[0].1.as_int().unwrap();
    assert_eq!(model.evaluate(), 7 - reserve);
    for (bad_action, code) in [("charge", ErrorCode::PreconditionFailed), ("retreat", ErrorCode::UnknownReference)] {
        assert_eq!(model.apply(bad_action).unwrap_err().code, code);
        assert_eq!(model.hash(), h1, "a rejected action changed the model");
    }
    model.apply("raid").unwrap();
    assert_eq!((model.value(own), model.value(theirs)), (Some(&Value::Int(4)), Some(&Value::Int(reserve - 2))));
    assert_eq!(model.evaluate(), 4 - (reserve - 2));
    assert_ne!(model.hash(), h1);

    // fork: an independent child with a stream of its own.
    let mut child = model.fork("line:a");
    let parent_hash = model.hash();
    child.apply("rest").unwrap();
    child.sample().unwrap();
    assert_eq!(model.hash(), parent_hash, "a child changed its parent");
    assert_eq!(child.value(own), Some(&Value::Int(5)));
    assert_eq!(child.undo().and_then(|_| child.undo()).and_then(|_| child.undo()).unwrap_err().code, ErrorCode::InvalidTransition, "a child has nothing of its parent's to undo");

    // terminal: reached in a line of raids on a small reserve.
    assert_eq!(model.terminal(), if reserve - 2 <= 0 { Some(Value::map([("key", s(theirs)), ("bound", 0.into()), ("value", (reserve - 2).into()), ("result", model.evaluate().into())])) } else { None });
    let mut line = informed.fork("to the end");
    assert_eq!(line.terminal(), None);
    line.apply("raid").unwrap();
    line.apply("raid").unwrap();
    assert_eq!(line.terminal(), Some(Value::map([("key", s(theirs)), ("bound", 0.into()), ("value", 0.into()), ("result", 1.into())])));
    assert_eq!(line.apply("raid").unwrap_err().code, ErrorCode::PreconditionFailed);

    // undo restores everything, the stream's counters included.
    model.undo().unwrap();
    assert_eq!(model.hash(), h1);
    model.undo().unwrap();
    assert_eq!((model.hash(), model.rng_draws()), (h0.clone(), 0));
    assert_eq!(model.undo().unwrap_err().code, ErrorCode::InvalidTransition);

    // A root at a recorded frontier, after the world has moved on and the value has changed.
    w.submit_command(&cmd("c:grow", "core:update_fact", Value::map([("fact", s("fact:strength")), ("value", 9.into())]))).unwrap();
    w.advance_to(6, None).unwrap();
    assert_eq!(LightweightModel::create_root(&w, &scout, &w.frontier(), spec()).unwrap().value(own), Some(&Value::Int(9)));
    let then = LightweightModel::create_root(&w, &scout, &frontier, spec()).unwrap();
    assert_eq!((then.value(own), then.frontier().tick), (Some(&Value::Int(7)), 3));
    assert_eq!(then.hash(), h0);

    // release, and none of it touched a world: no state, journal, receipt or draw.
    assert_eq!(then.release(), Value::map([("model_version", s("skirmish:1")), ("transitions", 0.into()), ("draws", 0.into())]));
    let mut used = LightweightModel::create_root(&other, &scout, &other.frontier(), spec()).unwrap();
    used.sample().unwrap();
    used.apply("rest").unwrap();
    assert_eq!(used.release(), Value::map([("model_version", s("skirmish:1")), ("transitions", 1.into()), ("draws", 1.into())]));
    let mut again = world(4);
    again.advance_to(3, None).unwrap();
    assert_eq!(fingerprint(&again), before, "building and running models changed the world they were read from");
}
