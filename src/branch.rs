//! Analysis branches (Addendum 01 E10.1, ED-A021): an isolated copy of a world for hypothetical execution.
//!
//! A branch is created from the world as it stands, from a compatible committed checkpoint, or from a frontier
//! the world can still reconstruct. It keeps its baseline frontier, the content hash and the model version it was
//! created under. Its state, identifiers, random streams, receipts, journal and command log are its own: nothing a
//! branch does, and nothing done to it, reaches the world it came from.
//!
//! A branch dispatches nothing to the outside. The live decision hook of its source is not carried over, and an
//! external task in a branch is answered from the results its policy declares: one result for one kind of task,
//! subject and request, never reused for another. What a branch could not stand in for it reports
//! ([`Branch::incomplete`]), so a caller knows the run is not the whole consequence.
//!
//! A branch is privileged: it holds the whole world. It is not a decision context for an actor who may not read
//! all of it; that root is built from what an observer may read ([`crate::ext::LightweightModel::create_root`]).

use crate::world::World;
use nexus::{ErrorCode, Frontier, Intent, NexusError, Result, Status, Tick, Value};

/// The issuer of the commands a branch submits for itself (the results that stand in for external tasks).
pub const BRANCH_ISSUER: &str = "edict:branch";

/// Where a branch starts.
#[derive(Clone, Copy, Debug)]
pub enum BranchSource<'a> {
    /// The world as it stands.
    Current,
    /// A committed checkpoint of this world (same world id and content hash, or the branch is refused).
    Checkpoint(&'a Value),
    /// The frontier of a past tick the world can reconstruct (`World::query_at_frontier`'s rule).
    Frontier(Tick),
}

/// The result declared for one external task: used for a task of this kind, subject and request, and no other.
#[derive(Clone, Debug, PartialEq)]
pub struct SimulatedTaskResult {
    pub kind: String,
    pub subject: Option<String>,
    pub request: Value,
    pub result: Value,
}

/// What a branch is created under.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BranchPolicy {
    /// The version of the model the analysis runs, kept with the branch.
    pub model_version: String,
    /// When given, the branch's random streams start again from this seed instead of continuing its source's.
    pub seed: Option<u64>,
    /// The results that stand in for external tasks: recorded ones or declared ones.
    pub task_results: Vec<SimulatedTaskResult>,
}

/// An isolated branch of a world. Dropping it releases it; [`Branch::close`] also says what it did.
pub struct Branch {
    world: World,
    baseline: Frontier,
    baseline_state_hash: String,
    content_hash: String,
    policy: BranchPolicy,
    incomplete: Vec<String>,
    answered: u64,
}

impl World {
    /// Creates an isolated analysis branch (Addendum 01 E12.1 `create_branch`; ED-A021). The parent is not changed
    /// by the creation, by anything the branch runs, or by its release.
    pub fn create_branch(&self, source: BranchSource, policy: BranchPolicy) -> Result<Branch> {
        let world = match source {
            BranchSource::Current => self.branch_world(None, policy.seed, BRANCH_ISSUER)?,
            BranchSource::Frontier(tick) => self.branch_world(Some(tick), policy.seed, BRANCH_ISSUER)?,
            BranchSource::Checkpoint(checkpoint) => {
                let mut w = World::restore(self.config().clone(), self.content().clone(), checkpoint)?;
                w.attach_modules(self.modules_clone())?;
                w.detach_for_branch(policy.seed, BRANCH_ISSUER);
                w
            }
        };
        let mut incomplete = Vec::new();
        if self.has_decision_hook() {
            incomplete.push("the source's decision provider is not asked in a branch: install a hook on the branch's world to model its decisions".to_string());
        }
        Ok(Branch {
            baseline: world.frontier(),
            baseline_state_hash: world.state_hash(),
            content_hash: world.content().manifest_hash(),
            world,
            policy,
            incomplete,
            answered: 0,
        })
    }

    /// Releases a branch and returns what it was and did (Addendum 01 E12.1 `close_branch`).
    pub fn close_branch(branch: Branch) -> Value {
        branch.close()
    }
}

impl Branch {
    /// The frontier of the source the branch started from.
    pub fn baseline(&self) -> &Frontier {
        &self.baseline
    }

    /// The state hash at the baseline.
    pub fn baseline_state_hash(&self) -> &str {
        &self.baseline_state_hash
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    pub fn model_version(&self) -> &str {
        &self.policy.model_version
    }

    /// The branch's world, to read.
    pub fn world(&self) -> &World {
        &self.world
    }

    /// The branch's world, to drive: commands, a decision hook of the analysis's own, steps. External tasks are
    /// answered by [`Branch::advance_to`] only.
    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// What the branch could not stand in for: each external task with no declared result, and a decision
    /// provider of the source that a branch does not ask. Empty when the run is the whole modelled consequence.
    pub fn incomplete(&self) -> &[String] {
        &self.incomplete
    }

    /// Advances the branch tick by tick to `target`, answering each open external task from the declared results
    /// before the tick that would have waited for it. A task with no result for its kind, subject and request is
    /// left open and reported once.
    pub fn advance_to(&mut self, target: Tick) -> Result<Tick> {
        if target < self.world.tick() {
            return Err(NexusError::new(ErrorCode::PreconditionFailed, "target tick is in the past"));
        }
        self.answer_tasks()?;
        while self.world.tick() < target {
            let next = self.world.tick() + 1;
            self.world.advance_to(next, None)?;
            self.answer_tasks()?;
        }
        Ok(self.world.tick())
    }

    fn answer_tasks(&mut self) -> Result<()> {
        for task in self.world.read_pending_tasks(None) {
            let field = |k: &str| task.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let (id, kind, subject) = (field("id"), field("kind"), field("subject"));
            let request = task.get("request").cloned().unwrap_or(Value::Null);
            let declared = self.policy.task_results.iter().find(|r| r.kind == kind && r.subject.as_deref().unwrap_or("") == subject && r.request == request);
            let Some(declared) = declared else {
                let note = format!("external task {id} ({kind}) has no declared result for its subject and request");
                if !self.incomplete.contains(&note) {
                    self.incomplete.push(note);
                }
                continue;
            };
            let key = format!("branch:{id}");
            if self.world.command_status(&key).is_ok() {
                continue;
            }
            let answer = Intent {
                operation_id: key.clone(),
                issuer_id: BRANCH_ISSUER.into(),
                actor_ref: None,
                action_type: "core:resolve_external_task".into(),
                schema_version: 1,
                effective_tick: None,
                expected_revisions: Default::default(),
                execution_epoch: None,
                parameters: Value::map([("task", id.as_str().into()), ("idempotency_key", key.as_str().into()), ("result", declared.result.clone())]),
            };
            let r = self.world.submit_command(&answer)?;
            if r.status == Status::Rejected {
                return Err(NexusError::new(r.code.unwrap_or(ErrorCode::PreconditionFailed), format!("the declared result for {id} was refused: {}", r.message)));
            }
            self.answered += 1;
        }
        Ok(())
    }

    /// Releases the branch: what it started from, where it got to, and what it could not model.
    pub fn close(self) -> Value {
        Value::map([
            ("baseline_tick", self.baseline.tick.into()),
            ("baseline_revision", self.baseline.revision.0.as_str().into()),
            ("baseline_cursor", (self.baseline.cursor as i64).into()),
            ("baseline_state_hash", self.baseline_state_hash.as_str().into()),
            ("content_hash", self.content_hash.as_str().into()),
            ("model_version", self.policy.model_version.as_str().into()),
            ("tick", self.world.tick().into()),
            ("state_hash", self.world.state_hash().as_str().into()),
            ("events", (self.world.events().len() as i64).into()),
            ("tasks_answered", (self.answered as i64).into()),
            ("incomplete", Value::List(self.incomplete.iter().map(|s| s.as_str().into()).collect())),
        ])
    }
}
