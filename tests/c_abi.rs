//! Addendum 01 ED-AT-34, "Native interface: Independent host clients observe equivalent semantics and correct buffer
//! lifetimes.", and ED-A024: "Expose the native API through a versioned C ABI with opaque handles and explicit
//! buffer ownership. Use fixed-width status codes. Prevent exceptions from crossing the ABI. Define thread safety and
//! lifetime rules."
//!
//! A C program (`tests/c/abi_client.c`), compiled here against `include/edict_sdk.h` and linked to the EDICT
//! library, runs a script of the base section 21 and Addendum 01 E12.1 operations through the ABI. The same script
//! runs through EDICT's Rust API in this process. Every line the C client prints (the operation, its status and the
//! result or error text) equals the Rust client's, including the receipts and the state hashes, and the C client
//! ends with no buffer and no handle held.
//!
//! The C compiler is `EDICT_CC` when set, else `clang`, else `cc`. The test fails, and does not skip, without one.

use edict::abi::{self, Handle};
use edict::{World, WorldPackage};
use nexus::{json, ErrorCode, Intent, Provider, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const PACKAGE: &str = r#"{"format": "edict.world_package", "format_version": 1, "package_id": "abi:pack", "version": "1.0.0",
 "world": {"world_id": "abi", "seed": 9, "profile": "persistent_society"},
 "content": {
   "resources": ["abi:coin", "abi:spark"],
   "rules": [{"id": "abi:on_move", "trigger": "resource.transferred", "effects": [{"type": "core:emit", "args": {"event_type": "abi:moved"}}]}],
   "actions": [{"id": "abi:strike", "command": "core:emit"}],
   "procedures": [{"id": "abi:turn", "selection": "sequential", "order": "fifo",
     "steps": [{"id": "main", "operations": [{"action": "abi:strike", "cost": [{"resource": "abi:spark", "quantity": 1}], "cost_policy": "reserve"}]}]}]
 },
 "setup": [
   {"operation_id": "s:1", "issuer_id": "host:setup", "action_type": "core:create_individual", "schema_version": 1, "parameters": {"id": "person:a", "display_name": "A"}},
   {"operation_id": "s:2", "issuer_id": "host:setup", "action_type": "core:create_individual", "schema_version": 1, "parameters": {"id": "person:b", "display_name": "B"}},
   {"operation_id": "s:3", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:a", "owner": "person:a"}},
   {"operation_id": "s:4", "issuer_id": "host:setup", "action_type": "core:create_account", "schema_version": 1, "parameters": {"id": "acct:b", "owner": "person:b"}},
   {"operation_id": "s:5", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "abi:coin", "quantity": 10}},
   {"operation_id": "s:6", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:b", "resource": "abi:coin", "quantity": 10}},
   {"operation_id": "s:7", "issuer_id": "host:setup", "action_type": "core:produce", "schema_version": 1, "parameters": {"account": "acct:a", "resource": "abi:spark", "quantity": 3}}
 ]}"#;

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Value {
    Intent { operation_id: id.into(), issuer_id: "host:gen".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }.to_value()
}

fn with(mut v: Value, k: &str, x: Value) -> Value {
    if let Value::Map(m) = &mut v {
        m.insert(k.into(), x);
    }
    v
}

fn transfer(id: &str, q: i64) -> Value {
    cmd(id, "core:transfer", Value::map([("from", s("acct:a")), ("to", s("acct:b")), ("resource", s("abi:coin")), ("quantity", q.into())]))
}

fn boundary(requests: Vec<Value>) -> Value {
    Value::map([("requests", Value::List(requests))])
}

/// The script both clients run: (operation, arguments). Arguments are JSON text, or a number, or an id.
fn script() -> Vec<(&'static str, Vec<String>)> {
    let e = |v: Value| json::encode(&v);
    let pkg = json::encode(&json::parse(PACKAGE).unwrap());
    let b_obs = e(Value::map([("id", s("person:b")), ("policies", Value::List(vec![]))]));
    let open = cmd("win:1", "core:open_window", Value::map([("id", s("win:1")), ("procedure", s("abi:turn")), ("actors", Value::List(vec![s("person:a"), s("person:b")]))]));
    let mut strike = cmd("op:1", "core:submit_operation", Value::map([("id", s("op:1")), ("window", s("win:1")), ("actor", s("person:a")), ("operation", s("abi:strike")), ("account", s("acct:a"))]));
    strike = with(with(strike, "issuer_id", s("host:other")), "execution_epoch", 2.into());
    let pass = |id: &str, who: &str| {
        let mut p = cmd(id, "core:pass_window", Value::map([("window", s("win:1")), ("actor", s(who))]));
        if who == "person:a" {
            p = with(with(p, "issuer_id", s("host:other")), "execution_epoch", 2.into());
        }
        p
    };
    let unauth_pass = cmd("p:unauth", "core:pass_window", Value::map([("window", s("win:1")), ("actor", s("person:a"))]));
    let mut actor = with(cmd("h:act", "core:emit", Value::map([("event_type", s("abi:acted"))])), "actor_ref", s("person:a"));
    actor = with(actor, "issuer_id", s("host:gen"));
    let mut later = transfer("h:4", 1);
    later = with(later, "effective_tick", 9.into());
    let balance = |acct: &str| e(Value::map([("kind", s("balance")), ("account", s(acct)), ("resource", s("abi:coin"))]));
    vec![
        ("abi_version", vec![]),
        ("validate_content", vec![pkg.clone()]),
        ("validate_content", vec![e(Value::map([("format", s("edict.world_package"))]))]),
        ("create", vec![pkg.clone()]),
        ("describe", vec![]),
        ("frontier", vec![]),
        ("hash", vec![]),
        ("submit", vec![e(transfer("h:1", 4))]),
        ("submit", vec![e(transfer("h:1", 4))]),
        ("submit", vec![e(transfer("h:1", 5))]),
        ("submit", vec![e(cmd("h:2", "core:consume", Value::map([("account", s("acct:a")), ("resource", s("abi:coin")), ("quantity", 100.into())])))]),
        ("submit", vec!["{not json".into()]),
        ("submit", vec![e(cmd("h:3", "core:create_external_task", Value::map([("id", s("task:1")), ("kind", s("abi:fetch"))])))]),
        ("validate", vec![e(transfer("h:v", 2))]),
        ("validate", vec![e(cmd("h:v2", "abi:no_such", Value::map([])))]),
        ("step", vec![]),
        ("status", vec!["h:1".into()]),
        ("status", vec!["h:2".into()]),
        ("status", vec!["h:none".into()]),
        ("tasks", vec![e(Value::map([]))]),
        ("tasks", vec![e(Value::map([("kind", s("abi:other"))]))]),
        ("query", vec![balance("acct:a"), String::new()]),
        ("query", vec![balance("acct:b"), b_obs.clone()]),
        ("query", vec![e(Value::map([("kind", s("no_such_query"))])), String::new()]),
        ("events", vec![e(Value::map([("after", 0.into()), ("filter", Value::map([("event_type", s("resource.transferred"))])), ("limit", 50.into())]))]),
        ("events", vec![e(Value::map([("after", 0.into()), ("observer", json::parse(&b_obs).unwrap()), ("limit", 5.into())]))]),
        ("submit", vec![e(later)]),
        ("cancel", vec![e(Value::map([("operation_id", s("h:4")), ("reason", s("no longer"))]))]),
        ("cancel", vec![e(Value::map([("operation_id", s("h:4"))]))]),
        ("advance", vec!["8".into(), "3".into()]),
        ("advance", vec!["8".into(), "-1".into()]),
        ("register", vec![e(Value::map([("scope", s("person:a")), ("provider", s("host:ui"))]))]),
        ("submit", vec![e(actor)]),
        ("transfer", vec![e(Value::map([("scope", s("person:a")), ("provider", s("host:other"))]))]),
        ("boundary", vec![e(boundary(vec![open]))]),
        ("boundary", vec![e(boundary(vec![unauth_pass]))]),
        ("boundary", vec![e(boundary(vec![strike]))]),
        ("windows", vec![String::new()]),
        ("pending_ops", vec![b_obs.clone()]),
        ("enumerate", vec![e(Value::map([("actor", s("person:a")), ("observer", nexus::json::parse(&b_obs).unwrap())]))]),
        ("query", vec![e(Value::map([("kind", s("balance")), ("account", s("acct:a")), ("resource", s("abi:spark"))])), String::new()]),
        ("boundary", vec![e(boundary(vec![pass("p:1", "person:a"), pass("p:2", "person:b")]))]),
        ("boundary", vec![e(boundary(vec![cmd("x:1", "core:produce", Value::map([]))]))]),
        ("checkpoint", vec![]),
        ("restore", vec![]),
        ("hash", vec![]),
        ("frontier", vec![]),
        ("branch", vec![e(Value::map([("source", s("current")), ("model_version", s("m1"))]))]),
        ("submit", vec![e(cmd("br:1", "core:produce", Value::map([("account", s("acct:b")), ("resource", s("abi:coin")), ("quantity", 50.into())])))]),
        ("step", vec![]),
        ("hash", vec![]),
        ("query", vec![balance("acct:b"), String::new()]),
        ("close", vec![]),
        ("hash", vec![]),
        ("query", vec![balance("acct:b"), String::new()]),
        // The world was restored at tick 8: an earlier frontier is no longer available.
        ("branch", vec![e(Value::map([("source", Value::map([("tick", 3.into())]))]))]),
        ("step", vec![]),
        ("step", vec![]),
        ("branch", vec![e(Value::map([("source", Value::map([("tick", 9.into())])), ("seed", 5.into())]))]),
        ("hash", vec![]),
        ("advance", vec!["12".into(), "-1".into()]),
        ("close", vec![]),
        ("step", vec![]),
        ("hash", vec![]),
        ("events", vec![e(Value::map([("after", 20.into()), ("limit", 100.into())]))]),
        ("close", vec![]),
        ("leaks", vec![]),
    ]
}

/// The Rust client: the same script through EDICT's Rust API, printing what the C client prints.
fn run_rust(script: &[(&str, Vec<String>)]) -> Vec<String> {
    let mut handles: Vec<Handle> = Vec::new();
    let mut config = Value::Null;
    let mut out = Vec::new();
    let parse = |t: &str| if t.is_empty() { Ok(Value::Null) } else { json::parse(t) };
    for (op, args) in script {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let result: nexus::Result<Value> = (|| -> nexus::Result<Value> {
            macro_rules! w {
                () => {
                    top(&mut handles)
                };
            }
            Ok(match *op {
                "abi_version" => (abi::EDICT_ABI_VERSION as i64).into(),
                "validate_content" => {
                    let p = WorldPackage::from_value(&parse(&arg(0))?)?;
                    Value::map([("valid", true.into()), ("package_hash", p.package_hash().into()), ("content_hash", p.content.manifest_hash().into())])
                }
                "create" => {
                    let c = parse(&arg(0))?;
                    let wd = abi::world_from_config(&c)?;
                    let v = Value::map([("frontier", wd.frontier().to_value())]);
                    handles.push(Handle::World(wd));
                    config = c;
                    v
                }
                "submit" => w!().submit_command(&Intent::from_value(&parse(&arg(0))?)?)?.to_value(),
                "step" => abi::tick_result_value(&w!().step()?),
                "advance" => {
                    let (target, limit): (i64, i64) = (arg(0).parse().unwrap(), arg(1).parse().unwrap());
                    match handles.last_mut().unwrap() {
                        Handle::World(wd) => abi::advance_result_value(&wd.advance_to(target, (limit >= 0).then_some(limit as u64))?),
                        Handle::Branch(b) => {
                            let t = b.advance_to(target)?;
                            Value::map([("tick", t.into()), ("complete", (t == target).into())])
                        }
                    }
                }
                "query" => abi::page_value(&w!().query(&parse(&arg(0))?, &abi::observer_of(&parse(&arg(1))?)?)?),
                "events" => {
                    let q = abi::EventsRequest::from_value(&parse(&arg(0))?)?;
                    abi::event_page_value(&w!().read_events(&q.scope, q.after, q.through, &q.filter, &q.observer, q.limit)?)
                }
                "tasks" => Value::List(w!().read_pending_tasks(parse(&arg(0))?.get("kind").and_then(Value::as_str))),
                "boundary" => {
                    let r = parse(&arg(0))?;
                    let requests = r.get("requests").and_then(Value::as_list).map(|l| l.iter().map(Intent::from_value).collect::<nexus::Result<Vec<_>>>()).transpose()?.unwrap_or_default();
                    abi::boundary_result_value(&w!().resolve_boundary(&requests, r.get("work_limit").and_then(Value::as_int).map(|l| l as u64))?)
                }
                "status" => w!().command_status(&arg(0))?.to_value(),
                "cancel" => {
                    let r = parse(&arg(0))?;
                    w!().cancel_command(r.get("operation_id").and_then(Value::as_str).unwrap(), r.get("reason").and_then(Value::as_str).unwrap_or(""))?.to_value()
                }
                "validate" => abi::validation_value(&Provider::validate(w!(), &Intent::from_value(&parse(&arg(0))?)?)?),
                "describe" => Provider::describe(w!()).to_value(),
                "frontier" => w!().frontier().to_value(),
                "hash" => w!().state_hash().into(),
                "checkpoint" => w!().export_checkpoint(),
                "windows" => Value::List(w!().read_windows(&abi::observer_of(&parse(&arg(0))?)?)),
                "pending_ops" => Value::List(w!().read_pending_operations(&abi::observer_of(&parse(&arg(0))?)?)),
                "enumerate" => {
                    let r = parse(&arg(0))?;
                    Value::List(w!().enumerate_operations(r.get("actor").and_then(Value::as_str).unwrap(), &abi::observer_of(r.get("observer").unwrap_or(&Value::Null))?)?)
                }
                "register" => {
                    let r = parse(&arg(0))?;
                    abi::lease_value(&w!().register_decision_provider(r.get("scope").and_then(Value::as_str).unwrap(), r.get("provider").and_then(Value::as_str).unwrap())?)
                }
                "transfer" => {
                    let r = parse(&arg(0))?;
                    abi::lease_value(&w!().transfer_decision_authority(r.get("scope").and_then(Value::as_str).unwrap(), r.get("provider").and_then(Value::as_str).unwrap())?)
                }
                "restore" => {
                    let cp = w!().export_checkpoint();
                    handles.pop();
                    let (cfg, content) = abi::config_and_content(&config)?;
                    let wd = World::restore(cfg, content, &cp)?;
                    let v = Value::map([("frontier", wd.frontier().to_value())]);
                    handles.push(Handle::World(wd));
                    v
                }
                "branch" => {
                    let r = parse(&arg(0))?;
                    let b = w!().create_branch(abi::branch_source(&r), abi::branch_policy(&r)?)?;
                    let v = Value::map([("frontier", b.world().frontier().to_value())]);
                    handles.push(Handle::Branch(b));
                    v
                }
                "close" => match handles.pop() {
                    Some(Handle::World(wd)) => wd.close(),
                    Some(Handle::Branch(b)) => World::close_branch(b),
                    None => return Err(nexus::NexusError::new(ErrorCode::InvalidSchema, "no handle to close")),
                },
                "leaks" => Value::map([("buffers", 0.into()), ("handles", 0.into())]),
                other => panic!("unknown operation {other}"),
            })
        })();
        let (status, text) = match result {
            Ok(v) if *op == "abi_version" => (0, v.as_int().unwrap().to_string()),
            Ok(v) => (0, json::encode(&v)),
            Err(e) => (e.code.abi_status(), json::encode(&abi::error_value(&e))),
        };
        out.push(format!("{op}\t{status}\t{text}"));
    }
    out
}

/// The world of the handle on top of the stack.
fn top(handles: &mut [Handle]) -> &mut World {
    match handles.last_mut().unwrap() {
        Handle::World(w) => w,
        Handle::Branch(b) => b.world_mut(),
    }
}

/// The file name of the EDICT library on this platform.
fn library_name() -> &'static str {
    if cfg!(windows) {
        "edict.dll"
    } else if cfg!(target_os = "macos") {
        "libedict.dylib"
    } else {
        "libedict.so"
    }
}

/// The directory that holds the EDICT library this test was built with, or `EDICT_LIB_DIR`.
///
/// `cargo test` builds the library's cdylib with the test but does not copy it up to `target/<profile>`; only
/// `cargo build` does. So the library is looked for where the build itself leaves it, under the nearest ancestor of
/// this test's executable that holds one: `deps/` (the classic layout), `build/blackaxiom-edict/<unit>/out/` (the
/// build-directory layout), and the profile directory itself. Of those, the most recently built is the one this
/// test run built; an older copy a past `cargo build` left in the profile directory is not preferred over it.
fn library_dir() -> PathBuf {
    if let Ok(d) = std::env::var("EDICT_LIB_DIR") {
        return PathBuf::from(d);
    }
    let exe = std::env::current_exe().unwrap();
    for d in exe.ancestors().skip(1) {
        let mut found: Vec<PathBuf> = [d.to_path_buf(), d.join("deps")].into_iter().map(|p| p.join(library_name())).filter(|p| p.is_file()).collect();
        if let Ok(units) = std::fs::read_dir(d.join("build").join(env!("CARGO_PKG_NAME"))) {
            found.extend(units.flatten().map(|u| u.path().join("out").join(library_name())).filter(|p| p.is_file()));
        }
        if let Some(newest) = found.into_iter().max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()) {
            return newest.parent().unwrap().to_path_buf();
        }
    }
    panic!("no {} built under any ancestor of {}", library_name(), exe.display())
}

/// Compiles the C client against the header and the library, beside a copy of the library, and returns its path.
fn build_client(dir: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib = library_dir();
    let exe = dir.join(if cfg!(windows) { "abi_client.exe" } else { "abi_client" });
    let compilers: Vec<String> = std::env::var("EDICT_CC").map(|c| vec![c]).unwrap_or_else(|_| vec!["clang".into(), "cc".into()]);
    let mut tried = Vec::new();
    for cc in &compilers {
        let mut c = Command::new(cc);
        c.arg(root.join("tests/c/abi_client.c")).arg("-I").arg(root.join("include")).arg("-o").arg(&exe);
        if cfg!(windows) {
            std::fs::copy(lib.join("edict.dll"), dir.join("edict.dll")).expect("the EDICT library is built beside this test (target/<profile>/edict.dll)");
            c.arg(lib.join("edict.dll.lib"));
        } else {
            std::fs::copy(lib.join(library_name()), dir.join(library_name())).unwrap();
            c.arg("-L").arg(dir).arg("-ledict").arg(format!("-Wl,-rpath,{}", dir.display()));
        }
        match c.output() {
            Ok(o) if o.status.success() => return exe,
            Ok(o) => tried.push(format!("{cc}: {}", String::from_utf8_lossy(&o.stderr))),
            Err(e) => tried.push(format!("{cc}: {e}")),
        }
    }
    panic!("no C compiler built the client (set EDICT_CC): {tried:?}");
}

#[test]
fn an_independent_c_client_sees_what_the_rust_client_sees_and_frees_every_buffer() {
    let dir = std::env::temp_dir().join(format!("edict_c_abi_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = build_client(&dir);
    let script = script();
    let text: String = script.iter().map(|(op, args)| std::iter::once(op.to_string()).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t") + "\n").collect();
    let path = dir.join("script.tsv");
    std::fs::write(&path, text).unwrap();
    let run = Command::new(&exe).arg(&path).current_dir(&dir).output().unwrap();
    assert!(run.status.success(), "the C client failed: {}", String::from_utf8_lossy(&run.stderr));
    let c_lines: Vec<String> = String::from_utf8(run.stdout).unwrap().lines().map(str::to_string).collect();
    let rust_lines = run_rust(&script);
    assert_eq!(c_lines.len(), script.len(), "one line per operation");
    for (i, (c, r)) in c_lines.iter().zip(&rust_lines).enumerate() {
        assert_eq!(c, r, "operation {i} ({}) differs between the C and the Rust client", script[i].0);
    }
    // What the script must have shown, on both sides.
    let status_of = |op: &str, n: usize| c_lines.iter().filter(|l| l.starts_with(&format!("{op}\t"))).nth(n).unwrap().split('\t').nth(1).unwrap().to_string();
    assert_eq!(c_lines[0], format!("abi_version\t0\t{}", abi::EDICT_ABI_VERSION));
    assert_eq!(status_of("validate_content", 1), ErrorCode::InvalidSchema.abi_status().to_string(), "an invalid package is refused with its code");
    assert_eq!(status_of("submit", 2), ErrorCode::DuplicateConflict.abi_status().to_string(), "an id reused with another payload");
    assert_eq!(status_of("status", 2), ErrorCode::UnknownReference.abi_status().to_string());
    assert_eq!(status_of("cancel", 1), ErrorCode::InvalidTransition.abi_status().to_string());
    assert!(c_lines.iter().any(|l| l.starts_with("submit\t0\t") && l.contains("NOT_AUTHORISED")), "the lease fence through the ABI");
    assert!(c_lines.iter().any(|l| l.starts_with("advance\t0\t") && l.contains("\"complete\":false")), "a work limit stops short");
    let hashes: Vec<&String> = c_lines.iter().filter(|l| l.starts_with("hash\t")).collect();
    // hash lines: 0 created, 1 restored, 2 the branch after its step, 3 the parent after the branch closed,
    // 4 the branch of tick 3, 5 the parent after its next step.
    assert_eq!(hashes.len(), 6);
    assert_ne!(hashes[2], hashes[1], "the branch changed its own world");
    assert_eq!(hashes[3], hashes[1], "and not its parent's");
    assert!(c_lines.iter().any(|l| l.starts_with("branch	11	")), "a frontier before the restore is STALE_CURSOR through the ABI");
    assert_eq!(c_lines.last().unwrap(), "leaks\t0\t{\"buffers\":0,\"handles\":0}", "the C client freed every buffer and released every handle");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The header's status codes are the library's: each error code's fixed-width status (`ErrorCode::abi_status`) is
/// the number the header defines for it, and the header's version is the library's.
#[test]
fn the_header_declares_the_librarys_status_codes_and_version() {
    let header = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("include/edict_sdk.h")).unwrap();
    let define = |name: &str| -> i64 {
        let line = header.lines().find(|l| l.split_whitespace().nth(1) == Some(name)).unwrap_or_else(|| panic!("{name} is not defined"));
        line.split_whitespace().nth(2).unwrap().trim_end_matches('u').parse().unwrap()
    };
    assert_eq!(define("EDICT_ABI_VERSION"), abi::EDICT_ABI_VERSION as i64);
    assert_eq!(define("EDICT_OK"), abi::EDICT_OK as i64);
    for code in [
        ErrorCode::InvalidSchema,
        ErrorCode::UnknownReference,
        ErrorCode::NotAuthorised,
        ErrorCode::PreconditionFailed,
        ErrorCode::InsufficientResource,
        ErrorCode::RevisionConflict,
        ErrorCode::DuplicateConflict,
        ErrorCode::InvalidTransition,
        ErrorCode::IncompatibleVersion,
        ErrorCode::WorkLimitReached,
        ErrorCode::StaleCursor,
        ErrorCode::HistoryGap,
        ErrorCode::ProviderUnavailable,
        ErrorCode::MissingCapability,
        ErrorCode::Unsupported,
    ] {
        assert_eq!(define(&format!("EDICT_{}", code.as_str())), code.abi_status() as i64, "{}", code.as_str());
    }
    assert_eq!(define("EDICT_INTERNAL_ERROR"), ErrorCode::Internal.abi_status() as i64);
}
