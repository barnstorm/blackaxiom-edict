//! Portable world package: world configuration, content, the initial records and setup commands in one loadable
//! document.
//!
//! A package is everything a host needs to bring a world to its initial state without an authoring application:
//! `World::create` configuration, the `Content` manifest, and the initial state in either or both of two forms:
//! `initial_records`, which say what exists and what is true (see [`crate::initial`]), and the ordered `setup`
//! commands, which are executed at tick 1 after the records. Both come to the same world. Loading goes through
//! the same validation as the incremental engine interfaces.

use crate::ext::DomainProfile;
use crate::initial::InitialRecords;
use crate::rules::Content;
use crate::state::bad;
use crate::world::{World, WorldConfig};
use nexus::message::{req, req_int, req_str};
use nexus::{json, ErrorCode, Intent, NexusError, QualifiedId, Result, Status, Value};
use std::collections::BTreeMap;

pub const PACKAGE_FORMAT: &str = "edict.world_package";
pub const PACKAGE_FORMAT_VERSION: i64 = 1;

#[derive(Clone, Debug)]
pub struct WorldPackage {
    pub package_id: String,
    pub version: String,
    pub world_id: String,
    pub seed: u64,
    pub profile: DomainProfile,
    pub content: Content,
    /// What exists and what is true at the start, by record collection. Lowered to commands at tick 1, before
    /// `setup` ([`WorldPackage::commands`]). Empty in every package written before it existed.
    pub initial: InitialRecords,
    /// Commands submitted before the first tick and executed at tick 1, after the initial records, in order.
    pub setup: Vec<Intent>,
}

impl WorldPackage {
    pub fn new(package_id: &str, version: &str, world_id: &str, seed: u64, profile: DomainProfile) -> Result<Self> {
        QualifiedId::parse(package_id)?;
        QualifiedId::parse(&format!("edict:{world_id}"))?;
        if version.is_empty() {
            return Err(bad("package version must not be empty"));
        }
        Ok(WorldPackage {
            package_id: package_id.into(),
            version: version.into(),
            world_id: world_id.into(),
            seed,
            profile,
            content: Content::new(),
            initial: InitialRecords::new(),
            setup: Vec::new(),
        })
    }

    pub fn config(&self) -> WorldConfig {
        let mut cfg = WorldConfig::new(&self.world_id, self.seed);
        cfg.profile = self.profile;
        cfg
    }

    fn body(&self) -> BTreeMap<nexus::Text, Value> {
        let mut m = BTreeMap::new();
        m.insert("format".into(), PACKAGE_FORMAT.into());
        m.insert("format_version".into(), PACKAGE_FORMAT_VERSION.into());
        m.insert("engine_version".into(), crate::state::ENGINE_VERSION.into());
        m.insert("package_id".into(), self.package_id.as_str().into());
        m.insert("version".into(), self.version.as_str().into());
        m.insert(
            "world".into(),
            Value::map([
                ("world_id", self.world_id.as_str().into()),
                ("seed", (self.seed as i64).into()),
                ("profile", self.profile.as_str().into()),
            ]),
        );
        m.insert("content".into(), self.content.manifest());
        m.insert("content_hash".into(), self.content.manifest_hash().into());
        // Left out when empty, so a package written before the section existed keeps its hash.
        if !self.initial.is_empty() {
            m.insert("initial_records".into(), self.initial.to_value());
        }
        m.insert("setup".into(), Value::List(self.setup.iter().map(Intent::to_value).collect()));
        m
    }

    /// Canonical hash of the semantic package contents.
    pub fn package_hash(&self) -> String {
        json::hash(&Value::Map(self.body().into()))
    }

    pub fn to_value(&self) -> Value {
        let mut m = self.body();
        m.insert("package_hash".into(), self.package_hash().into());
        Value::Map(m.into())
    }

    pub fn from_value(v: &Value) -> Result<WorldPackage> {
        if req_str(v, "format")? != PACKAGE_FORMAT {
            return Err(bad("not an EDICT world package"));
        }
        if req_int(v, "format_version")? != PACKAGE_FORMAT_VERSION {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "unsupported world package format version"));
        }
        let world = req(v, "world")?;
        let profile_name = req_str(world, "profile")?;
        let profile = DomainProfile::parse(&profile_name).ok_or_else(|| bad(&format!("unknown domain profile {profile_name:?}")))?;
        let seed = u64::try_from(req_int(world, "seed")?).map_err(|_| bad("seed must be non-negative"))?;
        let mut p = WorldPackage::new(&req_str(v, "package_id")?, &req_str(v, "version")?, &req_str(world, "world_id")?, seed, profile)?;
        p.content = Content::from_manifest(req(v, "content")?)?;
        p.initial = InitialRecords::from_value(v.get("initial_records").unwrap_or(&Value::Map(BTreeMap::new().into())))?;
        p.initial.check_profile(&profile)?;
        // Either section may be left out when it holds nothing.
        let empty = Value::List(Vec::new());
        let setup = v.get("setup").unwrap_or(&empty);
        for i in setup.as_list().ok_or_else(|| bad("setup must be a list of commands"))? {
            p.setup.push(Intent::from_value(i)?);
        }
        let record_ids = p.initial.operation_ids();
        if let Some(c) = p.setup.iter().find(|c| record_ids.contains(&c.operation_id)) {
            return Err(bad(&format!("setup command {} reuses the id of an initial record", c.operation_id)));
        }
        if let Some(h) = v.get("content_hash") {
            if h.as_str() != Some(p.content.manifest_hash().as_str()) {
                return Err(bad("content_hash does not match the package content"));
            }
        }
        if let Some(h) = v.get("package_hash") {
            if h.as_str() != Some(p.package_hash().as_str()) {
                return Err(bad("package_hash does not match the package contents"));
            }
        }
        Ok(p)
    }

    /// The commands that bring a world to its initial state, in the order they run: those the initial records
    /// lower to ([`InitialRecords::commands`]), then `setup`. A host that fills the world slot itself reads the
    /// records; one that uses EDICT runs these.
    pub fn commands(&self) -> Vec<Intent> {
        self.initial.commands().into_iter().chain(self.setup.iter().cloned()).collect()
    }

    /// Creates the world and executes the initial records and the setup commands at tick 1
    /// ([`WorldPackage::commands`]). Any rejected or failed command is an error that names the command, so a
    /// package either reaches its declared initial state or does not load.
    pub fn instantiate(&self, diagnostics: bool) -> Result<World> {
        let mut cfg = self.config();
        cfg.diagnostics_enabled = diagnostics;
        self.instantiate_with(cfg)
    }

    /// [`Self::instantiate`] under a configuration the caller chose (the package's world id, seed and profile, with
    /// other settings of its own, such as `WorldConfig::reference_rule_evaluator`).
    pub fn instantiate_with(&self, cfg: WorldConfig) -> Result<World> {
        let mut w = World::create(cfg, self.content.clone())?;
        let commands = self.commands();
        for c in &commands {
            let r = w.submit_command(c)?;
            if r.status == Status::Rejected {
                return Err(setup_error(c, r.code, &r.message));
            }
        }
        w.step()?;
        for c in &commands {
            let r = w.command_status(&c.operation_id)?;
            if r.status != Status::Completed {
                return Err(setup_error(c, r.code, &r.message));
            }
        }
        Ok(w)
    }
}

fn setup_error(c: &Intent, code: Option<ErrorCode>, message: &str) -> NexusError {
    let mut e = NexusError::new(
        code.unwrap_or(ErrorCode::PreconditionFailed),
        format!("setup command {} ({}) did not complete: {message}", c.operation_id, c.action_type),
    );
    e.details = Value::map([("operation_id", c.operation_id.as_str().into())]);
    e
}
