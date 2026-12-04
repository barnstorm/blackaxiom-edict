use edict::module::*;
use edict::*;
use nexus::{Event, Intent, Observer, Value};

#[derive(Clone)]
struct Probe {
    id: &'static str,
    deps: Vec<&'static str>,
    seen: i64,
}

fn probe(id: &'static str, deps: &[&'static str]) -> (Box<dyn Module>, Value) {
    (Box::new(Probe { id, deps: deps.to_vec(), seen: 0 }), Value::Null)
}

impl Module for Probe {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest {
            id: self.id.into(),
            version: "1".into(),
            dependencies: self.deps.iter().map(|d| d.to_string()).collect(),
            operations: vec!["core:emit".into()],
            config_schema_version: 1,
            state_schema_version: 1,
            priority: 0,
        }
    }
    fn handle_event(&mut self, _ctx: &ModuleContext, ev: &Event) -> nexus::Result<Batch> {
        if ev.event_type == "example:ping" {
            self.seen += 1;
            return Ok(vec![Effect::new("core:emit", Value::map([("event_type", "example:pong".into()), ("payload", Value::map([("seen", self.seen.into())]))]))]);
        }
        Ok(vec![])
    }
    fn handle_phase(&mut self, ctx: &ModuleContext, phase: &str) -> nexus::Result<Batch> {
        // Not permitted by the manifest: must be rejected and reported, not committed.
        if phase == "decision" && ctx.tick() == 3 {
            return Ok(vec![Effect::new("core:create_entity", Value::map([("id", "agent:sneaky".into()), ("type", "agent".into())]))]);
        }
        Ok(vec![])
    }
    fn export_state(&self) -> Value {
        Value::map([("seen", self.seen.into())])
    }
    fn restore_state(&mut self, s: &Value) -> nexus::Result<()> {
        self.seen = s.get("seen").and_then(Value::as_int).unwrap_or(0);
        Ok(())
    }
    fn boxed_clone(&self) -> Box<dyn Module> {
        Box::new(self.clone())
    }
}

fn ping(id: &str) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:t".into(),
        actor_ref: None,
        action_type: "core:emit".into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: Value::map([("event_type", "example:ping".into())]),
    }
}

#[test]
fn loader_orders_by_dependency_and_rejects_bad_graphs() {
    let reg = ModuleRegistry::load(vec![probe("c", &["b"]), probe("b", &["a"]), probe("a", &[])]).unwrap();
    assert_eq!(reg.order(), vec!["a", "b", "c"]);
    assert!(ModuleRegistry::load(vec![probe("a", &["missing"])]).err().unwrap().message.contains("missing"));
    assert!(ModuleRegistry::load(vec![probe("a", &["b"]), probe("b", &["a"])]).err().unwrap().message.contains("cycle"));
    assert!(ModuleRegistry::load(vec![probe("a", &[]), probe("a", &[])]).is_err());
}

#[test]
fn modules_react_through_the_transaction_manager_and_persist() {
    let mk = || World::create(WorldConfig::new("m", 1), Content::new()).unwrap();
    let mut w = mk();
    w.attach_modules(ModuleRegistry::load(vec![probe("a", &[])]).unwrap()).unwrap();
    w.submit_command(&ping("p1")).unwrap();
    w.advance_to(4, None).unwrap();
    let evs = w.read_events(nexus::journal::WORLD, 0, None, &nexus::EventFilter::any(), &Observer::unrestricted("t"), 1000).unwrap().events;
    let pong = evs.iter().find(|e| e.event_type == "example:pong").unwrap();
    assert_eq!(pong.cause_event_ids.len(), 1);
    // an effect outside the manifest is reported and not committed
    assert!(evs.iter().any(|e| e.event_type == "module.effect_failed"));
    assert!(w.state().entities.get("agent:sneaky").is_none());

    // module state is part of the checkpoint and is restored into a freshly loaded module
    let cp = w.export_checkpoint();
    let mut r = World::restore(WorldConfig::new("m", 1), Content::new(), &cp).unwrap();
    r.attach_modules(ModuleRegistry::load(vec![probe("a", &[])]).unwrap()).unwrap();
    r.submit_command(&ping("p2")).unwrap();
    r.advance_to(6, None).unwrap();
    let last = r.events().iter().rev().find(|e| e.event_type == "example:pong").unwrap();
    assert_eq!(last.payload.get("seen"), Some(&Value::Int(2)));

    // replay with modules reproduces the original state
    let w2 = World::replay_with(WorldConfig::new("m", 1), Content::new(), ModuleRegistry::load(vec![probe("a", &[])]).unwrap(), w.command_log(), 4).unwrap();
    assert_eq!(w.state_hash(), w2.state_hash());
}
