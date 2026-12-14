//! Headless runner (spec 27).
//!
//! edict validate <content.json>                  validate rule content (JSON list of rules)
//! edict scenario [--seed N] [--ticks N] [--out FILE]   run exchange_network, print metrics, optionally export a checkpoint
//! edict batch --from N --to M [--ticks N]         run a seed range, one metrics line per seed
//! edict inspect <checkpoint> <collection> [id]    inspect records in a checkpoint
//! edict history <checkpoint> <event_id>           print the causal chain of an event
//! edict compare <checkpointA> <checkpointB>       compare state hashes
//! edict bench <individuals> [--degree N] [--frequency P] [--ticks N]   benchmark scenario (spec 26)

use edict::{benchmark, diagnostics, scenario, Content, World, WorldConfig};
use nexus::{json, Value};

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
            // Spec 26: a world of N individuals with a relationship degree and an action frequency, measuring tick
            // latency, memory, event count, candidate count and checkpoint size (the same workload as
            // tests/benchmarks.rs and audit/ba-car-001/BUDGETS.md).
            let n = args.get(1).and_then(|v| v.parse::<usize>().ok()).ok_or("missing individual count")?;
            let wl = benchmark::Workload::new(n, num(&args, "--degree", 4).max(0) as usize, num(&args, "--frequency", 10), num(&args, "--ticks", 10));
            let report = benchmark::run(wl).map_err(e)?;
            println!("{}", json::encode(&report.to_value()));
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
