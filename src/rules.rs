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

const OPS: [&str; 13] = ["and", "or", "not", "eq", "ne", "lt", "le", "gt", "ge", "add", "sub", "mul", "div"];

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

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: String,
    pub trigger: String,
    pub priority: i64,
    pub condition: Option<Expr>,
    pub effects: Vec<Effect>,
    pub max_per_tick: Option<i64>,
    pub raw: Value,
}

impl Rule {
    pub fn parse(v: &Value) -> Result<Rule> {
        let id = req_str(v, "id")?;
        QualifiedId::parse(&id)?;
        let trigger = req_str(v, "trigger")?;
        if trigger.is_empty() {
            return Err(bad("trigger must not be empty"));
        }
        if let Some(p) = v.get("phase") {
            if p.as_str() != Some("reactions") {
                return Err(bad("only the \"reactions\" phase is supported"));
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
        Ok(Rule { id, trigger, priority, condition, effects, max_per_tick, raw: v.clone() })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Content {
    pub resources: BTreeSet<String>,
    pub rules: Vec<Rule>,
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

    pub fn manifest(&self) -> Value {
        let mut rules: Vec<(&String, &Value)> = self.rules.iter().map(|r| (&r.id, &r.raw)).collect();
        rules.sort();
        Value::map([
            ("resources", Value::List(self.resources.iter().map(|r| r.as_str().into()).collect())),
            ("rules", Value::List(rules.into_iter().map(|(_, v)| v.clone()).collect())),
        ])
    }

    pub fn manifest_hash(&self) -> String {
        json::hash(&self.manifest())
    }
}
