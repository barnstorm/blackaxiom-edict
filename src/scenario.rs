//! The neutral `exchange_network` reference scenario (spec 28), built entirely on public engine interfaces.

use crate::module::{Batch, Effect, Module, ModuleContext, ModuleManifest, ModuleRegistry};
use crate::{Content, World, WorldConfig};
use nexus::{Event, Intent, Result, Status, Value};

pub const FOOD: &str = "example:food";
pub const MATERIALS: &str = "example:materials";
pub const CURRENCY: &str = "example:currency";
const QTY: i64 = 8;
const LOW_STOCK: i64 = 6;
const TRANSPORT_CAPACITY: usize = 2;

pub fn content() -> Content {
    let mut c = Content::new();
    for r in [FOOD, MATERIALS, CURRENCY] {
        c.add_resource(r).unwrap();
    }
    c
}

fn s(x: &str) -> Value {
    x.into()
}

pub fn person(n: usize) -> String {
    format!("person:{n}")
}

pub fn account(n: usize) -> String {
    format!("account:person:{n}")
}

pub fn place_of(n: usize) -> String {
    format!("place:s{}", (n - 1) % 3 + 1)
}

/// Supplier terms: (individual, unit cost, delivery ticks).
const SUPPLIERS: [(usize, i64, i64); 2] = [(1, 2, 3), (2, 1, 5)];
const CARRIERS: [usize; 2] = [4, 6];

#[derive(Clone, Debug, PartialEq)]
struct Delivery {
    id: String,
    supplier: String,
    recipient: String,
    qty: i64,
    cost: i64,
    ready: i64,
    carrier: String,
}

impl Delivery {
    fn to_value(&self) -> Value {
        Value::map([
            ("id", s(&self.id)),
            ("supplier", s(&self.supplier)),
            ("recipient", s(&self.recipient)),
            ("qty", self.qty.into()),
            ("cost", self.cost.into()),
            ("ready", self.ready.into()),
            ("carrier", s(&self.carrier)),
        ])
    }
    fn from_value(v: &Value) -> Option<Delivery> {
        let st = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let n = |k: &str| v.get(k).and_then(Value::as_int);
        Some(Delivery { id: st("id")?, supplier: st("supplier")?, recipient: st("recipient")?, qty: n("qty")?, cost: n("cost")?, ready: n("ready")?, carrier: st("carrier")? })
    }
}

/// Policy module: production, consumption, supplier selection, delivery and carrier reassignment.
#[derive(Clone, Default)]
pub struct Exchange {
    deliveries: Vec<Delivery>,
    next: i64,
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

impl Exchange {
    fn available(ctx: &ModuleContext, id: &str) -> bool {
        ctx.record("individuals", id).map_or(false, |r| field(r, "status") == "active")
    }

    fn stock(ctx: &ModuleContext, place: &str) -> i64 {
        ctx.records("individuals")
            .iter()
            .filter(|(_, r)| field(r, "place_id") == place)
            .map(|(id, _)| ctx.balance(&format!("account:{id}"), FOOD))
            .sum()
    }
}

impl Module for Exchange {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest {
            id: "example:exchange".into(),
            version: "1".into(),
            dependencies: vec![],
            operations: ["core:produce", "core:consume", "core:create_commitment", "core:transition_commitment", "core:settle_commitment", "core:transfer", "core:emit", "core:create_external_task", "core:resolve_external_task"]
                .iter()
                .map(|x| x.to_string())
                .collect(),
            config_schema_version: 1,
            state_schema_version: 1,
            priority: 0,
        }
    }

    fn handle_phase(&mut self, ctx: &ModuleContext, phase: &str) -> Result<Batch> {
        let mut fx: Batch = Vec::new();
        if phase != "decision" || ctx.tick() < 2 {
            return Ok(fx);
        }
        let tick = ctx.tick();
        let producers: Vec<String> = SUPPLIERS.iter().map(|(n, _, _)| person(*n)).collect();

        // Production and consumption.
        for (n, _, _) in SUPPLIERS {
            fx.push(Effect::new("core:produce", Value::map([("account", s(&account(n))), ("resource", s(FOOD)), ("quantity", 4.into())])));
        }
        for n in 1..=12 {
            let id = person(n);
            if !producers.contains(&id) && ctx.balance(&account(n), FOOD) >= 1 && Self::available(ctx, &id) {
                fx.push(Effect::new("core:consume", Value::map([("account", s(&account(n))), ("resource", s(FOOD)), ("quantity", 1.into())])));
            }
        }

        // Deliveries that are ready: reassign an unavailable carrier, otherwise postpone.
        let mut remaining = Vec::new();
        for mut d in std::mem::take(&mut self.deliveries) {
            if d.ready > tick {
                remaining.push(d);
                continue;
            }
            if !Self::available(ctx, &d.carrier) {
                match CARRIERS.iter().map(|n| person(*n)).find(|c| Self::available(ctx, c) && !remaining.iter().any(|o: &Delivery| &o.carrier == c)) {
                    Some(c) => d.carrier = c,
                    None => {
                        remaining.push(d);
                        continue;
                    }
                }
            }
            let from = format!("account:{}", d.supplier);
            let to = format!("account:{}", d.recipient);
            fx.push(Effect::new("core:settle_commitment", Value::map([("commitment", s(&d.id)), ("from_account", s(&from)), ("to_account", s(&to))])));
            fx.push(Effect::new("core:transfer", Value::map([("from", s(&to)), ("to", s(&from)), ("resource", s(CURRENCY)), ("quantity", (d.cost * d.qty).into())])));
            fx.push(Effect::new("core:resolve_external_task", Value::map([("task", s(&format!("task:{}", d.id))), ("idempotency_key", s(&format!("delivery:{}", d.id))), ("result", d.qty.into())])));
            fx.push(Effect::new(
                "core:emit",
                Value::map([("event_type", s("example:delivery_report")), ("payload", Value::map([("commitment", s(&d.id)), ("carrier", s(&d.carrier)), ("quantity", d.qty.into())]))]),
            ));
        }
        self.deliveries = remaining;

        // Needs: settlements without a producer that are running low on food and have nothing inbound.
        for place in ["place:s1", "place:s2", "place:s3"] {
            let has_producer = SUPPLIERS.iter().any(|(n, _, _)| place_of(*n) == place);
            let recipients: Vec<String> = ctx.records("individuals").iter().filter(|(id, r)| field(r, "place_id") == place && !producers.iter().any(|p| p == id)).map(|(id, _)| id.to_string()).collect();
            let Some(recipient) = recipients.first().cloned() else { continue };
            if has_producer || Self::stock(ctx, place) >= LOW_STOCK || self.deliveries.iter().any(|d| recipients.contains(&d.recipient)) {
                continue;
            }
            // Transport capacity and carrier availability gate every delivery.
            let Some(carrier) = CARRIERS.iter().map(|n| person(*n)).find(|c| Self::available(ctx, c)) else { continue };
            if self.deliveries.len() >= TRANSPORT_CAPACITY {
                continue;
            }
            let best = SUPPLIERS
                .iter()
                .filter(|(n, _, _)| {
                    let pending: i64 = self.deliveries.iter().filter(|d| d.supplier == person(*n)).map(|d| d.qty).sum();
                    Self::available(ctx, &person(*n)) && ctx.balance(&account(*n), FOOD) - pending >= QTY
                })
                .min_by_key(|(n, cost, delay)| (cost * QTY + delay, *n));
            let Some(&(n, cost, delay)) = best else { continue };
            self.next += 1;
            let id = format!("commitment:delivery:{}", self.next);
            fx.push(Effect::new(
                "core:create_commitment",
                Value::map([("id", s(&id)), ("debtor", s(&person(n))), ("creditor", s(&recipient)), ("resource", s(FOOD)), ("quantity", QTY.into()), ("due_tick", (tick + delay + 6).into())]),
            ));
            fx.push(Effect::new("core:transition_commitment", Value::map([("commitment", s(&id)), ("to", s("accepted"))])));
            fx.push(Effect::new("core:create_external_task", Value::map([("id", s(&format!("task:{id}"))), ("kind", s("delivery_result"))])));
            self.deliveries.push(Delivery { id, supplier: person(n), recipient: recipient.clone(), qty: QTY, cost, ready: tick + delay, carrier });
        }
        Ok(fx)
    }

    fn handle_event(&mut self, _ctx: &ModuleContext, _event: &Event) -> Result<Batch> {
        Ok(Vec::new())
    }

    fn export_state(&self) -> Value {
        Value::map([("next", self.next.into()), ("deliveries", Value::List(self.deliveries.iter().map(Delivery::to_value).collect()))])
    }

    fn restore_state(&mut self, state: &Value) -> Result<()> {
        self.next = state.get("next").and_then(Value::as_int).unwrap_or(0);
        self.deliveries = state.get("deliveries").and_then(Value::as_list).map(|l| l.iter().filter_map(Delivery::from_value).collect()).unwrap_or_default();
        Ok(())
    }

    fn boxed_clone(&self) -> Box<dyn Module> {
        Box::new(self.clone())
    }
}

pub fn modules() -> ModuleRegistry {
    ModuleRegistry::load(vec![(Box::new(Exchange::default()), Value::Null)]).unwrap()
}

fn intent(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:scenario".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

/// The setup commands, executed at tick 1. Settlement `place:s3` starts with no food.
pub fn setup_commands() -> Vec<Intent> {
    let mut v = Vec::new();
    let mut n = 0;
    let mut push = |ty: &str, p: Value| {
        n += 1;
        v.push(intent(&format!("setup:{n:03}"), ty, p));
    };
    for i in 1..=3 {
        push("core:create_place", Value::map([("id", s(&format!("place:s{i}"))), ("name", s(&format!("settlement {i}"))), ("capacity", 6.into())]));
    }
    for (a, b, c) in [("place:s1", "place:s2", 2), ("place:s2", "place:s3", 3), ("place:s1", "place:s3", 6)] {
        push("core:link_places", Value::map([("from", s(a)), ("to", s(b)), ("cost", (c as i64).into()), ("bidirectional", true.into())]));
    }
    for i in 1..=12usize {
        let caps: Vec<&str> = match i {
            1 | 2 => vec!["producer"],
            4 | 6 => vec!["carrier"],
            5 => vec!["coordinator"],
            _ => vec![],
        };
        push(
            "core:create_individual",
            Value::map([("id", s(&person(i))), ("display_name", s(&format!("Person {i}"))), ("place", s(&place_of(i))), ("capabilities", Value::List(caps.into_iter().map(Value::from).collect()))]),
        );
        push("core:create_account", Value::map([("id", s(&account(i))), ("owner", s(&person(i)))]));
    }
    for (id, name) in [("inst:supply1", "Supply one"), ("inst:supply2", "Supply two"), ("inst:transport", "Transport")] {
        push("core:create_institution", Value::map([("id", s(id)), ("name", s(name))]));
    }
    for (inst, member) in [("inst:supply1", 1), ("inst:supply2", 2), ("inst:transport", 4), ("inst:transport", 6)] {
        push("core:add_member", Value::map([("institution", s(inst)), ("individual", s(&person(member)))]));
    }
    push("core:create_office", Value::map([("id", s("office:coordinator")), ("institution", s("inst:transport")), ("title", s("coordinator"))]));
    push("core:add_member", Value::map([("institution", s("inst:transport")), ("individual", s(&person(5)))]));
    push("core:appoint", Value::map([("office", s("office:coordinator")), ("individual", s(&person(5)))]));
    // Trust relationships and starting stock.
    push("core:define_dimension", Value::map([("name", s("trust")), ("min", 0.into()), ("max", 1000.into()), ("initial", 500.into()), ("decay", 0.into())]));
    for (from, to, v) in [(3usize, 1usize, 700i64), (3, 2, 400), (6, 4, 600), (4, 6, 600)] {
        push("core:set_dimension", Value::map([("from", s(&person(from))), ("to", s(&person(to))), ("dimension", s("trust")), ("value", v.into())]));
    }
    for i in [1usize, 2] {
        push("core:produce", Value::map([("account", s(&account(i))), ("resource", s(FOOD)), ("quantity", 16.into())]));
        push("core:produce", Value::map([("account", s(&account(i))), ("resource", s(MATERIALS)), ("quantity", 10.into())]));
    }
    for i in [3usize, 6, 9, 12] {
        push("core:produce", Value::map([("account", s(&account(i))), ("resource", s(CURRENCY)), ("quantity", 100.into())]));
    }
    v
}

pub fn create(seed: u64) -> Result<World> {
    let mut w = World::create(WorldConfig::new("exchange_network", seed), content())?;
    w.attach_modules(modules())?;
    for c in setup_commands() {
        let r = w.submit_command(&c)?;
        if r.status == Status::Rejected {
            return Err(nexus::NexusError::new(nexus::ErrorCode::Internal, format!("setup {} rejected: {}", c.operation_id, r.message)));
        }
    }
    w.step()?;
    Ok(w)
}

/// Host event: a carrier becomes unavailable.
pub fn make_carrier_unavailable(w: &mut World, n: usize) -> Result<()> {
    let r = w.submit_command(&intent(&format!("host:carrier_unavailable:{n}"), "core:set_availability", Value::map([("individual", s(&person(n))), ("status", s("unavailable"))])))?;
    assert_ne!(r.status, Status::Rejected, "{}", r.message);
    Ok(())
}
