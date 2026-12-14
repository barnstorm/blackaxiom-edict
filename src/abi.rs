//! Versioned C ABI for EDICT (Addendum 01 E12.1 ED-A024, ED-AT-34): the native API of base section 21 and the
//! Addendum 01 E12.1 operations, with opaque handles, explicit buffer ownership, fixed-width status codes and no
//! panic crossing the boundary. `include/edict_sdk.h` is its C declaration.
//!
//! Every operation takes and gives the JSON-compatible contract of base section 5.2 (UTF-8, canonical encoding):
//! a request is a borrowed view, and a result is a buffer the library allocates and the caller frees once with
//! [`edict_buffer_free`]. When the operation fails, its status is the error's fixed-width code (zero is success)
//! and its result buffer, when the caller passed one, holds the structured error of spec 21.2 (`status`,
//! `code`, `message`, `details`).
//!
//! Lifetime and threading rules (ED-A024: "Define thread safety and lifetime rules."):
//! - a view is read during the call only and never retained;
//! - a buffer belongs to the caller from the call that wrote it until it is passed once to `edict_buffer_free`;
//! - a world handle (a branch is a world handle too) is released once, by `edict_destroy` or `edict_close`, and is
//!   not used after;
//! - one handle is not safe for concurrent use: the caller serializes the calls on it; different handles may be
//!   used from different threads at once;
//! - `edict_live_buffers` and `edict_live_handles` count what the caller holds, for a client's leak check.
//!
//! The encoders below (`tick_result_value` and the others) are the same JSON a Rust host gets by encoding the native
//! results, so a C client and a Rust client of one world see the same text.

use crate::branch::{Branch, BranchPolicy, BranchSource, SimulatedTaskResult};
use crate::{AdvanceResult, BoundaryResult, Content, TickResult, World, WorldConfig, WorldPackage};
use nexus::provider::{EventPage, ProjectionPage, ValidationResult};
use nexus::{json, ErrorCode, Intent, NexusError, Observer, Provider, Result, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};

/// Version 2: the section 21 and E12.1 operations, a result or error buffer on each, and `edict_restore` taking the
/// content its checkpoint was written under. Version 1 had eight operations and restored with empty content.
pub const EDICT_ABI_VERSION: u32 = 2;
pub const EDICT_OK: i32 = 0;
/// The status of `INVALID_SCHEMA`: an argument that is missing or malformed.
pub const EDICT_INVALID_ARGUMENT: i32 = 1;
pub const EDICT_INTERNAL_ERROR: i32 = 99;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EdictView {
    pub data: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EdictBuffer {
    pub data: *mut u8,
    pub len: usize,
}

static LIVE_BUFFERS: AtomicI64 = AtomicI64::new(0);
static LIVE_HANDLES: AtomicI64 = AtomicI64::new(0);

impl EdictBuffer {
    fn empty() -> Self {
        EdictBuffer { data: std::ptr::null_mut(), len: 0 }
    }
    fn from_string(s: String) -> Self {
        let mut b = s.into_bytes().into_boxed_slice();
        let len = b.len();
        let data = b.as_mut_ptr();
        std::mem::forget(b);
        LIVE_BUFFERS.fetch_add(1, Ordering::SeqCst);
        EdictBuffer { data, len }
    }
}

/// What a handle holds: a world, or an analysis branch of one (E10.1), which runs its own world.
pub enum Handle {
    World(World),
    Branch(Branch),
}

pub struct EdictWorld {
    pub inner: Handle,
}

impl EdictWorld {
    fn new(inner: Handle) -> *mut EdictWorld {
        LIVE_HANDLES.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(EdictWorld { inner }))
    }
    pub fn world(&self) -> &World {
        match &self.inner {
            Handle::World(w) => w,
            Handle::Branch(b) => b.world(),
        }
    }
    pub fn world_mut(&mut self) -> &mut World {
        match &mut self.inner {
            Handle::World(w) => w,
            Handle::Branch(b) => b.world_mut(),
        }
    }
}

// ------------------------------------------------------------------------------------------------ the JSON contract

/// Spec 21.2's structured error.
pub fn error_value(e: &NexusError) -> Value {
    Value::map([("status", "error".into()), ("code", e.code.as_str().into()), ("message", e.message.as_str().into()), ("details", e.details.clone())])
}

pub fn tick_result_value(r: &TickResult) -> Value {
    Value::map([
        ("tick", r.tick.into()),
        ("commands_executed", (r.commands_executed as i64).into()),
        ("events_committed", (r.events_committed as i64).into()),
        ("reactions_deferred", (r.reactions_deferred as i64).into()),
    ])
}

pub fn advance_result_value(r: &AdvanceResult) -> Value {
    Value::map([("tick", r.tick.into()), ("steps", (r.steps as i64).into()), ("complete", r.complete.into()), ("executed", (r.executed as i64).into())])
}

pub fn page_value(p: &ProjectionPage) -> Value {
    Value::map([("frontier", p.frontier.to_value()), ("items", Value::List(p.items.clone()))])
}

pub fn event_page_value(p: &EventPage) -> Value {
    Value::map([("events", Value::List(p.events.iter().map(nexus::Event::to_value).collect())), ("next_cursor", (p.next_cursor as i64).into()), ("frontier", p.frontier.to_value())])
}

pub fn boundary_result_value(r: &BoundaryResult) -> Value {
    let strs = |l: &[String]| Value::List(l.iter().map(|s| s.as_str().into()).collect());
    Value::map([
        ("tick", r.tick.into()),
        ("revision_before", (r.revision_before as i64).into()),
        ("revision", (r.revision as i64).into()),
        ("receipts", Value::List(r.receipts.iter().map(nexus::Receipt::to_value).collect())),
        ("events", strs(&r.events)),
        ("steps", (r.steps as i64).into()),
        ("complete", r.complete.into()),
        ("waiting", strs(&r.waiting)),
    ])
}

pub fn lease_value(l: &nexus::Lease) -> Value {
    Value::map([("scope", l.scope.as_str().into()), ("holder", l.holder.as_str().into()), ("epoch", (l.epoch as i64).into()), ("active", l.active.into())])
}

pub fn validation_value(v: &ValidationResult) -> Value {
    Value::map([("ok", v.ok.into()), ("code", v.code.map_or(Value::Null, |c| c.as_str().into())), ("message", v.message.as_str().into())])
}

/// The observer a request names (`{"id", "unrestricted", "policies"}`); an empty request is the host, unrestricted.
pub fn observer_of(v: &Value) -> Result<Observer> {
    match v {
        Value::Null => Ok(Observer::unrestricted("host")),
        Value::Map(m) if m.is_empty() => Ok(Observer::unrestricted("host")),
        _ => Observer::from_value(v),
    }
}

/// The world a configuration describes, with the content it runs: a world package (`format: edict.world_package`,
/// which is validated and whose setup runs), or `{world_id, seed, profile?, resources?, content?}`.
pub fn world_from_config(v: &Value) -> Result<World> {
    if v.get("format").is_some() {
        return WorldPackage::from_value(v)?.instantiate(false);
    }
    let (cfg, content) = config_and_content(v)?;
    World::create(cfg, content)
}

/// The configuration and content a configuration describes, for a creation or a restore.
pub fn config_and_content(v: &Value) -> Result<(WorldConfig, Content)> {
    if v.get("format").is_some() {
        let p = WorldPackage::from_value(v)?;
        return Ok((p.config(), p.content.clone()));
    }
    let id = v.get("world_id").and_then(Value::as_str).unwrap_or("world");
    let seed = v.get("seed").and_then(Value::as_int).unwrap_or(1) as u64;
    let mut cfg = WorldConfig::new(id, seed);
    if let Some(p) = v.get("profile").and_then(Value::as_str) {
        cfg.profile = crate::DomainProfile::parse(p).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("unknown profile {p:?}")))?;
    }
    let mut content = match v.get("content") {
        Some(m) => Content::from_manifest(m)?,
        None => Content::new(),
    };
    for r in v.get("resources").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        let r = r.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "resources must hold strings"))?;
        if !content.resources.contains(&r.to_string()) {
            content.add_resource(r)?;
        }
    }
    Ok((cfg, content))
}

fn parse(bytes: &[u8]) -> Result<Value> {
    if bytes.is_empty() {
        Ok(Value::Null)
    } else {
        json::parse_bytes(bytes)
    }
}

/// A journal read (`edict_read_events`): `{after, through?, filter?, observer?, limit?, scope?}`.
pub struct EventsRequest {
    pub scope: String,
    pub after: u64,
    pub through: Option<u64>,
    pub filter: nexus::EventFilter,
    pub observer: Observer,
    pub limit: usize,
}

impl EventsRequest {
    pub fn from_value(r: &Value) -> Result<EventsRequest> {
        let int = |k: &str| r.get(k).and_then(Value::as_int);
        let filter = match r.get("filter") {
            Some(f) => nexus::EventFilter {
                min_tick: f.get("min_tick").and_then(Value::as_int),
                max_tick: f.get("max_tick").and_then(Value::as_int),
                entity_id: f.get("entity_id").and_then(Value::as_str).map(str::to_string),
                event_type: f.get("event_type").and_then(Value::as_str).map(str::to_string),
                correlation_id: f.get("correlation_id").and_then(Value::as_str).map(str::to_string),
            },
            None => nexus::EventFilter::default(),
        };
        Ok(EventsRequest {
            scope: r.get("scope").and_then(Value::as_str).unwrap_or("world").to_string(),
            after: int("after").unwrap_or(0).max(0) as u64,
            through: int("through").map(|t| t.max(0) as u64),
            filter,
            observer: observer_of(r.get("observer").unwrap_or(&Value::Null))?,
            limit: int("limit").unwrap_or(1000).max(0) as usize,
        })
    }
}

/// Where a branch request starts (`edict_create_branch`): `"current"`, `{"tick": n}` or `{"checkpoint": {...}}`.
pub fn branch_source(r: &Value) -> BranchSource<'_> {
    let src = r.get("source");
    if let Some(t) = src.and_then(|s| s.get("tick")).and_then(Value::as_int) {
        BranchSource::Frontier(t)
    } else if let Some(cp) = src.and_then(|s| s.get("checkpoint")) {
        BranchSource::Checkpoint(cp)
    } else {
        BranchSource::Current
    }
}

// ------------------------------------------------------------------------------------------------ the boundary

unsafe fn view_bytes<'a>(v: EdictView) -> std::result::Result<&'a [u8], i32> {
    if v.data.is_null() && v.len != 0 {
        return Err(EDICT_INVALID_ARGUMENT);
    }
    Ok(if v.len == 0 { &[] } else { std::slice::from_raw_parts(v.data, v.len) })
}

/// Runs `f` behind the boundary: no panic crosses it, and the result or the error goes to `out` when it is given.
unsafe fn call(out: *mut EdictBuffer, f: impl FnOnce() -> Result<Value>) -> i32 {
    if !out.is_null() {
        *out = EdictBuffer::empty();
    }
    let (status, value) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => (EDICT_OK, v),
        Ok(Err(e)) => (e.code.abi_status(), error_value(&e)),
        Err(_) => (EDICT_INTERNAL_ERROR, error_value(&NexusError::new(ErrorCode::Internal, "a panic was stopped at the ABI boundary"))),
    };
    if !out.is_null() {
        *out = EdictBuffer::from_string(json::encode(&value));
    }
    status
}

/// [`call`] on the world of a handle.
unsafe fn on_world(w: *mut EdictWorld, out: *mut EdictBuffer, f: impl FnOnce(&mut EdictWorld) -> Result<Value>) -> i32 {
    if w.is_null() {
        if !out.is_null() {
            *out = EdictBuffer::empty();
        }
        return EDICT_INVALID_ARGUMENT;
    }
    call(out, || f(&mut *w))
}

/// [`call`] on a handle with one request view.
unsafe fn with_request(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer, f: impl FnOnce(&mut EdictWorld, Value) -> Result<Value>) -> i32 {
    let bytes = match view_bytes(request) {
        Ok(b) => b,
        Err(c) => return c,
    };
    on_world(w, out, |h| f(h, parse(bytes)?))
}

/// Creates a handle from a creation's result.
unsafe fn make_handle(world_out: *mut *mut EdictWorld, out: *mut EdictBuffer, f: impl FnOnce() -> Result<Handle>) -> i32 {
    if world_out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *world_out = std::ptr::null_mut();
    let mut made = None;
    let status = call(out, || {
        let h = f()?;
        let v = Value::map([("frontier", match &h {
            Handle::World(w) => w.frontier().to_value(),
            Handle::Branch(b) => b.world().frontier().to_value(),
        })]);
        made = Some(h);
        Ok(v)
    });
    if let Some(h) = made {
        *world_out = EdictWorld::new(h);
    }
    status
}

#[no_mangle]
pub extern "C" fn edict_abi_version() -> u32 {
    EDICT_ABI_VERSION
}

/// Spec 21 `validate_content`: validates a world package (its content, setup and hash) without creating a world.
#[no_mangle]
pub unsafe extern "C" fn edict_validate_content(package: EdictView, out: *mut EdictBuffer) -> i32 {
    let bytes = match view_bytes(package) {
        Ok(b) => b,
        Err(c) => return c,
    };
    call(out, || {
        let p = WorldPackage::from_value(&parse(bytes)?)?;
        Ok(Value::map([("valid", true.into()), ("package_hash", p.package_hash().into()), ("content_hash", p.content.manifest_hash().into())]))
    })
}

/// Spec 21 `create_world`: a world from a configuration or a world package (see [`world_from_config`]).
#[no_mangle]
pub unsafe extern "C" fn edict_create(config: EdictView, world_out: *mut *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    let bytes = match view_bytes(config) {
        Ok(b) => b,
        Err(c) => return c,
    };
    make_handle(world_out, out, || Ok(Handle::World(world_from_config(&parse(bytes)?)?)))
}

/// Spec 21 `restore_world`: a world from a checkpoint and the compatible content its configuration names.
#[no_mangle]
pub unsafe extern "C" fn edict_restore(config: EdictView, checkpoint: EdictView, world_out: *mut *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    let (cb, kb) = match (view_bytes(config), view_bytes(checkpoint)) {
        (Ok(c), Ok(k)) => (c, k),
        (Err(c), _) | (_, Err(c)) => return c,
    };
    make_handle(world_out, out, || {
        let (cfg, content) = config_and_content(&parse(cb)?)?;
        Ok(Handle::World(World::restore(cfg, content, &parse(kb)?)?))
    })
}

/// Spec 21 `submit_command`: the command's receipt.
#[no_mangle]
pub unsafe extern "C" fn edict_submit(w: *mut EdictWorld, command: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, command, out, |h, v| Ok(h.world_mut().submit_command(&Intent::from_value(&v)?)?.to_value()))
}

/// Spec 21 `step`: the tick result.
#[no_mangle]
pub unsafe extern "C" fn edict_step(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| Ok(tick_result_value(&h.world_mut().step()?)))
}

/// Spec 21 `advance_to`: the advance result. A negative work limit is none. A branch answers its open tasks from
/// its declared results as it advances (E10.1).
#[no_mangle]
pub unsafe extern "C" fn edict_advance_to(w: *mut EdictWorld, target_tick: i64, work_limit: i64, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| match &mut h.inner {
        Handle::World(world) => Ok(advance_result_value(&world.advance_to(target_tick, (work_limit >= 0).then_some(work_limit as u64))?)),
        Handle::Branch(b) => {
            let tick = b.advance_to(target_tick)?;
            Ok(Value::map([("tick", tick.into()), ("complete", (tick == target_tick).into())]))
        }
    })
}

/// Spec 21 `query`: a projection page for an observer (an empty observer is the host, unrestricted).
#[no_mangle]
pub unsafe extern "C" fn edict_query(w: *mut EdictWorld, query: EdictView, observer: EdictView, out: *mut EdictBuffer) -> i32 {
    let ob = match view_bytes(observer) {
        Ok(b) => b,
        Err(c) => return c,
    };
    with_request(w, query, out, |h, q| Ok(page_value(&h.world().query(&q, &observer_of(&parse(ob)?)?)?)))
}

/// Spec 21 `read_events`: `{after, through?, filter?, observer?, limit?, scope?}`, an event page.
#[no_mangle]
pub unsafe extern "C" fn edict_read_events(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let q = EventsRequest::from_value(&r)?;
        Ok(event_page_value(&h.world().read_events(&q.scope, q.after, q.through, &q.filter, &q.observer, q.limit)?))
    })
}

/// Spec 21 `read_pending_tasks`: `{kind?}`, the open external tasks.
#[no_mangle]
pub unsafe extern "C" fn edict_read_pending_tasks(w: *mut EdictWorld, filter: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, filter, out, |h, f| Ok(Value::List(h.world().read_pending_tasks(f.get("kind").and_then(Value::as_str)))))
}

/// Spec 21 `export_checkpoint`.
#[no_mangle]
pub unsafe extern "C" fn edict_checkpoint(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| Ok(h.world().export_checkpoint()))
}

/// Spec 21 `get_state_hash`: the hash as a JSON string.
#[no_mangle]
pub unsafe extern "C" fn edict_state_hash(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| Ok(h.world().state_hash().into()))
}

/// E12.1 `describe`: versions, capabilities, schemas and authority scopes.
#[no_mangle]
pub unsafe extern "C" fn edict_describe(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| Ok(Provider::describe(h.world()).to_value()))
}

/// E12.1 `get_frontier`: the committed revision, event cursor and tick.
#[no_mangle]
pub unsafe extern "C" fn edict_get_frontier(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    on_world(w, out, |h| Ok(h.world().frontier().to_value()))
}

/// E12.1 `get_command_status`: the receipt of an operation id (the view is the id's text).
#[no_mangle]
pub unsafe extern "C" fn edict_command_status(w: *mut EdictWorld, operation_id: EdictView, out: *mut EdictBuffer) -> i32 {
    let id = match view_bytes(operation_id) {
        Ok(b) => String::from_utf8_lossy(b).to_string(),
        Err(c) => return c,
    };
    on_world(w, out, |h| Ok(h.world().command_status(&id)?.to_value()))
}

/// Cancels a queued command (NEXUS contract `cancel`): `{operation_id, reason?}`, the cancelled receipt.
#[no_mangle]
pub unsafe extern "C" fn edict_cancel_command(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let id = r.get("operation_id").and_then(Value::as_str).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "cancel names an operation_id"))?;
        Ok(h.world_mut().cancel_command(id, r.get("reason").and_then(Value::as_str).unwrap_or(""))?.to_value())
    })
}

/// E12.1 `validate_operation`: whether a proposal would be admitted now; reserves and commits nothing.
#[no_mangle]
pub unsafe extern "C" fn edict_validate_operation(w: *mut EdictWorld, intent: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, intent, out, |h, v| Ok(validation_value(&Provider::validate(h.world(), &Intent::from_value(&v)?)?)))
}

/// E12.1 `resolve_boundary`: `{requests, work_limit?}`, the boundary's result and continuation status.
#[no_mangle]
pub unsafe extern "C" fn edict_resolve_boundary(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let requests = r.get("requests").and_then(Value::as_list).map(|l| l.iter().map(Intent::from_value).collect::<Result<Vec<_>>>()).transpose()?.unwrap_or_default();
        let limit = r.get("work_limit").and_then(Value::as_int).map(|l| l as u64);
        Ok(boundary_result_value(&h.world_mut().resolve_boundary(&requests, limit)?))
    })
}

/// E12.1 `read_windows`: the procedure windows an observer may read.
#[no_mangle]
pub unsafe extern "C" fn edict_read_windows(w: *mut EdictWorld, observer: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, observer, out, |h, o| Ok(Value::List(h.world().read_windows(&observer_of(&o)?))))
}

/// E12.1 `read_pending_operations`: the pending operation records an observer may read.
#[no_mangle]
pub unsafe extern "C" fn edict_read_pending_operations(w: *mut EdictWorld, observer: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, observer, out, |h, o| Ok(Value::List(h.world().read_pending_operations(&observer_of(&o)?))))
}

/// E12.1 enumerate_operations: {actor, observer}, the observer-scoped candidates of the actor (ED-A019).
#[no_mangle]
pub unsafe extern "C" fn edict_enumerate_operations(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let observer = observer_of(r.get("observer").unwrap_or(&Value::Null))?;
        let actor = r.get("actor").and_then(Value::as_str).ok_or_else(|| crate::state::bad("the request names the actor"))?.to_string();
        Ok(Value::List(h.world().enumerate_operations(&actor, &observer)?))
    })
}

/// E12.1 `register_decision_provider`: `{scope, provider}`, the lease granted.
#[no_mangle]
pub unsafe extern "C" fn edict_register_decision_provider(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let (scope, provider) = scope_and_provider(&r)?;
        Ok(lease_value(&h.world_mut().register_decision_provider(&scope, &provider)?))
    })
}

/// E12.1 `transfer_decision_authority`: `{scope, provider}`, the new lease (its epoch is higher).
#[no_mangle]
pub unsafe extern "C" fn edict_transfer_decision_authority(w: *mut EdictWorld, request: EdictView, out: *mut EdictBuffer) -> i32 {
    with_request(w, request, out, |h, r| {
        let (scope, provider) = scope_and_provider(&r)?;
        Ok(lease_value(&h.world_mut().transfer_decision_authority(&scope, &provider)?))
    })
}

fn scope_and_provider(r: &Value) -> Result<(String, String)> {
    let text = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("the request names a {k}")));
    Ok((text("scope")?, text("provider")?))
}

/// The branch policy a request describes: `{model_version?, seed?, task_results?}`.
pub fn branch_policy(r: &Value) -> Result<BranchPolicy> {
    let mut task_results = Vec::new();
    for t in r.get("task_results").and_then(Value::as_list).map(|l| &l[..]).unwrap_or(&[]) {
        task_results.push(SimulatedTaskResult {
            kind: t.get("kind").and_then(Value::as_str).unwrap_or("").to_string(),
            subject: t.get("subject").and_then(Value::as_str).map(str::to_string),
            request: t.get("request").cloned().unwrap_or(Value::Null),
            result: t.get("result").cloned().unwrap_or(Value::Null),
        });
    }
    Ok(BranchPolicy { model_version: r.get("model_version").and_then(Value::as_str).unwrap_or("").to_string(), seed: r.get("seed").and_then(Value::as_int).map(|s| s as u64), task_results })
}

/// E12.1 `create_branch`: `{source: "current" | {"tick": n} | {"checkpoint": ...}, model_version?, seed?,
/// task_results?}`, a new handle on an isolated branch of the world. Closing it (`edict_close`) is `close_branch`.
#[no_mangle]
pub unsafe extern "C" fn edict_create_branch(w: *mut EdictWorld, request: EdictView, branch_out: *mut *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    if w.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    let bytes = match view_bytes(request) {
        Ok(b) => b,
        Err(c) => return c,
    };
    let source_world = &*w;
    make_handle(branch_out, out, || {
        let r = parse(bytes)?;
        Ok(Handle::Branch(source_world.world().create_branch(branch_source(&r), branch_policy(&r)?)?))
    })
}

/// Spec 21 `close_world` and E12.1 `close_branch`: releases the handle and gives what it was (a world's close
/// result, or what a branch did). The handle is not used after.
#[no_mangle]
pub unsafe extern "C" fn edict_close(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    if w.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    let handle = Box::from_raw(w);
    LIVE_HANDLES.fetch_sub(1, Ordering::SeqCst);
    call(out, move || {
        Ok(match handle.inner {
            Handle::World(world) => world.close(),
            Handle::Branch(b) => World::close_branch(b),
        })
    })
}

/// Releases a handle without a result.
#[no_mangle]
pub unsafe extern "C" fn edict_destroy(w: *mut EdictWorld) {
    if !w.is_null() {
        LIVE_HANDLES.fetch_sub(1, Ordering::SeqCst);
        drop(Box::from_raw(w));
    }
}

/// Frees a buffer the library wrote. Freeing an empty buffer does nothing.
#[no_mangle]
pub unsafe extern "C" fn edict_buffer_free(buffer: EdictBuffer) {
    if !buffer.data.is_null() {
        LIVE_BUFFERS.fetch_sub(1, Ordering::SeqCst);
        let slice = std::ptr::slice_from_raw_parts_mut(buffer.data, buffer.len);
        drop(Box::from_raw(slice));
    }
}

/// The buffers the library has written and not yet seen freed, in this process.
#[no_mangle]
pub extern "C" fn edict_live_buffers() -> i64 {
    LIVE_BUFFERS.load(Ordering::SeqCst)
}

/// The handles created and not yet released, in this process.
#[no_mangle]
pub extern "C" fn edict_live_handles() -> i64 {
    LIVE_HANDLES.load(Ordering::SeqCst)
}
