//! Executable extension modules (spec 5.1 and 24.2) and the module loader.
//!
//! Modules receive a read-only context and return effects. Only the transaction manager commits them.

use crate::state::{bad, State};
use nexus::{json, ErrorCode, Event, NexusError, Result, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleManifest {
    pub id: String,
    pub version: String,
    pub dependencies: Vec<String>,
    pub operations: Vec<String>,
    pub config_schema_version: i64,
    pub state_schema_version: i64,
    /// Lower values run first among modules whose dependencies are satisfied.
    pub priority: i64,
}

/// A request to run a command through the transaction manager.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub command: String,
    pub params: Value,
}

impl Effect {
    pub fn new(command: &str, params: Value) -> Effect {
        Effect { command: command.into(), params }
    }
}

pub type Batch = Vec<Effect>;

/// Read-only view of committed state plus deterministic random values. No mutable access.
pub struct ModuleContext<'a> {
    state: &'a State,
    module: &'a str,
}

impl<'a> ModuleContext<'a> {
    pub(crate) fn new(state: &'a State, module: &'a str) -> ModuleContext<'a> {
        ModuleContext { state, module }
    }

    pub fn tick(&self) -> Tick {
        self.state.tick
    }

    pub fn record(&self, collection: &str, id: &str) -> Option<&'a Value> {
        self.state.rec(collection, id)
    }

    pub fn records(&self, collection: &str) -> Vec<(&'a str, &'a Value)> {
        self.state.recs(collection).collect()
    }

    pub fn balance(&self, account: &str, resource: &str) -> i64 {
        self.state.account(account).map_or(0, |a| self.state.label(resource).map_or(0, |r| a.balance(r)))
    }

    /// Deterministic value in `0..bound`, a pure function of seed, tick, module, stream and `n`.
    pub fn random(&self, stream: &str, n: u64, bound: i64) -> i64 {
        let key = Value::map([
            ("seed", (self.state.seed as i64).into()),
            ("tick", self.state.tick.into()),
            ("module", self.module.into()),
            ("stream", stream.into()),
            ("n", (n as i64).into()),
        ]);
        let h = json::hash(&key);
        let x = u64::from_str_radix(&h[..h.len().min(15)], 16).unwrap_or(0);
        (x % bound.max(1) as u64) as i64
    }
}

/// An executable extension module (spec 24.2). The coordinator calls it in dependency and priority order, and it
/// changes the world only through the effects it returns.
///
/// A module's own in-memory state is part of the tick: each tick takes a copy of every module (`boxed_clone`) with
/// its backup, and a tick that fails puts that copy back, as it puts back the world's state and random streams
/// (spec 17: "If a tick fails, restore its initial state and random stream positions"; BA-CAR-001 ED-01.T2). So
/// anything a module keeps in its own fields is as it was before the failed tick: a flag meant to survive a failure
/// (fail once, then succeed) cannot live there; it lives outside the module, in something its clones share.
pub trait Module {
    fn manifest(&self) -> ModuleManifest;
    fn validate_config(&self, _config: &Value) -> Result<()> {
        Ok(())
    }
    /// Returns the initial module state.
    fn initialize(&mut self, _ctx: &ModuleContext, _config: &Value) -> Result<Value> {
        Ok(Value::Null)
    }
    fn handle_phase(&mut self, _ctx: &ModuleContext, _phase: &str) -> Result<Batch> {
        Ok(Vec::new())
    }
    fn handle_event(&mut self, _ctx: &ModuleContext, _event: &Event) -> Result<Batch> {
        Ok(Vec::new())
    }
    /// Whether the module's decision phase must run every tick even when no work is due anywhere (the default: a
    /// module may act on the state alone at any tick, so a skipped tick could skip its work). A module that acts
    /// only when an event reaches it or when due work calls it returns false, which lets `World::advance_to` cross
    /// the idle ticks (EDICT 26: "Apply periodic changes only when due"; BA-CAR-001 ED-02.T3).
    fn needs_every_tick(&self) -> bool {
        true
    }
    fn export_state(&self) -> Value {
        Value::Null
    }
    fn restore_state(&mut self, _state: &Value) -> Result<()> {
        Ok(())
    }
    fn migrate_state(&self, from_version: i64, _state: Value) -> Result<Value> {
        Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("no migration from module state version {from_version}")))
    }
    fn boxed_clone(&self) -> Box<dyn Module>;
}

pub struct Loaded {
    pub module: Box<dyn Module>,
    pub config: Value,
}

impl Clone for Loaded {
    fn clone(&self) -> Loaded {
        Loaded { module: self.module.boxed_clone(), config: self.config.clone() }
    }
}

/// Modules in dependency order, as accepted by the loader.
#[derive(Clone, Default)]
pub struct ModuleRegistry {
    pub(crate) ordered: Vec<Loaded>,
}

impl ModuleRegistry {
    /// Rejects duplicate IDs, missing dependencies, dependency cycles and invalid configuration.
    pub fn load(modules: Vec<(Box<dyn Module>, Value)>) -> Result<ModuleRegistry> {
        let mut by_id: BTreeMap<String, (Box<dyn Module>, Value, ModuleManifest)> = BTreeMap::new();
        for (m, cfg) in modules {
            let man = m.manifest();
            if by_id.contains_key(&man.id) {
                return Err(bad(&format!("duplicate module {}", man.id)));
            }
            m.validate_config(&cfg)?;
            by_id.insert(man.id.clone(), (m, cfg, man));
        }
        for (id, (_, _, man)) in &by_id {
            for d in &man.dependencies {
                if !by_id.contains_key(d) {
                    return Err(NexusError::new(ErrorCode::UnknownReference, format!("module {id} requires missing module {d}")));
                }
            }
        }
        let mut done: BTreeSet<String> = BTreeSet::new();
        let mut order: Vec<String> = Vec::new();
        while done.len() < by_id.len() {
            let mut ready: Vec<&ModuleManifest> = by_id
                .values()
                .map(|(_, _, m)| m)
                .filter(|m| !done.contains(&m.id) && m.dependencies.iter().all(|d| done.contains(d)))
                .collect();
            if ready.is_empty() {
                let stuck: Vec<&str> = by_id.keys().filter(|k| !done.contains(*k)).map(String::as_str).collect();
                return Err(bad(&format!("module dependency cycle among {}", stuck.join(", "))));
            }
            ready.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
            let next = ready[0].id.clone();
            done.insert(next.clone());
            order.push(next);
        }
        let ordered = order
            .into_iter()
            .map(|id| {
                let (module, config, _) = by_id.remove(&id).unwrap();
                Loaded { module, config }
            })
            .collect();
        Ok(ModuleRegistry { ordered })
    }

    pub fn order(&self) -> Vec<String> {
        self.ordered.iter().map(|l| l.module.manifest().id).collect()
    }
}
