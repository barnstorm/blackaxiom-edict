//! Headless runner (spec 27).
//!
//! edict validate <content.json>                  validate rule content (JSON list of rules)
//! edict scenario [--seed N] [--ticks N] [--out FILE]   run exchange_network, print metrics, optionally export a checkpoint
//! edict batch --from N --to M [--ticks N]         run a seed range, one metrics line per seed
//! edict inspect <checkpoint> <collection> [id]    inspect records in a checkpoint
//! edict history <checkpoint> <event_id>           print the causal chain of an event
//! edict compare <checkpointA> <checkpointB>       compare state hashes
//! edict bench <individuals> [--ticks N]           benchmark scenario

use edict::{diagnostics, scenario, Content, World, WorldConfig};
use nexus::{json, Intent, Value};
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn num(args: &[String], name: &str, default: i64) -> i64 {
    arg(args, name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn load(path: &str) -> Result<World, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let cp = json::parse(&text).map_err(|e| e.message)?;
    let id = cp.get("world_id").and_then(Value::as_str).ok_or("checkpoint has no world_id")?.to_string();
    let seed = cp.get("state").and_then(|s| s.get("seed")).and_then(Value::as_int).unwrap_or(0) as u64;
    let cfg = WorldConfig::new(&id, seed);
    let content = if id == "exchange_network" { scenario::content() } else { Content::new() };
    let mut w = World::restore(cfg, content, &cp).map_err(|e| e.message)?;
    if id == "exchange_network" {
        w.attach_modules(scenario::modules()).map_err(|e| e.message)?;
    }
    Ok(w)
}

fn mk(id: String, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id, issuer_id: "host:bench".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let e = |x: nexus::NexusError| x.message;
    match cmd {
        "validate" => {
            let text = std::fs::read_to_string(args.get(1).ok_or("missing content file")?).map_err(|x| x.to_string())?;
            let v = json::parse(&text).map_err(e)?;
            let mut c = Content::new();
            for r in v.as_list().ok_or("content must be a JSON list of rules")? {
                c.add_rule(r).map_err(e)?;
            }
            println!("content valid, manifest {}", c.manifest_hash());
        }
        "scenario" => {
            let mut w = scenario::create(num(&args, "--seed", 1) as u64).map_err(e)?;
            w.advance_to(num(&args, "--ticks", 30), None).map_err(e)?;
            println!("{}", json::encode(&diagnostics::counters(&w)));
            println!("state_hash {}", w.state_hash());
            if let Some(out) = arg(&args, "--out") {
                std::fs::write(&out, json::encode(&w.export_checkpoint())).map_err(|x| x.to_string())?;
                println!("checkpoint written to {out}");
            }
        }
        "batch" => {
            let (from, to, ticks) = (num(&args, "--from", 1), num(&args, "--to", 5), num(&args, "--ticks", 30));
            for seed in from..=to {
                let mut w = scenario::create(seed as u64).map_err(e)?;
                w.advance_to(ticks, None).map_err(e)?;
                println!("{}", json::encode(&Value::map([("seed", seed.into()), ("hash", w.state_hash().as_str().into()), ("metrics", diagnostics::counters(&w))])));
            }
        }
        "inspect" => {
            let w = load(args.get(1).ok_or("missing checkpoint")?)?;
            let coll = args.get(2).ok_or("missing collection")?;
            for (id, r) in w.state().recs(coll) {
                if args.get(3).map_or(true, |a| a == id) {
                    println!("{}", json::encode(r));
                }
            }
        }
        "history" => {
            let w = load(args.get(1).ok_or("missing checkpoint")?)?;
            let mut id = args.get(2).ok_or("missing event id")?.clone();
            loop {
                let ev = w.events().iter().find(|x| x.event_id == id).ok_or(format!("unknown event {id}"))?;
                println!("{} tick {} {} causes {:?}", ev.event_id, ev.tick, ev.event_type, ev.cause_event_ids);
                match ev.cause_event_ids.first() {
                    Some(c) => id = c.clone(),
                    None => break,
                }
            }
        }
        "compare" => {
            let a = load(args.get(1).ok_or("missing checkpoint A")?)?;
            let b = load(args.get(2).ok_or("missing checkpoint B")?)?;
            let same = a.state_hash() == b.state_hash();
            println!("{} {} {}", a.state_hash(), if same { "==" } else { "!=" }, b.state_hash());
            if !same {
                std::process::exit(2);
            }
        }
        "invariants" => {
            let w = load(args.get(1).ok_or("missing checkpoint")?)?;
            w.check_invariants().map_err(e)?;
            println!("invariants ok (tick {}, state_hash {})", w.tick(), w.state_hash());
        }
        "reports" => {
            let w = load(args.get(1).ok_or("missing checkpoint")?)?;
            let after = num(&args, "--after", 0) as u64;
            for r in diagnostics::generate_reports(&w, after) {
                println!("{}", json::encode(&r.to_value()));
            }
        }
        "bench" => {
            let n = args.get(1).and_then(|v| v.parse::<usize>().ok()).ok_or("missing individual count")?;
            let ticks = num(&args, "--ticks", 10);
            let mut w = World::create(WorldConfig::new("bench", 1), scenario::content()).map_err(e)?;
            for i in 0..n {
                let id = format!("person:{i}");
                let acct = format!("account:{id}");
                w.submit_command(&mk(format!("b:c{i}"), "core:create_individual", Value::map([("id", id.as_str().into()), ("display_name", id.as_str().into())]))).map_err(e)?;
                w.submit_command(&mk(format!("b:a{i}"), "core:create_account", Value::map([("id", acct.as_str().into()), ("owner", id.as_str().into())]))).map_err(e)?;
                w.submit_command(&mk(format!("b:p{i}"), "core:produce", Value::map([("account", acct.as_str().into()), ("resource", scenario::FOOD.into()), ("quantity", 10.into())]))).map_err(e)?;
            }
            let t0 = Instant::now();
            w.step().map_err(e)?;
            let setup = t0.elapsed();
            let mut worst = std::time::Duration::ZERO;
            for i in 0..ticks {
                // action frequency: 10% of individuals act each tick
                for k in (0..n).filter(|k| k % 10 == (i as usize) % 10) {
                    let a = format!("account:person:{k}");
                    w.submit_command(&mk(format!("b:t{i}:{k}"), "core:consume", Value::map([("account", a.as_str().into()), ("resource", scenario::FOOD.into()), ("quantity", 1.into())]))).map_err(e)?;
                }
                let t = Instant::now();
                w.step().map_err(e)?;
                worst = worst.max(t.elapsed());
            }
            let cp = json::encode(&w.export_checkpoint());
            println!(
                "{}",
                json::encode(&Value::map([
                    ("individuals", (n as i64).into()),
                    ("ticks", ticks.into()),
                    ("setup_ms", (setup.as_millis() as i64).into()),
                    ("worst_tick_ms", (worst.as_millis() as i64).into()),
                    ("events", (w.events().len() as i64).into()),
                    ("checkpoint_bytes", (cp.len() as i64).into()),
                ]))
            );
        }
        _ => println!("usage: edict validate|scenario|batch|inspect|history|compare|invariants|reports|bench (see source header)"),
    }
    Ok(())
}

fn main() {
    if let Err(m) = run() {
        eprintln!("error: {m}");
        std::process::exit(1);
    }
}
