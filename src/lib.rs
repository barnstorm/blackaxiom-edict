//! EDICT: authoritative persistent world simulation.

pub mod abi;
pub mod benchmark;
pub mod branch;
pub mod compiled;
pub mod diagnostics;
pub mod dims;
pub mod domain;
pub mod ext;
pub mod general;
pub mod initial;
pub mod scenario;
pub mod schema;
pub mod module;
pub mod ops;
pub mod package;
pub mod rules;
pub mod state;
pub mod table;
pub mod topology;
pub mod vocabulary;
pub mod world;

pub use branch::{Branch, BranchPolicy, BranchSource, SimulatedTaskResult, BRANCH_ISSUER};
pub use diagnostics::{DecisionTrace, Report, RuleTrace};
pub use ext::{ActiveRule, ActiveRuleKind, CombineOp, DomainProfile, LightweightModel, ModelAction, ModelSpec, PrecedenceGroup, ProposedEvent};
pub use general::{
    Boundary, CollectionDefinition, CollectionKind, Disposition, InvariantDef, PendingOrder, ProcedureDefinition, Selection,
    StabilizationRule,
};
pub use initial::{InitialCollection, InitialRecords, INITIAL_COLLECTIONS, INITIAL_ISSUER};
pub use package::WorldPackage;
pub use rules::{ActionDef, Content, CostSpec, ExecutionMode, Expr, InterruptionPolicy, OutcomeSpec, ParamType, ReportDef, RivalPolicy, ResourceDef, Rule, RuleTrigger, TargetSpec};
pub use state::Phase;
pub use vocabulary::builtin_vocabulary;
pub use world::{event_readable, REFERENCE_DECISION_MODULE, WITNESSED, ActionPhase, AdvanceResult, AutonomousIntent, CANCEL_SCHEDULED_ACTION, CollectorHook, FaultPoint, DecisionHook, EventFilter, HistoricalQueryResult, HistoryFootprint, LineageRef, PhaseView, TickResult, World, WorldConfig, BoundaryResult};
