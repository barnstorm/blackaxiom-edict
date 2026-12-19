//! Conditions and effect arguments as instructions over slots.
//!
//! Content declares an expression as a typed tree ([`Expr`], the form a game's own code could read). A world does
//! not walk that tree: when the content is loaded it is compiled, once, into a [`Program`], a flat run of
//! instructions for a small stack machine whose values are [`Cell`]s. Every name the expression holds is resolved
//! then: an attribute key, a resource, a dimension and an event field are labels; a record collection is a table
//! number and a declared field a column number; an operator is an instruction, not a text to compare. Running a
//! program finds rows by label and reads cells by position.
//!
//! What still meets text, and why:
//! - a field of a committed event is read from the event, which is a message (a text-keyed payload), unless the
//!   engine built the context itself and gave the field as a slot ([`Ctx::slots`]);
//! - an id made by `concat` is text, and finding its row hashes that text once;
//! - a dotted path below a field's first segment walks the value the field holds.

use crate::rules::{Expr, MAX_EXPR_DEPTH};
use crate::state::{unknown, State};
use crate::table::{self, plain};
use nexus::{Cell, ErrorCode, Event, Label, LabelSpace, Labels, NexusError, Result, Text, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLockReadGuard};

/// What a program is run against beside the state: the event it reacts to, and the fields the engine gives as
/// slots. A slot is found by the label of its name and is read before the event's payload.
#[derive(Clone, Copy, Default)]
pub struct Ctx<'a> {
    pub event: Option<&'a Event>,
    pub slots: &'a [(Label, Cell)],
}

impl<'a> Ctx<'a> {
    pub fn of(event: Option<&'a Event>) -> Ctx<'a> {
        Ctx { event, slots: &[] }
    }
}

#[derive(Clone, Copy, Debug)]
enum Meta {
    Type,
    Tick,
    EventId,
    ActorId,
    Subjects,
}

#[derive(Clone, Copy, Debug)]
enum Arith {
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

/// Where a record collection is: a table number known when the program was compiled, or a name to find (a
/// collection the engine does not declare).
#[derive(Clone, Debug)]
enum TableRef {
    At(usize),
    Named(String),
}

#[derive(Clone, Debug)]
struct Query {
    first: bool,
    table: TableRef,
    collection: String,
    /// The fields to match, in the order their values were pushed.
    fields: Vec<Vec<String>>,
    heads: Vec<Label>,
    limit: i64,
}

#[derive(Clone, Debug)]
enum Ins {
    Const(u32),
    Meta(Meta),
    /// The head of an event field: the slot of this name, else the payload's field of this text.
    Field { name: Label, text: u32 },
    /// Walks the value on top of the stack by the segments of `paths[i]`.
    Path(u32),
    /// The top of the stack must be text ("expected a string").
    Text,
    Attr(Label),
    /// A binding entity's declared column, read straight from its population: the entity comes from the binding
    /// slot `entity` (a stabilization condition's subject, of the rule's declared type) and the column is the
    /// one the type declared for the key, known when the program was compiled.
    BindingAttr { entity: Label, col: usize },
    Derived(Label),
    Balance(Label),
    Rand { stream: u32, bound: i64 },
    /// Pops one value per key of `maps[i]` and pushes the map.
    Map(u32),
    Record { table: TableRef, field: Label, col: Option<usize>, rest: Option<u32> },
    Dimension(Label),
    Belief,
    /// A `where` field that is not a dotted path: the error the query raises when it reaches it.
    BadPath,
    Query(u32),
    And(u32),
    Or(u32),
    Not,
    Branch { otherwise: u32, end: u32 },
    Jump(u32),
    /// The top of the stack must be an integer.
    Int,
    Pick { min: bool, n: u32 },
    Len,
    Contains,
    Coalesce(u32),
    /// The top of the stack must be text or an integer ("concat joins text and integers").
    Joinable,
    Concat(u32),
    Eq,
    Ne,
    Arith(Arith),
    TooDeep,
}

/// A compiled expression: the instructions, and the constants, texts and paths they name by position.
#[derive(Debug)]
pub struct Program {
    code: Vec<Ins>,
    consts: Vec<Cell>,
    texts: Vec<String>,
    paths: Vec<Vec<String>>,
    maps: Vec<Vec<Text>>,
    queries: Vec<Query>,
    /// The space the labels in the instructions are numbers of.
    labels: Labels,
}

struct Compiler<'a> {
    space: &'a mut LabelSpace,
    p: Program,
    /// The columns of a declared entity type, when the program is a stabilization condition of that type:
    /// (attribute name, column). An attribute read of the binding entity whose key is declared here compiles to
    /// a direct column read; all else compiles as it does anywhere.
    binding: Option<&'a [(String, usize)]>,
}

impl Compiler<'_> {
    fn emit(&mut self, ins: Ins) -> usize {
        self.p.code.push(ins);
        self.p.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.p.code.len() as u32
    }

    fn text(&mut self, text: &str) -> u32 {
        self.p.texts.push(text.to_string());
        (self.p.texts.len() - 1) as u32
    }

    fn constant(&mut self, cell: Cell) -> usize {
        self.p.consts.push(cell);
        let at = (self.p.consts.len() - 1) as u32;
        self.emit(Ins::Const(at))
    }

    /// A literal: a text is a name, held as its label, so that comparing it with an id is comparing two numbers.
    fn literal(&mut self, value: &Value) -> usize {
        let cell = Cell::named(value, self.space);
        self.constant(cell)
    }

    fn table(&self, collection: &str) -> TableRef {
        table::number(collection).map_or_else(|| TableRef::Named(collection.to_string()), TableRef::At)
    }

    fn expr(&mut self, e: &Expr, depth: usize) {
        if depth >= MAX_EXPR_DEPTH {
            self.emit(Ins::TooDeep);
            return;
        }
        let d = depth + 1;
        match e {
            Expr::Lit(v) => {
                self.literal(v);
            }
            Expr::EventField(path) => {
                match path[0].as_str() {
                    "$type" => self.emit(Ins::Meta(Meta::Type)),
                    "$tick" => self.emit(Ins::Meta(Meta::Tick)),
                    "$event_id" => self.emit(Ins::Meta(Meta::EventId)),
                    "$actor_id" => self.emit(Ins::Meta(Meta::ActorId)),
                    "$subjects" => self.emit(Ins::Meta(Meta::Subjects)),
                    head => {
                        let (name, text) = (self.space.intern(head), self.text(head));
                        self.emit(Ins::Field { name, text })
                    }
                };
                if path.len() > 1 {
                    self.p.paths.push(path[1..].to_vec());
                    let at = (self.p.paths.len() - 1) as u32;
                    self.emit(Ins::Path(at));
                }
            }
            Expr::Attr(entity, key) => {
                if let Some(binding) = self.binding {
                    if matches!(entity.as_ref(), Expr::EventField(p) if p.len() == 1 && p[0] == "entity") {
                        if let Some((_, col)) = binding.iter().find(|(k, _)| k == key) {
                            let entity = self.space.intern("entity");
                            self.emit(Ins::BindingAttr { entity, col: *col });
                            return;
                        }
                    }
                }
                self.expr(entity, d);
                let key = self.space.intern(key);
                self.emit(Ins::Attr(key));
            }
            Expr::Derived(entity, field) => {
                self.expr(entity, d);
                let field = self.space.intern(field);
                self.emit(Ins::Derived(field));
            }
            Expr::Balance(account, resource) => {
                self.expr(account, d);
                let resource = self.space.intern(resource);
                self.emit(Ins::Balance(resource));
            }
            Expr::Rand(stream, bound) => {
                let stream = self.text(stream);
                self.emit(Ins::Rand { stream, bound: *bound });
            }
            Expr::MapOf(m) => {
                for x in m.values() {
                    self.expr(x, d);
                }
                self.p.maps.push(m.keys().map(|k| k.as_str().into()).collect());
                let at = (self.p.maps.len() - 1) as u32;
                self.emit(Ins::Map(at));
            }
            Expr::Record { collection, id, field } => {
                self.expr(id, d);
                self.emit(Ins::Text);
                let table = self.table(collection);
                let col = match &table {
                    TableRef::At(t) => table::DECLS[*t].cols.iter().position(|(name, _)| *name == field[0]).map(|c| table::META + c).or_else(|| table::meta_col(&field[0])),
                    TableRef::Named(_) => table::meta_col(&field[0]),
                };
                let rest = (field.len() > 1).then(|| {
                    self.p.paths.push(field[1..].to_vec());
                    (self.p.paths.len() - 1) as u32
                });
                let field = self.space.intern(&field[0]);
                self.emit(Ins::Record { table, field, col, rest });
            }
            Expr::Dimension { from, to, name } => {
                self.expr(from, d);
                self.emit(Ins::Text);
                self.expr(to, d);
                self.emit(Ins::Text);
                let name = self.space.intern(name);
                self.emit(Ins::Dimension(name));
            }
            Expr::Belief { holder, fact } => {
                self.expr(holder, d);
                self.emit(Ins::Text);
                self.expr(fact, d);
                self.emit(Ins::Text);
                self.emit(Ins::Belief);
            }
            Expr::Query { first, collection, filter, limit } => {
                let (mut fields, mut heads) = (Vec::new(), Vec::new());
                for (f, x) in filter {
                    if f.is_empty() || f.split('.').any(str::is_empty) {
                        self.emit(Ins::BadPath);
                        return;
                    }
                    let path: Vec<String> = f.split('.').map(str::to_string).collect();
                    heads.push(self.space.intern(&path[0]));
                    fields.push(path);
                    self.expr(x, d);
                }
                let table = self.table(collection);
                self.p.queries.push(Query { first: *first, table, collection: collection.clone(), fields, heads, limit: *limit });
                let at = (self.p.queries.len() - 1) as u32;
                self.emit(Ins::Query(at));
            }
            Expr::Call(op, args) => self.call(op, args, d),
        }
    }

    fn call(&mut self, op: &str, args: &[Expr], d: usize) {
        match op {
            "and" | "or" => {
                let mut exits = Vec::new();
                for a in args {
                    self.expr(a, d);
                    exits.push(self.emit(if op == "and" { Ins::And(0) } else { Ins::Or(0) }));
                }
                self.constant(Cell::Bool(op == "and"));
                let end = self.here();
                for at in exits {
                    self.p.code[at] = if op == "and" { Ins::And(end) } else { Ins::Or(end) };
                }
            }
            "not" => {
                self.expr(&args[0], d);
                self.emit(Ins::Not);
            }
            "if" => {
                self.expr(&args[0], d);
                let branch = self.emit(Ins::Branch { otherwise: 0, end: 0 });
                self.expr(&args[1], d);
                let leave = self.emit(Ins::Jump(0));
                let otherwise = self.here();
                self.expr(&args[2], d);
                let end = self.here();
                self.p.code[branch] = Ins::Branch { otherwise, end };
                self.p.code[leave] = Ins::Jump(end);
            }
            "min" | "max" => {
                for a in args {
                    self.expr(a, d);
                    self.emit(Ins::Int);
                }
                self.emit(Ins::Pick { min: op == "min", n: args.len() as u32 });
            }
            "len" => {
                self.expr(&args[0], d);
                self.emit(Ins::Len);
            }
            "contains" => {
                self.expr(&args[0], d);
                self.expr(&args[1], d);
                self.emit(Ins::Contains);
            }
            "coalesce" => {
                let mut exits = Vec::new();
                for a in args {
                    self.expr(a, d);
                    exits.push(self.emit(Ins::Coalesce(0)));
                }
                self.constant(Cell::Null);
                let end = self.here();
                for at in exits {
                    self.p.code[at] = Ins::Coalesce(end);
                }
            }
            "concat" => {
                for a in args {
                    self.expr(a, d);
                    self.emit(Ins::Joinable);
                }
                self.emit(Ins::Concat(args.len() as u32));
            }
            _ => {
                self.expr(&args[0], d);
                self.expr(&args[1], d);
                self.emit(match op {
                    "eq" => Ins::Eq,
                    "ne" => Ins::Ne,
                    "lt" => Ins::Arith(Arith::Lt),
                    "le" => Ins::Arith(Arith::Le),
                    "gt" => Ins::Arith(Arith::Gt),
                    "ge" => Ins::Arith(Arith::Ge),
                    "add" => Ins::Arith(Arith::Add),
                    "sub" => Ins::Arith(Arith::Sub),
                    "mul" => Ins::Arith(Arith::Mul),
                    "div" => Ins::Arith(Arith::Div),
                    "mod" => Ins::Arith(Arith::Mod),
                    other => unreachable!("operator {other} is validated when the expression is parsed"),
                });
            }
        }
    }
}

fn precondition(m: &str) -> NexusError {
    NexusError::new(ErrorCode::PreconditionFailed, m)
}

/// The cell of a value read from a message: a text the space has a label for is that label.
fn cell_of(value: &Value, space: &LabelSpace) -> Cell {
    match value {
        Value::Str(name) => space.find(name).map_or_else(|| plain(value), Cell::Label),
        other => plain(other),
    }
}

/// Whether two cells hold the same value: a label and the text it is the label of are the same value.
pub fn same(a: &Cell, b: &Cell, space: &LabelSpace) -> bool {
    match (a, b) {
        (Cell::Label(x), Cell::Label(y)) => x == y,
        (Cell::Label(l), Cell::Data(v)) | (Cell::Data(v), Cell::Label(l)) => v.as_str() == Some(space.name(*l)),
        _ => a == b,
    }
}

/// The label of the id a cell holds: its own, or that of its text when the space has one. A cell that is not text
/// is not an id.
fn id_of(cell: &Cell, names: &mut Names) -> Result<Option<Label>> {
    match cell {
        Cell::Label(l) => Ok(Some(*l)),
        Cell::Data(v) => match v.as_str() {
            Some(text) => Ok(names.space().find(text)),
            None => Err(precondition("expected a string")),
        },
        _ => Err(precondition("expected a string")),
    }
}

/// The error for an id that names nothing.
fn missing(cell: &Cell, names: &mut Names) -> NexusError {
    unknown(cell.text_in(names.space()).unwrap_or(""))
}

/// The label space, read when an instruction needs it and let go before the state is asked something that reads
/// it itself.
struct Names<'a> {
    labels: &'a Labels,
    guard: Option<RwLockReadGuard<'a, LabelSpace>>,
}

impl Names<'_> {
    fn space(&mut self) -> &LabelSpace {
        self.guard.get_or_insert_with(|| self.labels.read())
    }

    fn release(&mut self) {
        self.guard = None;
    }
}

thread_local! {
    static STACK: RefCell<Vec<Cell>> = const { RefCell::new(Vec::new()) };
}

impl Program {
    /// Compiles `expr` for a world whose names are numbered in `labels`.
    pub fn compile(expr: &Expr, labels: &Labels) -> Program {
        let p = Program { code: Vec::new(), consts: Vec::new(), texts: Vec::new(), paths: Vec::new(), maps: Vec::new(), queries: Vec::new(), labels: labels.clone() };
        labels.write(|space| {
            let mut c = Compiler { space, p, binding: None };
            c.expr(expr, 0);
            c.p
        })
    }

    /// Compiles `expr` as a stabilization condition of a declared entity type: an attribute read of the binding
    /// entity whose key the type declares becomes a direct read of the population's column.
    pub fn compile_binding(expr: &Expr, labels: &Labels, binding: &[(String, usize)]) -> Program {
        let p = Program { code: Vec::new(), consts: Vec::new(), texts: Vec::new(), paths: Vec::new(), maps: Vec::new(), queries: Vec::new(), labels: labels.clone() };
        labels.write(|space| {
            let mut c = Compiler { space, p, binding: Some(binding) };
            c.expr(expr, 0);
            c.p
        })
    }

    /// Whether the program's labels are numbers of `labels`.
    pub fn is_for(&self, labels: &Labels) -> bool {
        self.labels.same_space(labels)
    }

    /// Runs the program and gives its value as a message would hold it.
    pub fn eval(&self, st: &mut State, event: Option<&Event>) -> Result<Value> {
        let cell = self.run(st, &Ctx::of(event))?;
        Ok(cell.value_or_unknown(&self.labels.read()))
    }

    /// Runs the program against `st` and `ctx`.
    pub fn run(&self, st: &mut State, ctx: &Ctx) -> Result<Cell> {
        let mut stack = STACK.with(|s| std::mem::take(&mut *s.borrow_mut()));
        stack.clear();
        let out = self.exec(st, ctx, &mut stack);
        stack.clear();
        STACK.with(|s| *s.borrow_mut() = stack);
        out
    }

    fn exec(&self, st: &mut State, ctx: &Ctx, stack: &mut Vec<Cell>) -> Result<Cell> {
        let mut names = Names { labels: &self.labels, guard: None };
        let mut pc = 0usize;
        macro_rules! pop {
            () => {
                stack.pop().expect("a compiled program balances its stack")
            };
        }
        while pc < self.code.len() {
            let ins = &self.code[pc];
            pc += 1;
            match ins {
                Ins::Const(i) => stack.push(self.consts[*i as usize].clone()),
                Ins::Meta(m) => {
                    let ev = ctx.event.ok_or_else(|| precondition("event_field outside an event context"))?;
                    let cell = match m {
                        Meta::Tick => Cell::Int(ev.tick),
                        Meta::Type => cell_of(&ev.event_type.as_str().into(), names.space()),
                        Meta::EventId => cell_of(&ev.event_id.as_str().into(), names.space()),
                        Meta::ActorId => ev.actor_id.as_deref().map_or(Cell::Null, |a| cell_of(&a.into(), names.space())),
                        Meta::Subjects => plain(&Value::List(ev.subject_ids.iter().map(|s| s.as_str().into()).collect())),
                    };
                    stack.push(cell);
                }
                Ins::Field { name, text } => {
                    if let Some((_, cell)) = ctx.slots.iter().find(|(l, _)| l == name) {
                        stack.push(cell.clone());
                    } else {
                        let ev = ctx.event.ok_or_else(|| precondition("event_field outside an event context"))?;
                        stack.push(ev.payload.get(&self.texts[*text as usize]).map_or(Cell::Unknown, |v| cell_of(v, names.space())));
                    }
                }
                Ins::Path(i) => {
                    let top = pop!();
                    let mut cur = top.as_data().cloned().unwrap_or(Value::Unknown);
                    for seg in &self.paths[*i as usize] {
                        cur = match &cur {
                            // A list is indexed by position (`hanged.0`); past the end reads as unknown.
                            Value::List(l) => seg.parse::<usize>().ok().and_then(|i| l.get(i)).cloned().unwrap_or(Value::Unknown),
                            _ => cur.get(seg).cloned().unwrap_or(Value::Unknown),
                        };
                    }
                    stack.push(cell_of(&cur, names.space()));
                }
                Ins::Text => {
                    let text = match stack.last() {
                        Some(Cell::Label(_)) => true,
                        Some(Cell::Data(v)) => v.as_str().is_some(),
                        _ => false,
                    };
                    if !text {
                        return Err(precondition("expected a string"));
                    }
                }
                Ins::Attr(key) => {
                    let top = pop!();
                    let Some(ent) = id_of(&top, &mut names)?.and_then(|l| st.entities.get(l)) else { return Err(missing(&top, &mut names)) };
                    stack.push(match st.attr_cell(ent, *key) {
                        Cell::Absent => Cell::Unknown,
                        cell => cell.clone(),
                    });
                }
                Ins::BindingAttr { entity, col } => {
                    // The binding carries the subject as a slot; the column is the one the rule's type declared.
                    let who = ctx.slots.iter().find(|(l, _)| l == entity).and_then(|(_, c)| match c {
                        Cell::Label(l) => Some(*l),
                        _ => None,
                    });
                    let Some(l) = who else { return Err(precondition("a binding attribute read outside its binding")) };
                    let Some(ent) = st.entities.get(l) else { return Err(missing(&Cell::Label(l), &mut names)) };
                    stack.push(match st.binding_cell(ent, *col) {
                        Cell::Absent => Cell::Unknown,
                        cell => cell.clone(),
                    });
                }
                Ins::Derived(field) => {
                    let top = pop!();
                    let Some(ent) = id_of(&top, &mut names)?.and_then(|l| st.entities.get(l)) else { return Err(missing(&top, &mut names)) };
                    match st.attr_cell(ent, *field).as_int() {
                        None => stack.push(Cell::Unknown),
                        Some(base) => {
                            let space = names.space();
                            let (id, field) = (top.text_in(space).unwrap_or("").to_string(), space.name(*field).to_string());
                            names.release();
                            stack.push(Cell::Int(crate::ext::compute_derived(st, &id, &field, base, &crate::general::active_rules(st))));
                        }
                    }
                }
                Ins::Balance(resource) => {
                    let top = pop!();
                    let Some(a) = id_of(&top, &mut names)?.and_then(|l| st.accounts.get(l)) else { return Err(missing(&top, &mut names)) };
                    stack.push(Cell::Int(a.balance(*resource)));
                }
                Ins::Rand { stream, bound } => stack.push(Cell::Int(st.stream(&self.texts[*stream as usize]).below(*bound as u64) as i64)),
                Ins::Map(i) => {
                    let keys = &self.maps[*i as usize];
                    let values = stack.split_off(stack.len() - keys.len());
                    let space = names.space();
                    let map: BTreeMap<Text, Value> = keys.iter().cloned().zip(values.iter().map(|c| c.value_or_unknown(space))).collect();
                    stack.push(Cell::Data(Arc::new(Value::Map(map.into()))));
                }
                Ins::Record { table, field, col, rest } => {
                    let top = pop!();
                    let label = top.label_in(names.space());
                    let t = match table {
                        TableRef::At(t) => Some(*t),
                        TableRef::Named(name) => st.table_no(name),
                    };
                    let cell = (|| {
                        let table = st.table(t?);
                        let row = table.get(label?)?;
                        let col = col.or_else(|| table.schema().col_of(*field))?;
                        Some(row.cell(col).clone())
                    })();
                    let mut cell = match cell {
                        None | Some(Cell::Absent) => Cell::Unknown,
                        Some(cell) => cell,
                    };
                    if let Some(rest) = rest {
                        let found = self.paths[*rest as usize].iter().try_fold(cell.as_data().unwrap_or(&Value::Null), |cur, seg| cur.get(seg));
                        cell = found.map_or(Cell::Unknown, |v| cell_of(v, names.space()));
                    }
                    stack.push(cell);
                }
                Ins::Dimension(name) => {
                    let (to, from) = (pop!(), pop!());
                    // The value comes from the dimension table (crate::dims): the row held, else the definition's
                    // initial; a dimension never defined stays unknown.
                    let cell = if st.dims.stale {
                        let space = names.space();
                        let (from, to, name) = (from.text_in(space).unwrap_or("").to_string(), to.text_in(space).unwrap_or("").to_string(), space.name(*name).to_string());
                        names.release();
                        plain(&st.dim_value(&from, &to, &name))
                    } else {
                        let space = names.space();
                        st.dims.read(from.label_in(space), to.label_in(space), Some(*name))
                    };
                    stack.push(if cell.is_absent() { Cell::Unknown } else { cell });
                }
                Ins::Belief => {
                    let (fact, holder) = (pop!(), pop!());
                    let space = names.space();
                    let id = format!("belief:{}:{}", holder.text_in(space).unwrap_or(""), fact.text_in(space).unwrap_or(""));
                    let row = space.find(&id).and_then(|l| st.table(table::beliefs::T).get(l));
                    stack.push(match row.map(|r| r.cell(table::beliefs::CONFIDENCE)) {
                        None | Some(Cell::Absent) => Cell::Unknown,
                        Some(cell) => cell.clone(),
                    });
                }
                Ins::BadPath => return Err(crate::state::bad("where field must be a non-empty dotted path")),
                Ins::Query(i) => {
                    let q = &self.queries[*i as usize];
                    let want = stack.split_off(stack.len() - q.fields.len());
                    let found = self.query(st, q, &want, &mut names)?;
                    stack.push(found);
                }
                Ins::And(end) | Ins::Or(end) => {
                    let stop = matches!(ins, Ins::Or(_));
                    let b = pop!().as_bool().ok_or_else(|| precondition("expected a boolean"))?;
                    if b == stop {
                        stack.push(Cell::Bool(stop));
                        pc = *end as usize;
                    }
                }
                Ins::Not => {
                    let b = pop!().as_bool().ok_or_else(|| precondition("expected a boolean"))?;
                    stack.push(Cell::Bool(!b));
                }
                Ins::Branch { otherwise, end } => match pop!() {
                    Cell::Bool(true) => {}
                    Cell::Bool(false) => pc = *otherwise as usize,
                    Cell::Unknown => {
                        stack.push(Cell::Unknown);
                        pc = *end as usize;
                    }
                    _ => return Err(precondition("expected a boolean")),
                },
                Ins::Jump(to) => pc = *to as usize,
                Ins::Int => {
                    if stack.last().and_then(Cell::as_int).is_none() {
                        return Err(precondition("expected an integer"));
                    }
                }
                Ins::Pick { min, n } => {
                    let values = stack.split_off(stack.len() - *n as usize);
                    let ints = values.iter().filter_map(Cell::as_int);
                    stack.push(Cell::Int(if *min { ints.min() } else { ints.max() }.expect("at least one argument")));
                }
                Ins::Len => {
                    let top = pop!();
                    stack.push(match &top {
                        Cell::Unknown => Cell::Unknown,
                        Cell::Label(l) => Cell::Int(names.space().name(*l).chars().count() as i64),
                        Cell::Data(v) => match &**v {
                            Value::List(l) => Cell::Int(l.len() as i64),
                            Value::Map(m) => Cell::Int(m.len() as i64),
                            Value::Str(x) => Cell::Int(x.chars().count() as i64),
                            _ => return Err(precondition("len takes a list, a map or text")),
                        },
                        _ => return Err(precondition("len takes a list, a map or text")),
                    });
                }
                Ins::Contains => {
                    let (b, a) = (pop!(), pop!());
                    let space = names.space();
                    let (a, b) = (a.value_or_unknown(space), b.value_or_unknown(space));
                    stack.push(match (&a, &b) {
                        (Value::Unknown, _) | (_, Value::Unknown) => Cell::Unknown,
                        (Value::List(l), x) => Cell::Bool(l.contains(x)),
                        (Value::Map(m), Value::Str(k)) => Cell::Bool(m.contains_key(k)),
                        (Value::Str(t), Value::Str(x)) => Cell::Bool(t.contains(x.as_str())),
                        (Value::Null, _) => Cell::Bool(false),
                        _ => return Err(precondition("contains takes a list and a value, a map and a key, or two texts")),
                    });
                }
                Ins::Coalesce(end) => match stack.last() {
                    Some(Cell::Unknown | Cell::Null) => {
                        stack.pop();
                    }
                    _ => pc = *end as usize,
                },
                Ins::Joinable => {
                    let ok = match stack.last() {
                        Some(Cell::Int(_) | Cell::Label(_)) => true,
                        Some(Cell::Data(v)) => v.as_str().is_some(),
                        _ => false,
                    };
                    if !ok {
                        return Err(precondition("concat joins text and integers"));
                    }
                }
                Ins::Concat(n) => {
                    let parts = stack.split_off(stack.len() - *n as usize);
                    let space = names.space();
                    let mut out = String::new();
                    for part in &parts {
                        match part {
                            Cell::Int(x) => out.push_str(&x.to_string()),
                            other => out.push_str(other.text_in(space).unwrap_or("")),
                        }
                    }
                    stack.push(cell_of(&out.into(), space));
                }
                Ins::Eq | Ins::Ne => {
                    let (b, a) = (pop!(), pop!());
                    // Only a label met with a text needs the name of the label.
                    let eq = match (&a, &b) {
                        (Cell::Label(_), Cell::Data(_)) | (Cell::Data(_), Cell::Label(_)) => same(&a, &b, names.space()),
                        _ => a == b,
                    };
                    stack.push(Cell::Bool(eq == matches!(ins, Ins::Eq)));
                }
                Ins::Arith(op) => {
                    let (b, a) = (pop!(), pop!());
                    let x = a.as_int().ok_or_else(|| precondition("expected an integer"))?;
                    let y = b.as_int().ok_or_else(|| precondition("expected an integer"))?;
                    let overflow = || precondition("arithmetic overflow");
                    stack.push(match op {
                        Arith::Lt => Cell::Bool(x < y),
                        Arith::Le => Cell::Bool(x <= y),
                        Arith::Gt => Cell::Bool(x > y),
                        Arith::Ge => Cell::Bool(x >= y),
                        Arith::Add => Cell::Int(x.checked_add(y).ok_or_else(overflow)?),
                        Arith::Sub => Cell::Int(x.checked_sub(y).ok_or_else(overflow)?),
                        Arith::Mul => Cell::Int(x.checked_mul(y).ok_or_else(overflow)?),
                        Arith::Div | Arith::Mod if y == 0 => return Err(precondition("division by zero")),
                        Arith::Div => Cell::Int(x.checked_div(y).ok_or_else(overflow)?),
                        Arith::Mod => Cell::Int(x.checked_rem_euclid(y).ok_or_else(overflow)?),
                    });
                }
                Ins::TooDeep => return Err(NexusError::new(ErrorCode::WorkLimitReached, format!("expression evaluation exceeds the depth budget {MAX_EXPR_DEPTH}"))),
            }
        }
        Ok(stack.pop().unwrap_or(Cell::Unknown))
    }

    /// A bounded query over a collection (EDICT 16.1, 14.4, 26): the rows in canonical order, at most `limit` of
    /// them examined, each matched by its cells.
    fn query(&self, st: &State, q: &Query, want: &[Cell], names: &mut Names) -> Result<Cell> {
        let over = || NexusError::new(ErrorCode::WorkLimitReached, format!("{} has more than {} records; raise the query limit", q.collection, q.limit));
        let t = match &q.table {
            TableRef::At(t) => Some(*t),
            TableRef::Named(name) => st.table_no(name),
        };
        let Some(t) = t else { return Ok(if q.first { Cell::Null } else { Cell::Int(0) }) };
        let table = st.table(t);
        let (mut examined, mut count) = (0i64, 0i64);
        if q.fields.iter().all(|path| path.len() == 1) {
            let space = names.space();
            let cols: Vec<Option<usize>> = q.heads.iter().map(|head| table.schema().col_of(*head)).collect();
            for row in table.rows() {
                examined += 1;
                if examined > q.limit {
                    return Err(over());
                }
                let matches = cols.iter().zip(want).all(|(col, want)| col.is_some_and(|c| !row.cell(c).is_absent() && same(row.cell(c), want, space)));
                if matches {
                    if q.first {
                        return Ok(Cell::Label(row.id));
                    }
                    count += 1;
                }
            }
        } else {
            // A field below a field: the rows are read as their text forms.
            let want: Vec<Value> = want.iter().map(|c| c.value_or_unknown(names.space())).collect();
            names.release();
            for row in table.rows() {
                examined += 1;
                if examined > q.limit {
                    return Err(over());
                }
                let record = table.value(row, &self.labels);
                if q.fields.iter().zip(&want).all(|(path, want)| path.iter().try_fold(record, |cur, seg| cur.get(seg)) == Some(want)) {
                    if q.first {
                        return Ok(Cell::Label(row.id));
                    }
                    count += 1;
                }
            }
        }
        Ok(if q.first { Cell::Null } else { Cell::Int(count) })
    }
}

/// An expression of the content with its program: the tree as it was declared, and what a world runs.
///
/// A world compiles its content when it is made ([`crate::rules::Content::compile`]). A `Code` no world has
/// compiled, or one met by a state numbered in another label space, is compiled where it is used.
#[derive(Clone, Debug)]
pub struct Code {
    expr: Expr,
    program: Option<Arc<Program>>,
}

impl Code {
    pub fn new(expr: Expr) -> Code {
        Code { expr, program: None }
    }

    pub fn parse(v: &Value) -> Result<Code> {
        Expr::parse(v).map(Code::new)
    }

    /// The expression as the content declared it.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// Compiles the expression for a world whose names are numbered in `labels`.
    pub fn compile(&mut self, labels: &Labels) {
        if !self.program.as_ref().is_some_and(|p| p.is_for(labels)) {
            self.program = Some(Arc::new(Program::compile(&self.expr, labels)));
        }
    }

    /// Compiles the expression as a stabilization condition of a declared entity type
    /// (Program::compile_binding): an attribute read of the binding entity whose key the type declares becomes a
    /// direct read of the population's column, the entity taken from the binding's slot.
    pub fn compile_stabilization(&mut self, labels: &Labels, slots: &[(String, usize)]) {
        self.program = Some(Arc::new(Program::compile_binding(&self.expr, labels, slots)));
    }

    fn with<R>(&self, st: &mut State, f: impl FnOnce(&Program, &mut State) -> R) -> R {
        match &self.program {
            Some(p) if p.is_for(&st.labels) => f(p, st),
            _ => f(&Program::compile(&self.expr, &st.labels), st),
        }
    }

    /// The value of the expression, as a message would hold it.
    pub fn eval(&self, st: &mut State, event: Option<&Event>) -> Result<Value> {
        self.with(st, |p, st| p.eval(st, event))
    }

    /// The value of the expression as a cell.
    pub fn run(&self, st: &mut State, ctx: &Ctx) -> Result<Cell> {
        self.with(st, |p, st| p.run(st, ctx))
    }

    /// Whether the expression is true: an error, unknown or anything else is not.
    pub fn holds(&self, st: &mut State, ctx: &Ctx) -> bool {
        matches!(self.run(st, ctx), Ok(Cell::Bool(true)))
    }
}

impl std::ops::Deref for Code {
    type Target = Expr;
    fn deref(&self) -> &Expr {
        &self.expr
    }
}

impl From<Expr> for Code {
    fn from(expr: Expr) -> Code {
        Code::new(expr)
    }
}

impl PartialEq for Code {
    fn eq(&self, other: &Code) -> bool {
        self.expr == other.expr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus::json;

    fn state() -> State {
        let mut s = State::new("t", 1);
        let op = |command: &str, params: &str| crate::ops::Op::parse(command, &json::parse(params).unwrap()).unwrap();
        let resources = ["example:food".to_string()].into_iter().collect();
        crate::ops::apply(&mut s, &resources, &op("core:create_entity", r#"{"id":"person:a","type":"example:person","attrs":{"example:rank":7,"example:friend":"person:b"}}"#)).unwrap();
        crate::ops::apply(&mut s, &resources, &op("core:create_entity", r#"{"id":"person:b","type":"example:person","attrs":{}}"#)).unwrap();
        s
    }

    fn event(payload: &str) -> Event {
        Event {
            event_id: "event:1".into(),
            source: "edict:t".into(),
            sequence: 1,
            tick: 3,
            event_type: "example:met".into(),
            actor_id: Some("person:a".into()),
            subject_ids: vec![],
            payload: json::parse(payload).unwrap(),
            cause_event_ids: vec![],
            correlation_id: None,
            visibility: "public".into(),
            schema_version: 1,
        }
    }

    #[test]
    fn a_program_reads_rows_by_label_and_a_label_equals_the_text_it_names() {
        let mut s = state();
        let code = |text: &str| Code::parse(&json::parse(text).unwrap()).unwrap();
        // An attribute holds its text as text; the event's field and the literal are labels: all three are one value.
        let friend = code(r#"{"op":"eq","args":[{"attr":{"entity":{"event_field":"who"},"key":"example:friend"}},{"event_field":"other"}]}"#);
        let ev = event(r#"{"who":"person:a","other":"person:b"}"#);
        assert_eq!(friend.eval(&mut s, Some(&ev)).unwrap(), Value::Bool(true));
        let literal = code(r#"{"op":"eq","args":[{"attr":{"entity":"person:a","key":"example:friend"}},"person:b"]}"#);
        assert_eq!(literal.eval(&mut s, None).unwrap(), Value::Bool(true));
        // A slot is read in place of the payload's field of the same name, and no event need be there for it.
        let rank = code(r#"{"op":"add","args":[{"attr":{"entity":{"event_field":"who"},"key":"example:rank"}},{"event_field":"tick"}]}"#);
        let slots = [(s.intern("who"), Cell::Label(s.label("person:a").unwrap())), (s.intern("tick"), Cell::Int(5))];
        assert_eq!(rank.run(&mut s, &Ctx { event: None, slots: &slots }).unwrap(), Cell::Int(12));
        assert_eq!(rank.eval(&mut s, None).unwrap_err().code, ErrorCode::PreconditionFailed, "no slot and no event: nothing to read the field from");
        // An entity that is not there is named in the refusal, as its id.
        let missing = code(r#"{"attr":{"entity":"person:nobody","key":"example:rank"}}"#);
        let refused = missing.eval(&mut s, None).unwrap_err();
        assert_eq!(refused.code, ErrorCode::UnknownReference);
        assert!(refused.message.contains("person:nobody"), "{}", refused.message);
    }

    #[test]
    fn a_program_is_run_only_against_the_label_space_it_was_compiled_for() {
        // The same content loaded into two worlds: the numbers in a program are those of one label space, so a
        // state numbered in another does not run it; the expression is compiled for that state instead.
        let mut code = Code::parse(&json::parse(r#"{"attr":{"entity":"person:a","key":"example:rank"}}"#).unwrap()).unwrap();
        let (mut first, mut second) = (state(), State::new("u", 2));
        // The second world meets its names in another order, so the same names have other numbers there.
        second.intern("example:rank");
        let op = crate::ops::Op::parse("core:create_entity", &json::parse(r#"{"id":"person:a","type":"example:person","attrs":{"example:rank":9}}"#).unwrap()).unwrap();
        crate::ops::apply(&mut second, &Default::default(), &op).unwrap();
        code.compile(&first.labels);
        assert_eq!(code.eval(&mut first, None).unwrap(), Value::Int(7));
        assert_eq!(code.eval(&mut second, None).unwrap(), Value::Int(9));
    }
}
