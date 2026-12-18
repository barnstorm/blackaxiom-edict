//! FROZEN (SCALE-1). Do not edit. Initial records built by `from_value` and by `add`, with repeats at chosen places;
//! every answer is logged and the log's hash printed. The same lines must come out before and after the change.
//!
//! EDICT_GOLDEN_SEEDS="1;2;3" picks the cases. EDICT_GOLDEN_EXPECT=<file> compares the printed lines with a file.
//! EDICT_GOLDEN_TRACE=1 prints every answer.
use edict::InitialRecords;
use nexus::Value;

struct Rng(u64);
impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn place(i: u64) -> Value {
    Value::map([("id", format!("place:{i}").into()), ("name", format!("p{i}").into())])
}
fn individual(i: u64, at: u64) -> Value {
    Value::map([("display_name", format!("V{i}").into()), ("id", format!("individual:{i}").into()), ("place", format!("place:{at}").into())])
}
fn link(a: u64, b: u64) -> Value {
    Value::map([("bidirectional", true.into()), ("from", format!("place:{a}").into()), ("to", format!("place:{b}").into())])
}

fn section(rng: &mut Rng, places: u64, people: u64) -> Vec<(&'static str, Vec<Value>)> {
    let mut links = Vec::new();
    for a in 1..places {
        links.push(link(a, rng.next(a)));
    }
    vec![
        ("individuals", (0..people).map(|i| individual(i, rng.next(places))).collect()),
        ("place_links", links),
        ("places", (0..places).map(place).collect()),
    ]
}

fn doc(s: &[(&'static str, Vec<Value>)]) -> Value {
    Value::map(s.iter().map(|(c, v)| (*c, Value::List(v.clone()))))
}

fn show(r: nexus::Result<String>) -> String {
    match r {
        Ok(k) => format!("ok {k}"),
        Err(e) => format!("{:?} {}", e.code, e.message),
    }
}

fn run(seed: u64, trace: bool) -> String {
    let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let (places, people) = (4 + rng.next(30), 5 + rng.next(120));
    let base = section(&mut rng, places, people);
    let mut log = String::new();
    let mut note = |line: String| {
        if trace {
            println!("TRACE seed={seed} {line}");
        }
        log.push_str(&line);
        log.push('\n');
    };
    // A: the section as it is.
    let whole = InitialRecords::from_value(&doc(&base)).unwrap();
    note(format!("whole {} commands={}", nexus::json::hash(&whole.to_value()), whole.commands().len()));
    // B: one entry repeated somewhere later in its list, in turn for several entries; and an entry with no key.
    for _ in 0..12 {
        let mut s = base.clone();
        let c = rng.next(s.len() as u64) as usize;
        let from = rng.next(s[c].1.len() as u64) as usize;
        let at = from + 1 + rng.next((s[c].1.len() - from) as u64) as usize;
        let again = s[c].1[from].clone();
        s[c].1.insert(at, again);
        note(format!("repeat {} {from}->{at}: {}", s[c].0, show(InitialRecords::from_value(&doc(&s)).map(|r| nexus::json::hash(&r.to_value())))));
    }
    let mut s = base.clone();
    s[2].1.push(Value::map([("name", "nameless".into())]));
    note(format!("no key: {}", show(InitialRecords::from_value(&doc(&s)).map(|r| nexus::json::hash(&r.to_value())))));
    // C: built one entry at a time, some entries offered twice, some to a collection that does not exist.
    let mut built = InitialRecords::new();
    for (c, entries) in &base {
        for (i, e) in entries.iter().enumerate() {
            note(format!("add {c} {i}: {}", show(built.add(c, e.clone()))));
            match rng.next(9) {
                0 => note(format!("add again {c} {i}: {}", show(built.add(c, e.clone())))),
                1 => note(format!("add earlier {c}: {}", show(built.add(c, entries[rng.next(i as u64 + 1) as usize].clone())))),
                2 => note(format!("add elsewhere: {}", show(built.add("no_such_collection", e.clone())))),
                _ => {}
            }
        }
    }
    note(format!("built {} equal_to_whole={}", nexus::json::hash(&built.to_value()), built == whole));
    let copy = built.clone();
    note(format!("clone equal={} round_trip_equal={}", copy == built, InitialRecords::from_value(&built.to_value()).map(|r| r == built).unwrap_or(false)));
    format!("GOLDEN seed={seed} places={places} people={people} log={}", nexus::json::sha256_hex(log.as_bytes()))
}

#[test]
fn golden_initial_records() {
    let seeds = std::env::var("EDICT_GOLDEN_SEEDS").unwrap_or_else(|_| "1;2;3;4;5;6".into());
    let trace = std::env::var("EDICT_GOLDEN_TRACE").is_ok();
    let mut out = String::new();
    for s in seeds.split(';').filter(|s| !s.is_empty()) {
        let line = run(s.trim().parse().unwrap(), trace);
        println!("{line}");
        out.push_str(&line);
        out.push('\n');
    }
    if let Ok(path) = std::env::var("EDICT_GOLDEN_EXPECT") {
        let want = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        assert_eq!(out, want, "the results differ from the golden file {path}");
    }
}

/// Builds n individuals by `from_value` and by `add` and prints the time. Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn initial_records_time() {
    for n in [3_000u64, 30_000] {
        let entries: Vec<Value> = (0..n).map(|i| individual(i, 0)).collect();
        let d = Value::map([("individuals", Value::List(entries.clone())), ("places", Value::List(vec![place(0)]))]);
        let t = std::time::Instant::now();
        let a = InitialRecords::from_value(&d).unwrap();
        let mut b = InitialRecords::new();
        b.add("places", place(0)).unwrap();
        for e in entries {
            b.add("individuals", e).unwrap();
        }
        println!("INITTIME n={n} us={}", t.elapsed().as_micros());
        assert!(a == b);
        assert!(b.add("individuals", individual(n - 1, 0)).is_err());
    }
}
