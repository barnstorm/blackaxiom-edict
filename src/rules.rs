//! Content: resource definitions and rules with typed expression trees.

use crate::ops::{Op, COMMAND_TYPES, EMIT};
use crate::state::{bad, State};
use nexus::message::req_str;
use nexus::{json, ErrorCode, Event, NexusError, QualifiedId, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Typed expression. No source text is ever evaluated.
///
/// JSON forms: scalars and lists are literals; `{"lit": v}`; `{"event_field": "a.b"}`;
/// `{"attr": {"entity": e, "key": "k"}}`; `{"balance": {"account": e, "resource": "r"}}`;
/// `{"rand": {"stream": "s", "bound": 10}}`; `{"map": {"k": e}}`;
/// `{"op": "lt", "args": [e, ...]}`.
/// `event_field` reads payload keys; event metadata uses `$type`, `$tick`, `$event_id`, `$actor_id`, `$subjects`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Lit(Value),
    EventField(Vec<String>),
    Attr(Box<Expr>, String),
    Balance(Box<Expr>, String),
    Rand(String, i64),
    MapOf(BTreeMap<String, Expr>),
    Call(String, Vec<Expr>),
}

pub const OPS: [&str; 13] = ["and", "or", "not", "eq", "ne", "lt", "le", "gt", "ge", "add", "sub", "mul", "div"];

impl Expr {
    pub fn parse(v: &Value) -> Result<Expr> {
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
            let args = args.iter().map(Expr::parse).collect::<Result<Vec<_>>>()?;
            let arity_ok = match op {
                "not" => args.len() == 1,
                "and" | "or" => !args.is_empty(),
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
            "attr" => Ok(Expr::Attr(Box::new(Expr::parse(x.get("entity").ok_or_else(|| bad("attr.entity"))?)?), req_str(x, "key")?)),
            "balance" => Ok(Expr::Balance(
                Box::new(Expr::parse(x.get("account").ok_or_else(|| bad("balance.account"))?)?),
                req_str(x, "resource")?,
            )),
            "rand" => match x.get("bound") {
                Some(Value::Int(b)) if *b > 0 => Ok(Expr::Rand(req_str(x, "stream")?, *b)),
                _ => Err(bad("rand.bound must be a positive integer")),
            },
            "map" => {
                let inner = x.as_map().ok_or_else(|| bad("map must be an object"))?;
                Ok(Expr::MapOf(inner.iter().map(|(k, v)| Ok((k.clone(), Expr::parse(v)?))).collect::<Result<_>>()?))
            }
            other => Err(bad(&format!("unknown expression form {other:?}"))),
        }
    }

    pub fn eval(&self, st: &mut State, ev: Option<&Event>) -> Result<Value> {
        match self {
            Expr::Lit(v) => Ok(v.clone()),
            Expr::EventField(path) => {
                let ev = ev.ok_or_else(|| precondition("event_field outside an event context"))?;
                let head: Value = match path[0].as_str() {
                    "$type" => ev.event_type.as_str().into(),
                    "$tick" => ev.tick.into(),
                    "$event_id" => ev.event_id.as_str().into(),
                    "$actor_id" => ev.actor_id.as_deref().map_or(Value::Null, Value::from),
                    "$subjects" => Value::List(ev.subject_ids.iter().map(|s| s.as_str().into()).collect()),
                    k => ev.payload.get(k).cloned().unwrap_or(Value::Unknown),
                };
                let mut cur = head;
                for seg in &path[1..] {
                    cur = cur.get(seg).cloned().unwrap_or(Value::Unknown);
                }
                Ok(cur)
            }
            Expr::Attr(e, key) => {
                let id = string(e.eval(st, ev)?)?;
                let ent = st.entities.get(&id).ok_or_else(|| crate::state::unknown(&id))?;
                Ok(ent.attrs.get(key).cloned().unwrap_or(Value::Unknown))
            }
            Expr::Balance(e, res) => {
                let id = string(e.eval(st, ev)?)?;
                let a = st.accounts.get(&id).ok_or_else(|| crate::state::unknown(&id))?;
                Ok(Value::Int(a.balance(res)))
            }
            Expr::Rand(stream, bound) => Ok(Value::Int(st.stream(stream).below(*bound as u64) as i64)),
            Expr::MapOf(m) => {
                let mut out = BTreeMap::new();
                for (k, e) in m {
                    out.insert(k.clone(), e.eval(st, ev)?);
                }
                Ok(Value::Map(out))
            }
            Expr::Call(op, args) => call(op, args, st, ev),
        }
    }
}

fn precondition(m: &str) -> NexusError {
    NexusError::new(ErrorCode::PreconditionFailed, m)
}

fn string(v: Value) -> Result<String> {
    match v {
        Value::Str(s) => Ok(s),
        _ => Err(precondition("expected a string")),
    }
}

fn int(v: Value) -> Result<i64> {
    v.as_int().ok_or_else(|| precondition("expected an integer"))
}

fn boolean(v: Value) -> Result<bool> {
    v.as_bool().ok_or_else(|| precondition("expected a boolean"))
}

fn call(op: &str, args: &[Expr], st: &mut State, ev: Option<&Event>) -> Result<Value> {
    match op {
        "and" => {
            for a in args {
                if !boolean(a.eval(st, ev)?)? {
                    return Ok(false.into());
                }
            }
            Ok(true.into())
        }
        "or" => {
            for a in args {
                if boolean(a.eval(st, ev)?)? {
                    return Ok(true.into());
                }
            }
            Ok(false.into())
        }
        "not" => Ok((!boolean(args[0].eval(st, ev)?)?).into()),
        _ => {
            let a = args[0].eval(st, ev)?;
            let b = args[1].eval(st, ev)?;
            match op {
                "eq" => Ok((a == b).into()),
                "ne" => Ok((a != b).into()),
                _ => {
                    let (x, y) = (int(a)?, int(b)?);
                    let overflow = || precondition("arithmetic overflow");
                    Ok(match op {
                        "lt" => (x < y).into(),
                        "le" => (x <= y).into(),
                        "gt" => (x > y).into(),
                        "ge" => (x >= y).into(),
                        "add" => x.checked_add(y).ok_or_else(overflow)?.into(),
                        "sub" => x.checked_sub(y).ok_or_else(overflow)?.into(),
                        "mul" => x.checked_mul(y).ok_or_else(overflow)?.into(),
                        "div" => {
                            if y == 0 {
                                return Err(precondition("division by zero"));
                            }
                            x.checked_div(y).ok_or_else(overflow)?.into()
                        }
                        _ => unreachable!("operator validated at parse"),
                    })
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub op_type: String,
    pub args: BTreeMap<String, Expr>,
}

impl Effect {
    /// Evaluates arguments and builds the operation, using the same schema as commands.
    pub fn instantiate(&self, st: &mut State, ev: &Event) -> Result<Op> {
        let mut params = BTreeMap::new();
        for (k, e) in &self.args {
            params.insert(k.clone(), e.eval(st, Some(ev))?);
        }
        Op::parse(&self.op_type, &Value::Map(params))
    }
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
    pub condition: Option<Expr>,
    pub effects: Vec<Effect>,
    pub max_per_tick: Option<i64>,
    pub cooldown: Option<nexus::Tick>,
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
                    (s.clone(), RuleTrigger::Event(s.clone()))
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
        let condition = v.get("condition").map(Expr::parse).transpose()?;
        let mut effects = Vec::new();
        for e in v.get("effects").and_then(Value::as_list).ok_or_else(|| bad("effects must be a list"))? {
            let t = req_str(e, "type")?;
            if t != EMIT && !COMMAND_TYPES.contains(&t.as_str()) {
                return Err(bad(&format!("unknown effect type {t:?}")));
            }
            let mut args = BTreeMap::new();
            if let Some(a) = e.get("args") {
                for (k, x) in a.as_map().ok_or_else(|| bad("args must be an object"))? {
                    args.insert(k.clone(), Expr::parse(x)?);
                }
            }
            effects.push(Effect { op_type: t, args });
        }
        Ok(Rule { id, trigger, trigger_kind, priority, condition, effects, max_per_tick, cooldown, raw: v.clone() })
    }
}

/// Rich resource definition (spec 12.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceDef {
    pub id: String,
    pub unit: String,
    pub precision: i64,
    pub allow_debt: bool,
    pub max_per_account: Option<i64>,
    pub expiry_ticks: Option<nexus::Tick>,
}

impl ResourceDef {
    pub fn new(id: &str) -> Result<Self> {
        QualifiedId::parse(id)?;
        Ok(ResourceDef {
            id: id.to_string(),
            unit: "unit".into(),
            precision: 1,
            allow_debt: false,
            max_per_account: None,
            expiry_ticks: None,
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
        Ok(d)
    }

    pub fn to_value(&self) -> Value {
        Value::map([
            ("id", self.id.as_str().into()),
            ("unit", self.unit.as_str().into()),
            ("precision", self.precision.into()),
            ("allow_debt", self.allow_debt.into()),
            ("max_per_account", self.max_per_account.map_or(Value::Null, Value::from)),
            ("expiry_ticks", self.expiry_ticks.map_or(Value::Null, Value::from)),
        ])
    }
}

/// Declarative action definition for autonomous candidate enumeration and scoring (spec 14.2-14.3).
#[derive(Clone, Debug)]
pub struct ActionDef {
    pub id: String,
    pub command: String,
    pub required_capabilities: Vec<String>,
    pub precondition: Option<Expr>,
    pub goal_contribution: i64,
    pub expected_benefit: i64,
    pub preference: i64,
    pub resource_cost: i64,
    pub expected_risk: i64,
    pub time_cost: i64,
    pub parameters: BTreeMap<String, Expr>,
    pub raw: Value,
}

impl ActionDef {
    pub fn parse(v: &Value) -> Result<ActionDef> {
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
        let precondition = v.get("precondition").map(Expr::parse).transpose()?;
        let int_or = |k: &str| v.get(k).and_then(Value::as_int).unwrap_or(0);
        let mut parameters = BTreeMap::new();
        if let Some(p) = v.get("parameters") {
            for (k, x) in p.as_map().ok_or_else(|| bad("action parameters must be an object"))? {
                parameters.insert(k.clone(), Expr::parse(x)?);
            }
        }
        Ok(ActionDef {
            id,
            command,
            required_capabilities,
            precondition,
            goal_contribution: int_or("goal_contribution"),
            expected_benefit: int_or("expected_benefit"),
            preference: int_or("preference"),
            resource_cost: int_or("resource_cost"),
            expected_risk: int_or("expected_risk"),
            time_cost: int_or("time_cost"),
            parameters,
            raw: v.clone(),
        })
    }

    pub fn score(&self) -> i64 {
        self.goal_contribution + self.expected_benefit + self.preference - self.resource_cost - self.expected_risk - self.time_cost
    }
}

#[derive(Clone, Debug, Default)]
pub struct Content {
    pub resources: BTreeSet<String>,
    pub resource_defs: BTreeMap<String, ResourceDef>,
    pub rules: Vec<Rule>,
    pub actions: Vec<ActionDef>,
}

impl Content {
    pub fn new() -> Content {
        Content::default()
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
        self.actions.push(a);
        self.actions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Validates and registers a rule definition. Rejects duplicates and unknown effect types.
    pub fn add_rule(&mut self, def: &Value) -> Result<()> {
        let r = Rule::parse(def)?;
        if self.rules.iter().any(|x| x.id == r.id) {
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("duplicate rule {}", r.id)));
        }
        self.rules.push(r);
        self.rules.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
        Ok(())
    }

    /// Builds content from the form produced by [`Content::manifest`] (`resources`, `resource_defs`, `rules`,
    /// `actions`). Every definition passes the same validation as the incremental `add_*` calls.
    pub fn from_manifest(v: &Value) -> Result<Content> {
        let m = v.as_map().ok_or_else(|| bad("content must be an object"))?;
        for k in m.keys() {
            if !matches!(k.as_str(), "resources" | "resource_defs" | "rules" | "actions") {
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
        Ok(c)
    }

    pub fn manifest(&self) -> Value {
        let mut rules: Vec<(&String, &Value)> = self.rules.iter().map(|r| (&r.id, &r.raw)).collect();
        rules.sort();
        let mut m = BTreeMap::new();
        m.insert("resources".to_string(), Value::List(self.resources.iter().map(|r| r.as_str().into()).collect()));
        m.insert("rules".to_string(), Value::List(rules.into_iter().map(|(_, v)| v.clone()).collect()));
        if !self.resource_defs.is_empty() {
            m.insert(
                "resource_defs".to_string(),
                Value::List(self.resource_defs.values().map(ResourceDef::to_value).collect()),
            );
        }
        if !self.actions.is_empty() {
            m.insert("actions".to_string(), Value::List(self.actions.iter().map(|a| a.raw.clone()).collect()));
        }
        Value::Map(m)
    }

    pub fn manifest_hash(&self) -> String {
        json::hash(&self.manifest())
    }
}
