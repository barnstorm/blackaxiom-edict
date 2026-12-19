//! Content: resource definitions and rules with typed expression trees.

use crate::ops::{Op, COMMAND_TYPES, EMIT};
use crate::state::{bad, State};
use nexus::message::req_str;
use crate::general::only;
pub use crate::compiled::Code;
use nexus::{json, ErrorCode, Event, Labels, NexusError, QualifiedId, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Typed expression. No source text is ever evaluated.
///
/// JSON forms: scalars and lists are literals; `{"lit": v}`; `{"event_field": "a.b"}`;
/// `{"attr": {"entity": e, "key": "k"}}`; `{"derived": {"entity": e, "field": "f"}}` (the attribute with the active
/// rule instances applied, Addendum 01 E4.3); `{"balance": {"account": e, "resource": "r"}}`;
/// `{"rand": {"stream": "s", "bound": 10}}`; `{"map": {"k": e}}`;
/// `{"op": "lt", "args": [e, ...]}`.
/// `event_field` reads payload keys (a dotted path; a numeric segment indexes a list); event metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`.
///
/// Record references and bounded collection queries over domain records (spec 16.1):
/// - `{"record": {"collection": "offices", "id": e, "field": "holder"}}` reads one field (a dotted path);
///   a missing record or field reads as unknown.
/// - `{"dimension": {"from": e, "to": e, "name": "trust"}}` reads a directional relationship dimension; an
///   absent edge reads as the dimension's initial value (spec 11.2); an undefined dimension reads as unknown.
/// - `{"belief": {"holder": e, "fact": e}}` reads the holder's confidence in a fact; no belief reads as unknown,
///   never as the authoritative value (spec 13.4).
/// - `{"count": {"collection": c, "where": {"field": e}, "limit": n}}` counts records whose fields equal the
///   given values; `{"first": {...}}` returns the first matching record id in canonical order, or null.
///   Both examine at most `limit` records and fail with `WORK_LIMIT_REACHED` beyond it (spec 14.4, 26).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Lit(Value),
    EventField(Vec<String>),
    Attr(Box<Expr>, String),
    /// `{"derived": {"entity": .., "field": ..}}`: an integer attribute of an entity with the active rule instances
    /// that modify it applied in precedence order (Addendum 01 E4.3). The base attribute is not changed.
    Derived(Box<Expr>, String),
    Balance(Box<Expr>, String),
    Rand(String, i64),
    MapOf(BTreeMap<String, Expr>),
    Call(String, Vec<Expr>),
    Record { collection: String, id: Box<Expr>, field: Vec<String> },
    Dimension { from: Box<Expr>, to: Box<Expr>, name: String },
    Belief { holder: Box<Expr>, fact: Box<Expr> },
    Query { first: bool, collection: String, filter: BTreeMap<String, Expr>, limit: i64 },
}

/// Domain record collections that expressions may read. Engine bookkeeping (cooldowns, module state) is not
/// readable, so content cannot depend on it.
pub const READABLE_COLLECTIONS: &[&str] = &[
    "individuals",
    "institutions",
    "memberships",
    "offices",
    "appointments",
    "authority_grants",
    "places",
    "place_links",
    "dimensions",
    "relationship_dimensions",
    "facts",
    "fact_definitions",
    "beliefs",
    "channels",
    "pending_deliveries",
    "commitments",
    "goals",
    "external_tasks",
    "collections",
    "incarnations",
    "windows",
    "pending_ops",
    "projections",
    "conditions",
];

/// Upper bound on a collection query's `limit`.
pub const MAX_QUERY_LIMIT: i64 = 100_000;
/// Maximum expression-tree depth accepted from content or evaluated at run time (SYS-R04.T4).
pub const MAX_EXPR_DEPTH: usize = 64;

fn collection_name(x: &Value, form: &str) -> Result<String> {
    let c = req_str(x, "collection").map_err(|_| bad(&format!("{form}.collection must name a record collection")))?;
    if !READABLE_COLLECTIONS.contains(&c.as_str()) {
        return Err(bad(&format!("{form}.collection {c:?} is not a readable record collection")));
    }
    Ok(c)
}

fn sub(x: &Value, form: &str, key: &str, depth: usize) -> Result<Box<Expr>> {
    Ok(Box::new(Expr::parse_at(x.get(key).ok_or_else(|| bad(&format!("{form}.{key}")))?, depth + 1)?))
}

fn path_of(s: &str, what: &str) -> Result<Vec<String>> {
    if s.is_empty() || s.split('.').any(str::is_empty) {
        return Err(bad(&format!("{what} must be a non-empty dotted path")));
    }
    Ok(s.split('.').map(str::to_string).collect())
}

/// Operators. Besides Boolean, comparison and arithmetic: `if` (condition, then, else; an unknown condition gives
/// unknown), `min` and `max` over integers, and `concat`, which joins text and integers into one identifier.
/// Operators. Besides logic, comparison and arithmetic: `if` (3 args); `min`, `max`, `concat` (1 or more);
/// `len` (the size of a list, map or text); `contains` (a list holds a value, a map has a key, text has a piece);
/// `coalesce` (the first argument that is neither unknown nor null, else null); `mod` (Euclidean remainder).
pub const OPS: [&str; 21] = ["and", "or", "not", "eq", "ne", "lt", "le", "gt", "ge", "add", "sub", "mul", "div", "if", "min", "max", "concat", "len", "contains", "coalesce", "mod"];

impl Expr {
    pub fn parse(v: &Value) -> Result<Expr> {
        Self::parse_at(v, 0)
    }

    fn parse_at(v: &Value, depth: usize) -> Result<Expr> {
        if depth >= MAX_EXPR_DEPTH {
            return Err(bad(&format!("expression nesting exceeds the depth budget {MAX_EXPR_DEPTH}")));
        }
        let m = match v {
            Value::Map(m) => m,
            other => return Ok(Expr::Lit(other.clone())),
        };
        if m.len() != 1 && !(m.len() == 2 && m.contains_key("op") && m.contains_key("args")) {
            return Err(bad("expression objects must have exactly one form key"));
        }
        if let Some(op) = m.get("op") {
            let op = op.as_str().ok_or_else(|| bad("op must be a string"))?;
            if !OPS.contains(&op) {
                return Err(bad(&format!("unknown operator {op:?}")));
            }
            let args = m.get("args").and_then(Value::as_list).ok_or_else(|| bad("args must be a list"))?;
            let args = args.iter().map(|v| Expr::parse_at(v, depth + 1)).collect::<Result<Vec<_>>>()?;
            let arity_ok = match op {
                "not" | "len" => args.len() == 1,
                "if" => args.len() == 3,
                "and" | "or" | "min" | "max" | "concat" | "coalesce" => !args.is_empty(),
                _ => args.len() == 2,
            };
            if !arity_ok {
                return Err(bad(&format!("wrong argument count for {op:?}")));
            }
            return Ok(Expr::Call(op.into(), args));
        }
        let (k, x) = m.iter().next().unwrap();
        match k.as_str() {
            "lit" => Ok(Expr::Lit(x.clone())),
            "event_field" => {
                let p = x.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("event_field must be a path string"))?;
                Ok(Expr::EventField(p.split('.').map(str::to_string).collect()))
            }
            "attr" => Ok(Expr::Attr(Box::new(Expr::parse_at(x.get("entity").ok_or_else(|| bad("attr.entity"))?, depth + 1)?), req_str(x, "key")?)),
            "derived" => Ok(Expr::Derived(Box::new(Expr::parse_at(x.get("entity").ok_or_else(|| bad("derived.entity"))?, depth + 1)?), req_str(x, "field")?)),
            "balance" => Ok(Expr::Balance(
                Box::new(Expr::parse_at(x.get("account").ok_or_else(|| bad("balance.account"))?, depth + 1)?),
                req_str(x, "resource")?,
            )),
            "rand" => match x.get("bound") {
                Some(Value::Int(b)) if *b > 0 => Ok(Expr::Rand(req_str(x, "stream")?, *b)),
                _ => Err(bad("rand.bound must be a positive integer")),
            },
            "map" => {
                let inner = x.as_map().ok_or_else(|| bad("map must be an object"))?;
                Ok(Expr::MapOf(inner.iter().map(|(k, v)| Ok((k.to_string(), Expr::parse_at(v, depth + 1)?))).collect::<Result<_>>()?))
            }
            "record" => Ok(Expr::Record {
                collection: collection_name(x, "record")?,
                id: sub(x, "record", "id", depth)?,
                field: path_of(&req_str(x, "field").map_err(|_| bad("record.field"))?, "record.field")?,
            }),
            "dimension" => Ok(Expr::Dimension {
                from: sub(x, "dimension", "from", depth)?,
                to: sub(x, "dimension", "to", depth)?,
                name: req_str(x, "name").map_err(|_| bad("dimension.name"))?,
            }),
            // Shorthand for a content projection's current value (Unknown before the first tick ends).
            "projection" => Ok(Expr::Record {
                collection: "projections".into(),
                id: Box::new(Expr::parse_at(x, depth + 1)?),
                field: vec!["value".into()],
            }),
            "belief" => Ok(Expr::Belief { holder: sub(x, "belief", "holder", depth)?, fact: sub(x, "belief", "fact", depth)? }),
            "count" | "first" => {
                let collection = collection_name(x, k)?;
                let filter = match x.get("where") {
                    None => BTreeMap::new(),
                    Some(Value::Map(w)) => w.iter().map(|(f, e)| Ok((f.to_string(), Expr::parse_at(e, depth + 1)?))).collect::<Result<_>>()?,
                    Some(_) => return Err(bad(&format!("{k}.where must be an object of field: value"))),
                };
                let limit = match x.get("limit") {
                    Some(Value::Int(n)) if *n > 0 && *n <= MAX_QUERY_LIMIT => *n,
                    _ => return Err(bad(&format!("{k}.limit must be a positive integer up to {MAX_QUERY_LIMIT}"))),
                };
                Ok(Expr::Query { first: k == "first", collection, filter, limit })
            }
            other => Err(bad(&format!("unknown expression form {other:?}"))),
        }
    }

    /// Whether every event field the expression reads is one of `fields`, and it reads none of the event's own
    /// (`$type`, `$tick`, ...): its context can then be given as those slots alone.
    pub fn reads_only(&self, fields: &[&str]) -> bool {
        match self {
            Expr::Lit(_) | Expr::Rand(..) => true,
            Expr::EventField(p) => fields.contains(&p[0].as_str()),
            Expr::Attr(e, _) | Expr::Derived(e, _) | Expr::Balance(e, _) | Expr::Record { id: e, .. } => e.reads_only(fields),
            Expr::MapOf(m) => m.values().all(|e| e.reads_only(fields)),
            Expr::Call(_, args) => args.iter().all(|e| e.reads_only(fields)),
            Expr::Dimension { from, to, .. } | Expr::Belief { holder: from, fact: to } => from.reads_only(fields) && to.reads_only(fields),
            Expr::Query { filter, .. } => filter.values().all(|e| e.reads_only(fields)),
        }
    }

    /// Whether the value depends on the event context: it reads an event field or draws from a random stream (a
    /// draw is state: its count is hashed). An expression that does not, evaluated at two ticks between which no
    /// work committed, gives the same value both times.
    pub fn depends_on_event(&self) -> bool {
        match self {
            Expr::Lit(_) => false,
            Expr::Rand(..) | Expr::EventField(_) => true,
            Expr::Attr(e, _) | Expr::Derived(e, _) | Expr::Balance(e, _) | Expr::Record { id: e, .. } => e.depends_on_event(),
            Expr::MapOf(m) => m.values().any(Expr::depends_on_event),
            Expr::Call(_, args) => args.iter().any(Expr::depends_on_event),
            Expr::Dimension { from, to, .. } | Expr::Belief { holder: from, fact: to } => from.depends_on_event() || to.depends_on_event(),
            Expr::Query { filter, .. } => filter.values().any(Expr::depends_on_event),
        }
    }

    /// Whether the value draws from a random stream: what a failed effect group's counter restore is needed for
    /// (Addendum 01 ED-A014).
    pub fn draws(&self) -> bool {
        match self {
            Expr::Rand(..) => true,
            Expr::Lit(_) | Expr::EventField(_) => false,
            Expr::Attr(e, _) | Expr::Derived(e, _) | Expr::Balance(e, _) | Expr::Record { id: e, .. } => e.draws(),
            Expr::MapOf(m) => m.values().any(Expr::draws),
            Expr::Call(_, args) => args.iter().any(Expr::draws),
            Expr::Dimension { from, to, .. } | Expr::Belief { holder: from, fact: to } => from.draws() || to.draws(),
            Expr::Query { filter, .. } => filter.values().any(Expr::draws),
        }
    }

    /// Whether the value depends on the tick it is evaluated at or on a random draw: it reads the event's tick
    /// (`$tick` or the payload's `tick`) or draws from a stream.
    pub fn depends_on_tick(&self) -> bool {
        match self {
            Expr::Lit(_) => false,
            Expr::Rand(..) => true,
            Expr::EventField(p) => p[0] == "$tick" || p[0] == "tick",
            Expr::Attr(e, _) | Expr::Derived(e, _) | Expr::Balance(e, _) | Expr::Record { id: e, .. } => e.depends_on_tick(),
            Expr::MapOf(m) => m.values().any(Expr::depends_on_tick),
            Expr::Call(_, args) => args.iter().any(Expr::depends_on_tick),
            Expr::Dimension { from, to, .. } | Expr::Belief { holder: from, fact: to } => from.depends_on_tick() || to.depends_on_tick(),
            Expr::Query { filter, .. } => filter.values().any(Expr::depends_on_tick),
        }
    }

    /// The value of the expression against `st` and the event `ev`. The expression is compiled here and run once:
    /// for an expression met outside a world's content. A world runs the programs its content was compiled to
    /// ([`Code`]).
    pub fn eval(&self, st: &mut State, ev: Option<&Event>) -> Result<Value> {
        crate::compiled::Program::compile(self, &st.labels).eval(st, ev)
    }
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub op_type: String,
    pub args: BTreeMap<String, Code>,
}

impl Effect {
    /// Evaluates arguments and builds the operation, using the same schema as commands.
    pub fn instantiate(&self, st: &mut State, ev: &Event) -> Result<Op> {
        let mut params = BTreeMap::new();
        for (k, e) in &self.args {
            params.insert(k.into(), e.eval(st, Some(ev))?);
        }
        Op::parse(&self.op_type, &Value::Map(params.into()))
    }
}

/// Parses effect templates (`{"type": command, "args": {name: expression}}`), shared by rules and actions.
pub fn parse_effects(list: &[Value]) -> Result<Vec<Effect>> {
    let mut effects = Vec::new();
    for e in list {
        let t = req_str(e, "type")?;
        if t != EMIT && !COMMAND_TYPES.contains(&t.as_str()) {
            return Err(bad(&format!("unknown effect type {t:?}")));
        }
        let mut args = BTreeMap::new();
        if let Some(a) = e.get("args") {
            for (k, x) in a.as_map().ok_or_else(|| bad("args must be an object"))? {
                args.insert(k.to_string(), Code::parse(x)?);
            }
        }
        effects.push(Effect { op_type: t, args });
    }
    Ok(effects)
}

/// Trigger kind for a declarative rule (spec 16.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleTrigger {
    Event(String),
    Scheduled { every: nexus::Tick },
    StateTransition { event_type: String },
    Host(String),
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: String,
    pub trigger: String,
    pub trigger_kind: RuleTrigger,
    pub priority: i64,
    pub condition: Option<Code>,
    pub effects: Vec<Effect>,
    pub max_per_tick: Option<i64>,
    pub cooldown: Option<nexus::Tick>,
    /// Set when the content is compiled: the effect arguments draw from a random stream, so a failed group's
    /// counters are put back.
    pub draws: bool,
    pub raw: Value,
}

impl Rule {
    pub fn parse(v: &Value) -> Result<Rule> {
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let (trigger, trigger_kind) = match v.get("trigger") {
            Some(Value::Str(s)) if !s.is_empty() => {
                if s == "scheduled" {
                    let every = v.get("interval").and_then(Value::as_int).unwrap_or(1);
                    if every <= 0 {
                        return Err(bad("scheduled interval must be a positive integer"));
                    }
                    ("scheduled".to_string(), RuleTrigger::Scheduled { every })
                } else {
                    (s.to_string(), RuleTrigger::Event(s.to_string()))
                }
            }
            Some(Value::Map(m)) if m.len() == 1 => {
                let (k, val) = m.iter().next().unwrap();
                match k.as_str() {
                    "scheduled" => {
                        let every = val.get("every").and_then(Value::as_int).unwrap_or(0);
                        if every <= 0 {
                            return Err(bad("scheduled.every must be a positive integer"));
                        }
                        ("scheduled".to_string(), RuleTrigger::Scheduled { every })
                    }
                    "host" => {
                        let name = val.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("host trigger must be a non-empty string"))?;
                        (format!("host:{name}"), RuleTrigger::Host(name.to_string()))
                    }
                    "state_transition" => {
                        let ev = val.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("state_transition must name an event type"))?;
                        (ev.to_string(), RuleTrigger::StateTransition { event_type: ev.to_string() })
                    }
                    other => return Err(bad(&format!("unknown trigger kind {other:?}"))),
                }
            }
            _ => return Err(bad("trigger must be a non-empty string or trigger object")),
        };
        if let Some(p) = v.get("phase") {
            match p.as_str() {
                Some("reactions" | "periodic" | "decision" | "commands") => {}
                _ => return Err(bad("unsupported rule phase")),
            }
        }
        let priority = match v.get("priority") {
            None => 100,
            Some(Value::Int(i)) => *i,
            _ => return Err(bad("priority must be an integer")),
        };
        let max_per_tick = match v.get("max_applications_per_tick") {
            None => None,
            Some(Value::Int(i)) if *i > 0 => Some(*i),
            _ => return Err(bad("max_applications_per_tick must be a positive integer")),
        };
        let cooldown = match v.get("cooldown") {
            None => None,
            Some(Value::Int(i)) if *i >= 0 => Some(*i),
            _ => return Err(bad("cooldown must be a non-negative integer")),
        };
        let condition = v.get("condition").map(Code::parse).transpose()?;
        let effects = parse_effects(v.get("effects").and_then(Value::as_list).ok_or_else(|| bad("effects must be a list"))?)?;
        Ok(Rule { id, trigger, trigger_kind, priority, condition, effects, max_per_tick, cooldown, draws: false, raw: v.clone() })
    }
}

/// The unit of a resource whose definition names none.
pub const DEFAULT_UNIT: &str = "unit";

/// Rich resource definition (spec 12.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceDef {
    pub id: String,
    pub unit: String,
    pub precision: i64,
    pub allow_debt: bool,
    pub max_per_account: Option<i64>,
    /// EDICT 12.1's "optional expiry rules": a quantity credited to an account (produced, received by a transfer
    /// or a settlement, refunded) expires this many ticks after the tick of its credit. In phase 3 of that tick the
    /// world removes it from the balance and commits `resource.expired` (`account`, `resource`, `quantity`,
    /// `balance` left). A debit takes the credit that expires first; a reserved quantity does not expire while it
    /// is reserved. `None`: the type never expires and its accounts are what they were before expiry existed.
    pub expiry_ticks: Option<nexus::Tick>,
    /// Whether account balances sum to produced minus consumed minus expired (EDICT 12.2; BA-CAR-001 ED-03.T1): the
    /// transaction manager refuses at commit a unit that would change the accounts' total other than through the
    /// ledger events it commits, and `check_invariants` checks it against the journal.
    pub conserved: bool,
    /// Optional declared conserved total across all accounts (BA-CAR-001 ED-03.T1). The resource is then conserved
    /// as with `conserved`, and the transaction manager refuses at commit (`INVALID_TRANSITION`) a unit that would
    /// take what the accounts hold plus what has expired above it, or consume any of it: the total is issued by
    /// production, in one unit or several, up to the declared total, and kept once issued. `check_invariants` checks
    /// the same.
    pub conserved_total: Option<i64>,
}

impl ResourceDef {
    pub fn new(id: &str) -> Result<Self> {
        QualifiedId::parse(id)?;
        Ok(ResourceDef {
            id: id.to_string(),
            unit: DEFAULT_UNIT.into(),
            precision: 1,
            allow_debt: false,
            max_per_account: None,
            expiry_ticks: None,
            conserved: false,
            conserved_total: None,
        })
    }

    /// Inverse of [`ResourceDef::to_value`]. Absent optional fields take their defaults.
    pub fn from_value(v: &Value) -> Result<Self> {
        let mut d = ResourceDef::new(&req_str(v, "id")?)?;
        if let Some(u) = v.get("unit") {
            d.unit = u.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("resource unit must be a non-empty string"))?.to_string();
        }
        match v.get("precision") {
            None | Some(Value::Null) => {}
            Some(Value::Int(p)) if *p > 0 => d.precision = *p,
            _ => return Err(bad("resource precision must be a positive integer")),
        }
        match v.get("allow_debt") {
            None | Some(Value::Null) => {}
            Some(Value::Bool(b)) => d.allow_debt = *b,
            _ => return Err(bad("resource allow_debt must be a boolean")),
        }
        let opt_pos = |k: &str| match v.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Int(i)) if *i > 0 => Ok(Some(*i)),
            _ => Err(bad(&format!("resource {k} must be a positive integer or null"))),
        };
        d.max_per_account = opt_pos("max_per_account")?;
        d.expiry_ticks = opt_pos("expiry_ticks")?;
        match v.get("conserved") {
            None | Some(Value::Null) => {}
            Some(Value::Bool(b)) => d.conserved = *b,
            _ => return Err(bad("resource conserved must be a boolean")),
        }
        match v.get("conserved_total") {
            None | Some(Value::Null) => {}
            Some(Value::Int(t)) if *t >= 0 => d.conserved_total = Some(*t),
            _ => return Err(bad("resource conserved_total must be a non-negative integer or null")),
        }
        Ok(d)
    }

    pub fn to_value(&self) -> Value {
        let mut m = BTreeMap::new();
        m.insert("id".into(), self.id.as_str().into());
        m.insert("unit".into(), self.unit.as_str().into());
        m.insert("precision".into(), self.precision.into());
        m.insert("allow_debt".into(), self.allow_debt.into());
        m.insert("max_per_account".into(), self.max_per_account.map_or(Value::Null, Value::from));
        m.insert("expiry_ticks".into(), self.expiry_ticks.map_or(Value::Null, Value::from));
        if self.conserved {
            m.insert("conserved".into(), Value::Bool(true));
        }
        if let Some(t) = self.conserved_total {
            m.insert("conserved_total".into(), Value::Int(t));
        }
        Value::Map(m.into())
    }
}

/// Declarative action definition for autonomous candidate enumeration and scoring (spec 14.2-14.3).
#[derive(Clone, Debug)]
pub struct ActionDef {
    pub id: String,
    pub command: String,
    pub required_capabilities: Vec<String>,
    pub precondition: Option<Code>,
    /// Set when the content is compiled: the precondition and the parameters read nothing of the decision context
    /// but the actor and the tick, and the action selects no targets.
    pub reads_decision_slots_only: bool,
    /// Set when the content is compiled: any expression the action evaluates -- its precondition, parameters,
    /// effects, reservations, costs and outcomes -- draws from a random stream, so a failed attempt's counters
    /// are put back.
    pub draws: bool,
    pub goal_contribution: i64,
    pub expected_benefit: i64,
    pub preference: i64,
    pub resource_cost: i64,
    pub expected_risk: i64,
    pub time_cost: i64,
    pub parameters: BTreeMap<String, Code>,
    /// The action's own effects (spec 14.2, 15.2 steps 5-8): evaluated from the same state as the precondition
    /// and committed with the action's command in one transaction when an intent names the action.
    pub effects: Vec<Effect>,
    /// Spec 14.2 "Execution mode: immediate, scheduled, or external."
    pub execution_mode: ExecutionMode,
    /// Spec 15.4: a scheduled action's duration, the ticks it runs before it completes.
    pub duration_ticks: Option<i64>,
    /// Spec 14.2 "Reservation requirements": held from the start of a scheduled action (15.4) or checked at
    /// the execution of an immediate one.
    pub reservations: Vec<CostSpec>,
    /// Spec 14.2 "Resource and time costs": consumed when the action executes (immediately, or at the completion
    /// of a scheduled action); the time cost of a scheduled action is its duration.
    pub costs: Vec<CostSpec>,
    pub interruption_policy: InterruptionPolicy,
    /// Spec 14.2 "Cancellation, interruption, and failure effects".
    pub interruption_effects: Vec<Effect>,
    pub cancellation_effects: Vec<Effect>,
    pub failure_effects: Vec<Effect>,
    /// Spec 14.2 "Parameter types": each named parameter's type, checked at execution.
    pub parameter_types: BTreeMap<String, ParamType>,
    /// Spec 14.2 "Target selection rules", spec 14.4: the records whose ids become the bindings of one parameter.
    pub targets: Option<TargetSpec>,
    /// Spec 14.2 "Preconditions and permission requirements": the actor must hold authority for the action.
    pub requires_authority: bool,
    pub authority_scope: Option<String>,
    /// Spec 14.2 "Expected effects and outcome alternatives", 15.2 step 5: the first alternative whose condition
    /// holds supplies the effects and names the outcome; otherwise the action's effects with outcome "default".
    pub outcomes: Vec<OutcomeSpec>,
    /// Spec 15.3: "If an earlier intent removes the conditions for a later intent, reject or defer the later intent
    /// according to its action definition." A deferred intent is resolved again at the next tick.
    pub on_rival: RivalPolicy,
    pub raw: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RivalPolicy {
    Reject,
    Defer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionMode {
    Immediate,
    Scheduled,
    External,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptionPolicy {
    Cancel,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamType {
    Str,
    Int,
    Bool,
    Value,
}

impl ParamType {
    pub fn parse(s: &str) -> Result<ParamType> {
        match s {
            "string" => Ok(ParamType::Str),
            "integer" => Ok(ParamType::Int),
            "bool" => Ok(ParamType::Bool),
            "value" => Ok(ParamType::Value),
            other => Err(bad(&format!("a parameter type is string, integer, bool or value, not {other:?}"))),
        }
    }

    pub fn holds(&self, v: &Value) -> bool {
        match self {
            ParamType::Str => v.as_str().is_some(),
            ParamType::Int => v.as_int().is_some(),
            ParamType::Bool => v.as_bool().is_some(),
            ParamType::Value => !matches!(v, Value::Null),
        }
    }
}

/// A quantity of a resource of an account: the reservation or cost of an action (spec 14.2).
#[derive(Clone, Debug)]
pub struct CostSpec {
    pub account: Code,
    pub resource: String,
    pub quantity: Code,
}

/// Spec 14.2 target selection: the ids of the records of a readable collection whose fields match, in canonical
/// order, at most a number of them, bound to one parameter.
#[derive(Clone, Debug)]
pub struct TargetSpec {
    pub parameter: String,
    pub collection: String,
    pub r#where: BTreeMap<nexus::Text, Value>,
    pub limit: usize,
}

#[derive(Clone, Debug)]
pub struct OutcomeSpec {
    pub name: String,
    pub when: Option<Code>,
    pub effects: Vec<Effect>,
}

/// Every key an action definition may carry (spec 14.2); any other is refused.
pub const ACTION_KEYS: &[&str] = &[
    "id", "command", "required_capabilities", "precondition", "goal_contribution", "expected_benefit", "preference",
    "resource_cost", "expected_risk", "time_cost", "parameters", "effects", "execution_mode", "duration_ticks",
    "reservations", "costs", "interruption_policy", "interruption_effects", "cancellation_effects", "failure_effects",
    "parameter_types", "targets", "requires_authority", "authority_scope", "outcomes", "on_rival",
];

fn parse_costs(v: &Value, key: &str) -> Result<Vec<CostSpec>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::List(l)) => l
            .iter()
            .map(|c| {
                for k in c.as_map().ok_or_else(|| bad(&format!("{key} entries are objects of account, resource and quantity")))?.keys() {
                    if !matches!(k.as_str(), "account" | "resource" | "quantity") {
                        return Err(bad(&format!("{key} entries carry account, resource and quantity, not {k:?}")));
                    }
                }
                Ok(CostSpec { account: Code::parse(c.get("account").ok_or_else(|| bad(&format!("{key} entries name an account")))?)?, resource: req_str(c, "resource")?, quantity: Code::parse(c.get("quantity").ok_or_else(|| bad(&format!("{key} entries name a quantity")))?)? })
            })
            .collect(),
        Some(_) => Err(bad(&format!("{key} must be a list"))),
    }
}

fn parse_effects_field(v: &Value, key: &str) -> Result<Vec<Effect>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(l) => parse_effects(l.as_list().ok_or_else(|| bad(&format!("action {key} must be a list")))?),
    }
}

impl ActionDef {
    pub fn parse(v: &Value) -> Result<ActionDef> {
        let object = v.as_map().ok_or_else(|| bad("an action definition must be an object"))?;
        if let Some(k) = object.keys().find(|k| !ACTION_KEYS.contains(&k.as_str())) {
            return Err(bad(&format!("unknown action definition field {k:?}")));
        }
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let command = req_str(v, "command")?;
        if command != EMIT && !COMMAND_TYPES.contains(&command.as_str()) {
            return Err(bad(&format!("unknown action command {command:?}")));
        }
        let required_capabilities = match v.get("required_capabilities") {
            None => Vec::new(),
            Some(Value::List(l)) => l
                .iter()
                .map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad("required_capabilities must hold strings")))
                .collect::<Result<_>>()?,
            _ => return Err(bad("required_capabilities must be a list")),
        };
        let precondition = v.get("precondition").map(Code::parse).transpose()?;
        // The score terms are integers (spec 14.3); a term of another type is a defect of the content.
        let term = |k: &str| -> Result<i64> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(0),
                Some(Value::Int(n)) => Ok(*n),
                Some(_) => Err(bad(&format!("action {k} must be an integer"))),
            }
        };
        let mut parameters = BTreeMap::new();
        if let Some(p) = v.get("parameters") {
            for (k, x) in p.as_map().ok_or_else(|| bad("action parameters must be an object"))? {
                parameters.insert(k.to_string(), Code::parse(x)?);
            }
        }
        let execution_mode = match v.get("execution_mode") {
            None | Some(Value::Null) => ExecutionMode::Immediate,
            Some(Value::Str(m)) if m == "immediate" => ExecutionMode::Immediate,
            Some(Value::Str(m)) if m == "scheduled" => ExecutionMode::Scheduled,
            Some(Value::Str(m)) if m == "external" => ExecutionMode::External,
            Some(_) => return Err(bad("execution_mode is immediate, scheduled or external")),
        };
        let duration_ticks = match (v.get("duration_ticks"), execution_mode) {
            (None, ExecutionMode::Scheduled) | (Some(Value::Null), ExecutionMode::Scheduled) => return Err(bad("a scheduled action names its duration_ticks")),
            (None, _) | (Some(Value::Null), _) => None,
            (Some(Value::Int(n)), _) if *n > 0 => Some(*n),
            (Some(_), _) => return Err(bad("duration_ticks must be a positive integer")),
        };
        let interruption_policy = match v.get("interruption_policy") {
            None | Some(Value::Null) => InterruptionPolicy::Cancel,
            Some(Value::Str(p)) if p == "cancel" => InterruptionPolicy::Cancel,
            Some(Value::Str(p)) if p == "complete" => InterruptionPolicy::Complete,
            Some(_) => return Err(bad("interruption_policy is cancel or complete")),
        };
        let mut parameter_types = BTreeMap::new();
        if let Some(t) = v.get("parameter_types") {
            for (k, x) in t.as_map().ok_or_else(|| bad("parameter_types must be an object of parameter: type"))? {
                parameter_types.insert(k.to_string(), ParamType::parse(x.as_str().ok_or_else(|| bad("a parameter type is a string"))?)?);
            }
        }
        let targets = match v.get("targets") {
            None | Some(Value::Null) => None,
            Some(t) => {
                for k in t.as_map().ok_or_else(|| bad("targets must be an object"))?.keys() {
                    if !matches!(k.as_str(), "parameter" | "collection" | "where" | "limit") {
                        return Err(bad(&format!("targets carries parameter, collection, where and limit, not {k:?}")));
                    }
                }
                let collection = collection_name(t, "targets")?;
                let r#where = t.get("where").and_then(Value::as_map).cloned().unwrap_or_default();
                let limit = match t.get("limit") {
                    None => 1,
                    Some(Value::Int(n)) if *n > 0 && *n <= MAX_QUERY_LIMIT => *n as usize,
                    Some(_) => return Err(bad("targets.limit must be a positive integer")),
                };
                Some(TargetSpec { parameter: req_str(t, "parameter")?, collection, r#where, limit })
            }
        };
        let requires_authority = v.get("requires_authority").and_then(Value::as_bool).unwrap_or(false);
        let authority_scope = v.get("authority_scope").and_then(Value::as_str).map(str::to_string);
        let mut outcomes = Vec::new();
        if let Some(list) = v.get("outcomes") {
            for o in list.as_list().ok_or_else(|| bad("outcomes must be a list"))? {
                for k in o.as_map().ok_or_else(|| bad("an outcome alternative is an object"))?.keys() {
                    if !matches!(k.as_str(), "name" | "when" | "effects") {
                        return Err(bad(&format!("an outcome alternative carries name, when and effects, not {k:?}")));
                    }
                }
                let name = req_str(o, "name")?;
                if name.is_empty() {
                    return Err(bad("an outcome alternative names itself"));
                }
                outcomes.push(OutcomeSpec { name, when: o.get("when").map(Code::parse).transpose()?, effects: parse_effects_field(o, "effects")? });
            }
        }
        let on_rival = match v.get("on_rival") {
            None | Some(Value::Null) => RivalPolicy::Reject,
            Some(Value::Str(p)) if p == "reject" => RivalPolicy::Reject,
            Some(Value::Str(p)) if p == "defer" => RivalPolicy::Defer,
            Some(_) => return Err(bad("on_rival is reject or defer")),
        };
        Ok(ActionDef {
            id,
            command,
            required_capabilities,
            precondition,
            goal_contribution: term("goal_contribution")?,
            expected_benefit: term("expected_benefit")?,
            preference: term("preference")?,
            resource_cost: term("resource_cost")?,
            expected_risk: term("expected_risk")?,
            time_cost: term("time_cost")?,
            parameters,
            effects: parse_effects_field(v, "effects")?,
            reads_decision_slots_only: false,
            draws: false,
            execution_mode,
            duration_ticks,
            reservations: parse_costs(v, "reservations")?,
            costs: parse_costs(v, "costs")?,
            interruption_policy,
            interruption_effects: parse_effects_field(v, "interruption_effects")?,
            cancellation_effects: parse_effects_field(v, "cancellation_effects")?,
            failure_effects: parse_effects_field(v, "failure_effects")?,
            parameter_types,
            targets,
            requires_authority,
            authority_scope,
            outcomes,
            on_rival,
            raw: v.clone(),
        })
    }
    pub fn score(&self) -> i64 {
        self.goal_contribution + self.expected_benefit + self.preference - self.resource_cost - self.expected_risk - self.time_cost
    }
}

/// A value derived from committed state (spec 9 phase 9, 25): evaluated at the end of every tick, in definition
/// order, and kept in the `projections` record collection as `{value, tick}`. A later projection may read an
/// earlier one. Rules and conditions read the value as of the last completed tick.
#[derive(Clone, Debug)]
pub struct ProjectionDef {
    pub id: String,
    pub expr: Code,
    pub raw: Value,
}

/// A condition evaluated at the end of every tick (spec 9 phase 9), after the projections. When it becomes true the
/// world emits `world.condition_met`, and `world.condition_cleared` when it stops being true. A `terminal` condition
/// marks the world as ended while it holds; the host decides what ending means. Its state is kept in the
/// `conditions` record collection.
#[derive(Clone, Debug)]
pub struct ConditionDef {
    pub id: String,
    pub when: Code,
    pub terminal: bool,
    pub raw: Value,
}

fn parse_projection(v: &Value) -> Result<ProjectionDef> {
    let id = req_str(v, "id")?;
    QualifiedId::parse(&id)?;
    let expr = Code::parse(v.get("expr").ok_or_else(|| bad("a projection needs expr"))?)?;
    Ok(ProjectionDef { id, expr, raw: v.clone() })
}

fn parse_condition(v: &Value) -> Result<ConditionDef> {
    let id = req_str(v, "id")?;
    QualifiedId::parse(&id)?;
    let when = Code::parse(v.get("when").ok_or_else(|| bad("a condition needs when"))?)?;
    let terminal = match v.get("terminal") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad("condition terminal must be a boolean")),
    };
    Ok(ConditionDef { id, when, terminal, raw: v.clone() })
}

/// The kind an entity type declares one of its attributes to hold (authoring's `string`, `int`, `bool`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrKind {
    Str,
    Int,
    Bool,
}

/// A declared entity type (spec 24.1: content packs may define entity types): its attributes, in declaration
/// order, each with the kind the authoring declared. The population of a type shares one column of cells per
/// declared attribute, indexed by the entity's row (crate::state); an attribute the type does not declare stays
/// on the entity's own pairs, as it always was. A value is not refused for disagreeing with the declared kind:
/// the type is an authoring contract, the engine stores what it is given.
#[derive(Clone, Debug)]
pub struct EntityTypeDef {
    pub id: String,
    pub attributes: Vec<(String, AttrKind)>,
    pub raw: Value,
}

impl EntityTypeDef {
    pub fn parse(v: &Value) -> Result<EntityTypeDef> {
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        only(v, "entity type", &["id", "attributes"])?;
        let mut attributes = Vec::new();
        for a in v.get("attributes").and_then(Value::as_list).unwrap_or(&[]) {
            let key = req_str(a, "key")?;
            only(a, "attribute", &["key", "type"])?;
            let kind = match req_str(a, "type")?.as_str() {
                "string" => AttrKind::Str,
                "int" => AttrKind::Int,
                "bool" => AttrKind::Bool,
                other => return Err(bad(&format!("attribute {key} of {id} is a string, int or bool, not {other:?}"))),
            };
            if attributes.iter().any(|(k, _)| k == &key) {
                return Err(bad(&format!("entity type {id} declares attribute {key} twice")));
            }
            attributes.push((key, kind));
        }
        Ok(EntityTypeDef { id, attributes, raw: v.clone() })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Content {
    pub resources: BTreeSet<String>,
    pub resource_defs: BTreeMap<String, ResourceDef>,
    /// The declared entity types, in id order. Each is shared, as the rule and action definitions are.
    pub entity_types: Vec<std::sync::Arc<EntityTypeDef>>,
    /// The rule definitions, in (priority, id) order. Each is shared: a world that fires a rule holds the
    /// definition while it writes the state, without copying it.
    pub rules: Vec<std::sync::Arc<Rule>>,
    /// The action definitions, in id order. Each is shared: a world that resolves an intent holds the definition
    /// while it writes the state, without copying it.
    pub actions: Vec<std::sync::Arc<ActionDef>>,
    pub projections: Vec<ProjectionDef>,
    pub conditions: Vec<ConditionDef>,
    /// How phase 7 orders intents of equal priority and due tick (spec 15.3). `false` (stable): by actor id. `true`
    /// (rotating): by a hash of the world seed, the tick and the actor, so no actor is always first; still
    /// deterministic and replayable.
    pub rotating_intent_order: bool,
    /// Event types only those present see (visibility from presence). An event of one of these types, or any
    /// event emitted with visibility `witnessed`, is committed with the list of its witnesses.
    pub witnessed_events: BTreeSet<String>,
    /// Report templates: how a committed event reads as news (spec 25 structured reports).
    pub reports: Vec<ReportDef>,
    /// Addendum 01 E3.2: what collections may exist, what they hold and how they may change (`crate::general`).
    pub collection_defs: Vec<crate::general::CollectionDefinition>,
    /// Addendum 01 E7.1-E7.2: procedures, their steps and the operations each step permits.
    pub procedures: Vec<crate::general::ProcedureDefinition>,
    /// Addendum 01 E6, ED-A015: stabilization rules, in (group, id) order. Each is shared, as the rule and
    /// action definitions are: a stabilization run holds the definition while it writes the state.
    pub stabilization: Vec<std::sync::Arc<crate::general::StabilizationRule>>,
    /// Addendum 01 E6: conditions that hold at every commitment boundary.
    pub invariants: Vec<crate::general::InvariantDef>,
}

/// A report template. An event of `event_type` whose payload matches `where_fields` yields a report with the
/// template's severity, title and body. In the title and body, `{name}` is a payload field, and `{actor}`,
/// `{subject}`, `{place}` and `{tick}` are the event's own.
#[derive(Clone, Debug)]
pub struct ReportDef {
    pub id: String,
    pub event_type: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub where_fields: BTreeMap<nexus::Text, Value>,
    pub raw: Value,
}

impl ReportDef {
    pub fn parse(v: &Value) -> Result<ReportDef> {
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let severity = if text("severity").is_empty() { "info".to_string() } else { text("severity") };
        if !matches!(severity.as_str(), "info" | "notice" | "warning" | "critical") {
            return Err(bad(&format!("report {id}: severity is info, notice, warning or critical, not {severity:?}")));
        }
        if text("title").is_empty() {
            return Err(bad(&format!("report {id} needs a title")));
        }
        let where_fields = match v.get("where") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(Value::Map(m)) => m.clone().into_inner(),
            Some(_) => return Err(bad(&format!("report {id}: where must be an object of field to value"))),
        };
        Ok(ReportDef { event_type: req_str(v, "event_type")?, severity, title: text("title"), body: text("body"), where_fields, raw: v.clone(), id })
    }
}

impl Content {
    pub fn new() -> Content {
        Content::default()
    }

    /// The action definition \`id\` names, found by halving the list, which is in id order: not by asking every
    /// definition. \`None\` when no action of that id is declared.
    pub fn action(&self, id: &str) -> Option<&std::sync::Arc<ActionDef>> {
        let at = self.actions.partition_point(|a| a.id.as_str() < id);
        self.actions.get(at).filter(|a| a.id == id)
    }

    pub fn add_resource(&mut self, id: &str) -> Result<()> {
        QualifiedId::parse(id)?;
        self.resources.insert(id.to_string());
        Ok(())
    }

    pub fn add_resource_def(&mut self, def: ResourceDef) -> Result<()> {
        QualifiedId::parse(&def.id)?;
        self.resources.insert(def.id.clone());
        self.resource_defs.insert(def.id.clone(), def);
        Ok(())
    }

    /// Validates and registers a declarative action definition (spec 14.2).
    pub fn add_action(&mut self, def: &Value) -> Result<()> {
        let a = ActionDef::parse(def)?;
        if self.actions.iter().any(|x| x.id == a.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate action {}", a.id)));
        }
        self.actions.push(std::sync::Arc::new(a));
        self.actions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a derived value, evaluated after any registered before it.
    pub fn add_projection(&mut self, def: &Value) -> Result<()> {
        let p = parse_projection(def)?;
        if self.projections.iter().any(|x| x.id == p.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate projection {}", p.id)));
        }
        self.projections.push(p);
        Ok(())
    }

    /// Validates and registers an end-of-tick condition.
    pub fn add_condition(&mut self, def: &Value) -> Result<()> {
        let c = parse_condition(def)?;
        if self.conditions.iter().any(|x| x.id == c.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate condition {}", c.id)));
        }
        self.conditions.push(c);
        Ok(())
    }

    /// Validates and registers a report template.
    pub fn add_report(&mut self, def: &Value) -> Result<()> {
        let r = ReportDef::parse(def)?;
        if self.reports.iter().any(|x| x.id == r.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate report {}", r.id)));
        }
        self.reports.push(r);
        Ok(())
    }

    /// Validates and registers a collection definition (Addendum 01 E3.2).
    pub fn add_collection_def(&mut self, def: &Value) -> Result<()> {
        let d = crate::general::CollectionDefinition::parse(def)?;
        if self.collection_defs.iter().any(|x| x.id == d.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate collection definition {}", d.id)));
        }
        self.collection_defs.push(d);
        self.collection_defs.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a procedure definition (Addendum 01 E7.2). What its steps permit is checked against
    /// the actions, commands and resources by [`crate::general::validate`] when the content is loaded whole.
    pub fn add_procedure(&mut self, def: &Value) -> Result<()> {
        let d = crate::general::ProcedureDefinition::parse(def)?;
        if self.procedures.iter().any(|x| x.id == d.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate procedure {}", d.id)));
        }
        self.procedures.push(d);
        self.procedures.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a stabilization rule (Addendum 01 E6, ED-A015).
    pub fn add_stabilization(&mut self, def: &Value) -> Result<()> {
        let r = crate::general::StabilizationRule::parse(def)?;
        if self.stabilization.iter().any(|x| x.id == r.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate stabilization rule {}", r.id)));
        }
        self.stabilization.push(std::sync::Arc::new(r));
        self.stabilization.sort_by(|a, b| (a.group, &a.id).cmp(&(b.group, &b.id)));
        Ok(())
    }

    /// Validates and registers a content invariant (Addendum 01 E6).
    pub fn add_invariant(&mut self, def: &Value) -> Result<()> {
        let i = crate::general::InvariantDef::parse(def)?;
        if self.invariants.iter().any(|x| x.id == i.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate invariant {}", i.id)));
        }
        self.invariants.push(i);
        self.invariants.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a declared entity type: the columns the population of the type shares. Rejects
    /// duplicate ids and duplicate attribute keys.
    pub fn add_entity_type(&mut self, def: &Value) -> Result<()> {
        let t = EntityTypeDef::parse(def)?;
        if self.entity_types.iter().any(|x| x.id == t.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate entity type {}", t.id)));
        }
        self.entity_types.push(std::sync::Arc::new(t));
        self.entity_types.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a rule definition. Rejects duplicates and unknown effect types.
    pub fn add_rule(&mut self, def: &Value) -> Result<()> {
        let r = Rule::parse(def)?;
        if self.rules.iter().any(|x| x.id == r.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate rule {}", r.id)));
        }
        self.rules.push(std::sync::Arc::new(r));
        self.rules.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
        Ok(())
    }

    /// Builds content from the form produced by [`Content::manifest`] (`resources`, `resource_defs`, `rules`,
    /// `actions`). Every definition passes the same validation as the incremental `add_*` calls.
    pub fn from_manifest(v: &Value) -> Result<Content> {
        let m = v.as_map().ok_or_else(|| bad("content must be an object"))?;
        for k in m.keys() {
            if !matches!(k.as_str(), "resources" | "resource_defs" | "entity_types" | "rules" | "actions" | "projections" | "conditions" | "intent_order" | "witnessed_events" | "reports" | "collections" | "procedures" | "stabilization" | "invariants") {
                return Err(bad(&format!("unknown content section {k:?}")));
            }
        }
        let list = |k: &str| match m.get(k) {
            None => Ok(&[][..]),
            Some(Value::List(l)) => Ok(&l[..]),
            _ => Err(bad(&format!("content {k} must be a list"))),
        };
        let mut c = Content::new();
        for r in list("resources")? {
            c.add_resource(r.as_str().ok_or_else(|| bad("resources must hold identifier strings"))?)?;
        }
        for d in list("resource_defs")? {
            c.add_resource_def(ResourceDef::from_value(d)?)?;
        }
        for r in list("rules")? {
            c.add_rule(r)?;
        }
        for a in list("actions")? {
            c.add_action(a)?;
        }
        for p in list("projections")? {
            c.add_projection(p)?;
        }
        for x in list("conditions")? {
            c.add_condition(x)?;
        }
        c.rotating_intent_order = match m.get("intent_order") {
            None => false,
            Some(Value::Str(o)) if o == "stable" => false,
            Some(Value::Str(o)) if o == "rotating" => true,
            Some(_) => return Err(bad("intent_order must be stable or rotating")),
        };
        for r in list("reports")? {
            c.add_report(r)?;
        }
        for t in list("witnessed_events")? {
            c.witnessed_events.insert(t.as_str().filter(|t| !t.is_empty()).ok_or_else(|| bad("witnessed_events must hold event type names"))?.to_string());
        }
        // Addendum 01's declarative sections: each is optional, and content without them loads as before.
        for d in list("entity_types")? {
            c.add_entity_type(d)?;
        }
        for d in list("collections")? {
            c.add_collection_def(d)?;
        }
        for d in list("procedures")? {
            c.add_procedure(d)?;
        }
        for d in list("stabilization")? {
            c.add_stabilization(d)?;
        }
        for d in list("invariants")? {
            c.add_invariant(d)?;
        }
        crate::general::validate(&c)?;
        Ok(c)
    }

    pub fn manifest(&self) -> Value {
        let mut rules: Vec<(&String, &Value)> = self.rules.iter().map(|r| (&r.id, &r.raw)).collect();
        rules.sort();
        let mut m = BTreeMap::new();
        m.insert("resources".into(), Value::List(self.resources.iter().map(|r| r.as_str().into()).collect()));
        // Left out when empty, so content written before the section existed keeps its hash.
        if !self.entity_types.is_empty() {
            m.insert("entity_types".into(), Value::List(self.entity_types.iter().map(|d| d.raw.clone()).collect()));
        }
        m.insert("rules".into(), Value::List(rules.into_iter().map(|(_, v)| v.clone()).collect()));
        if !self.resource_defs.is_empty() {
            m.insert(
                "resource_defs".into(),
                Value::List(self.resource_defs.values().map(ResourceDef::to_value).collect()),
            );
        }
        if !self.actions.is_empty() {
            m.insert("actions".into(), Value::List(self.actions.iter().map(|a| a.raw.clone()).collect()));
        }
        if !self.projections.is_empty() {
            m.insert("projections".into(), Value::List(self.projections.iter().map(|p| p.raw.clone()).collect()));
        }
        if !self.conditions.is_empty() {
            m.insert("conditions".into(), Value::List(self.conditions.iter().map(|c| c.raw.clone()).collect()));
        }
        if self.rotating_intent_order {
            m.insert("intent_order".into(), "rotating".into());
        }
        if !self.reports.is_empty() {
            m.insert("reports".into(), Value::List(self.reports.iter().map(|r| r.raw.clone()).collect()));
        }
        if !self.witnessed_events.is_empty() {
            m.insert("witnessed_events".into(), Value::List(self.witnessed_events.iter().map(|t| t.as_str().into()).collect()));
        }
        // Left out when empty, so content written before the sections existed keeps its hash.
        let raws = |l: Vec<&Value>| Value::List(l.into_iter().cloned().collect());
        if !self.collection_defs.is_empty() {
            m.insert("collections".into(), raws(self.collection_defs.iter().map(|d| &d.raw).collect()));
        }
        if !self.procedures.is_empty() {
            m.insert("procedures".into(), raws(self.procedures.iter().map(|d| &d.raw).collect()));
        }
        if !self.stabilization.is_empty() {
            m.insert("stabilization".into(), raws(self.stabilization.iter().map(|d| &d.raw).collect()));
        }
        if !self.invariants.is_empty() {
            m.insert("invariants".into(), raws(self.invariants.iter().map(|d| &d.raw).collect()));
        }
        Value::Map(m.into())
    }

    pub fn manifest_hash(&self) -> String {
        json::hash(&self.manifest())
    }
}

/// Something of the content that holds expressions: compiled when the content is loaded into a world.
pub trait Compile {
    fn compile(&mut self, labels: &Labels);
}

impl Compile for Code {
    fn compile(&mut self, labels: &Labels) {
        Code::compile(self, labels)
    }
}

impl<T: Compile> Compile for Option<T> {
    fn compile(&mut self, labels: &Labels) {
        self.iter_mut().for_each(|x| x.compile(labels));
    }
}

impl<T: Compile + Clone> Compile for std::sync::Arc<T> {
    fn compile(&mut self, labels: &Labels) {
        std::sync::Arc::make_mut(self).compile(labels);
    }
}

impl<T: Compile> Compile for Vec<T> {
    fn compile(&mut self, labels: &Labels) {
        self.iter_mut().for_each(|x| x.compile(labels));
    }
}

impl<K: Ord, T: Compile> Compile for BTreeMap<K, T> {
    fn compile(&mut self, labels: &Labels) {
        self.values_mut().for_each(|x| x.compile(labels));
    }
}

/// The attributes a stabilization condition reads of its binding entity, when nothing else it reads can change
/// between rounds without a write the watcher sees: literals and the binding's own fields are constant, the
/// binding entity's attributes are watched, and calls and maps over those stay watchable. Anything else -- a
/// tick, a draw, another entity, a record, a belief, a balance, a dimension, a derived value, a query -- makes
/// the whole rule the safe fallback that evaluates every subject each round.
fn stabilization_watches(expr: &Expr) -> Option<Vec<String>> {
    fn watches(expr: &Expr, out: &mut Vec<String>) -> bool {
        match expr {
            Expr::Lit(_) => true,
            Expr::EventField(p) => !matches!(p.first().map(String::as_str), Some("$tick" | "tick")),
            Expr::Attr(entity, key) => match entity.as_ref() {
                Expr::EventField(p) if p.len() == 1 && p[0] == "entity" => {
                    out.push(key.clone());
                    true
                }
                _ => false,
            },
            Expr::Call(_, args) => args.iter().all(|a| watches(a, out)),
            Expr::MapOf(m) => m.values().all(|a| watches(a, out)),
            _ => false,
        }
    }
    let mut out = Vec::new();
    watches(expr, &mut out).then_some(out)
}

impl Compile for Effect {
    fn compile(&mut self, labels: &Labels) {
        self.args.compile(labels);
    }
}

impl Compile for CostSpec {
    fn compile(&mut self, labels: &Labels) {
        self.account.compile(labels);
        self.quantity.compile(labels);
    }
}

impl Compile for OutcomeSpec {
    fn compile(&mut self, labels: &Labels) {
        self.when.compile(labels);
        self.effects.compile(labels);
    }
}

impl Compile for Rule {
    fn compile(&mut self, labels: &Labels) {
        self.condition.compile(labels);
        self.effects.compile(labels);
        self.draws = self.effects.iter().any(|f| f.args.values().any(|c| c.expr().draws()));
    }
}

impl Compile for ActionDef {
    fn compile(&mut self, labels: &Labels) {
        // The decision phase gives the actor and the tick as slots. An action that reads nothing else of its
        // context, and selects no targets, is decided without an event being built to carry them.
        let slots = ["actor_id", "tick"];
        self.reads_decision_slots_only = self.targets.is_none() && self.precondition.iter().chain(self.parameters.values()).all(|c| c.reads_only(&slots));
        let effects_draw = |es: &[Effect]| es.iter().any(|f| f.args.values().any(|c| c.expr().draws()));
        self.draws = self.precondition.iter().chain(self.parameters.values()).any(|c| c.expr().draws())
            || effects_draw(&self.effects)
            || effects_draw(&self.interruption_effects)
            || effects_draw(&self.cancellation_effects)
            || effects_draw(&self.failure_effects)
            || self.outcomes.iter().any(|o| o.when.as_ref().is_some_and(|c| c.expr().draws()) || effects_draw(&o.effects))
            || self.reservations.iter().any(|c| c.account.expr().draws() || c.quantity.expr().draws())
            || self.costs.iter().any(|c| c.account.expr().draws() || c.quantity.expr().draws());
        self.precondition.compile(labels);
        self.parameters.compile(labels);
        self.effects.compile(labels);
        self.reservations.compile(labels);
        self.costs.compile(labels);
        self.outcomes.compile(labels);
        self.interruption_effects.compile(labels);
        self.cancellation_effects.compile(labels);
        self.failure_effects.compile(labels);
    }
}

impl Content {
    /// Compiles every condition and every effect argument of the content for a world whose names are numbered in
    /// `labels` (crate::compiled): what a world does once, when the content is loaded into it.
    pub fn compile(&mut self, labels: &Labels) {
        self.rules.compile(labels);
        self.actions.compile(labels);
        self.projections.iter_mut().for_each(|p| p.expr.compile(labels));
        self.conditions.iter_mut().for_each(|c| c.when.compile(labels));
        for step in self.procedures.iter_mut().flat_map(|p| p.steps.iter_mut()) {
            step.operations.iter_mut().for_each(|o| o.resume_condition.compile(labels));
        }
        for rule in &mut self.stabilization {
            let rule = std::sync::Arc::make_mut(rule);
            // A declared entity type's columns, by name: the rule's condition compiles with them, so an attribute
            // read of its binding entity whose key the type declares is a direct column read (crate::compiled).
            let slots: Vec<(String, usize)> = self
                .entity_types
                .iter()
                .find(|t| t.id == rule.entity_type)
                .map(|t| t.attributes.iter().enumerate().map(|(col, (k, _))| (k.clone(), col)).collect())
                .unwrap_or_default();
            if slots.is_empty() {
                rule.condition.compile(labels);
            } else {
                rule.condition.compile_stabilization(labels, &slots);
            }
            rule.effects.compile(labels);
            rule.watches = stabilization_watches(rule.condition.expr());
        }
        self.invariants.iter_mut().for_each(|i| i.condition.compile(labels));
    }
}
