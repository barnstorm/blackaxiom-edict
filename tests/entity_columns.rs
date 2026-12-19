//! Declared entity types lay their attributes out as shared columns (tw 702): the declared attributes of an
//! entity of a declared type are the population's cells, an undeclared attribute stays on the entity's own
//! pairs, and the value form -- checkpoint, state hash, projections, queries -- is the same as before any type
//! was declared.

use edict::{Content, World, WorldConfig};
use nexus::{json, Intent, Value};
use std::collections::BTreeMap;

fn intent(id: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: p,
    }
}

fn s(x: &str) -> Value {
    Value::from(x)
}

/// A world whose content declares one entity type with two attributes.
fn declared() -> Content {
    let mut c = Content::new();
    c.add_entity_type(&json::parse(
        r#"{"id":"example:crate","attributes":[{"key":"mass","type":"int"},{"key":"owner_note","type":"string"}]}"#,
    ).unwrap());
    c
}

fn create(w: &mut World, id: &str, attrs: Value) {
    let i = intent(&format!("c:{id}"), "core:create_entity", Value::map([("id", s(id)), ("type", s("example:crate")), ("attrs", attrs)]));
    w.submit_command(&i).unwrap();
}

fn set(w: &mut World, op: &str, entity: &str, key: &str, value: Value) {
    let i = intent(&format!("w:{op}"), "core:set_attr", Value::map([("entity", s(entity)), ("key", s(key)), ("value", value)]));
    w.submit_command(&i).unwrap();
}

fn crate_attrs(mass: i64, note: &str, spare: &str) -> Value {
    Value::map([("mass", mass.into()), ("owner_note", s(note)), ("spare", s(spare))])
}

#[test]
fn a_declared_types_attributes_live_in_columns_and_read_the_same() {
    let mut w = World::create(WorldConfig::new("cols", 7), declared()).unwrap();
    create(&mut w, "crate:1", crate_attrs(3, "heavy", "undeclared"));
    w.step().unwrap();
    // The declared attributes and the undeclared one all read through the state's door.
    assert_eq!(w.state().attr("crate:1", "mass"), Some(3.into()));
    assert_eq!(w.state().attr("crate:1", "owner_note"), Some(s("heavy")));
    assert_eq!(w.state().attr("crate:1", "spare"), Some(s("undeclared")));
    assert_eq!(w.state().attrs("crate:1").unwrap().len(), 3);

    // A write to a declared column and one to an undeclared attribute.
    set(&mut w, "1", "crate:1", "mass", 5.into());
    set(&mut w, "2", "crate:1", "spare", s("kept"));
    w.step().unwrap();
    assert_eq!(w.state().attr("crate:1", "mass"), Some(5.into()));
    assert_eq!(w.state().attr("crate:1", "spare"), Some(s("kept")));

    // A declared attribute never written reads as nothing, and a set to it shows in the map.
    create(&mut w, "crate:2", Value::map([("spare", s("only spare"))]));
    w.step().unwrap();
    assert_eq!(w.state().attr("crate:2", "mass"), None);
    set(&mut w, "3", "crate:2", "mass", 1.into());
    w.step().unwrap();
    assert_eq!(w.state().attr("crate:2", "mass"), Some(1.into()));
    assert_eq!(w.state().attr("crate:2", "owner_note"), None);
}

#[test]
fn a_compiled_expression_reads_a_declared_column() {
    let mut c = declared();
    c.add_rule(&json::parse(
        r#"{"id":"example:heavy","trigger":"entity.attribute_set",
           "condition":{"op":"and","args":[{"op":"eq","args":[{"attr":{"entity":{"event_field":"entity"},"key":"mass"}},2]},
                           {"op":"eq","args":[{"event_field":"key"},"mass"]}]},
           "effects":[{"type":"core:emit","args":{"event_type":"example:heavy"}}]}"#,
    ).unwrap());
    let mut w = World::create(WorldConfig::new("cols", 7), c).unwrap();
    create(&mut w, "crate:1", Value::map([("mass", 1.into())]));
    w.step().unwrap();
    set(&mut w, "1", "crate:1", "mass", 2.into());
    w.step().unwrap();
    assert!(w.events().iter().any(|e| e.event_type == "example:heavy"), "the rule read the column");
    set(&mut w, "2", "crate:1", "mass", 3.into());
    w.step().unwrap();
    assert!(!w.events().iter().filter(|e| e.tick > 2).any(|e| e.event_type == "example:heavy"), "and it still reads the value");
}

#[test]
fn a_declared_world_checkpoint_restores_byte_identically() {
    let cfg = WorldConfig::new("cols", 7);
    let mut w = World::create(cfg.clone(), declared()).unwrap();
    create(&mut w, "crate:1", crate_attrs(3, "heavy", "undeclared"));
    w.step().unwrap();
    set(&mut w, "1", "crate:1", "mass", 5.into());
    w.step().unwrap();
    let hash = w.state_hash();
    let cp = w.export_checkpoint();
    let mut back = World::restore(cfg, declared(), &cp).unwrap();
    assert_eq!(back.state_hash(), hash, "the columns restore to the same state");
    assert_eq!(back.state().attr("crate:1", "mass"), Some(5.into()));
    assert_eq!(back.state().attr("crate:1", "spare"), Some(s("undeclared")));
    // The restored world keeps working: another write through the columns.
    set(&mut back, "2", "crate:1", "mass", 9.into());
    back.step().unwrap();
    assert_eq!(back.state().attr("crate:1", "mass"), Some(9.into()));
}

#[test]
fn an_undeclared_world_and_a_declared_one_hold_the_same_state() {
    // A legacy world (no entity types) and one that declares the type it uses hold the same state, read the
    // same attributes and hash the same value: declaring a type changes where the cells live, not what they
    // say.
    let build = |content: Content| {
        let mut w = World::create(WorldConfig::new("same", 11), content).unwrap();
        create(&mut w, "crate:1", Value::map([("mass", 3.into()), ("spare", s("u"))]));
        w.step().unwrap();
        w
    };
    let legacy = build(Content::new());
    let declared = build(declared());
    assert_eq!(legacy.state_hash(), declared.state_hash());
    assert_eq!(legacy.state().attr("crate:1", "mass"), declared.state().attr("crate:1", "mass"));
    assert_eq!(legacy.state().attrs("crate:1"), declared.state().attrs("crate:1"));
}

#[test]
fn imported_input_the_type_does_not_declare_is_kept() {
    // A checkpoint whose entity carries an attribute the type does not declare, put there by whatever made the
    // checkpoint: the declared attributes move to the columns, the undeclared input stays on the pairs, and
    // nothing is lost. The checkpoint is the same content's, with one undeclared attribute added to its state
    // and the hashes recomputed, as an older writer would have left it.
    let cfg = WorldConfig::new("import", 11);
    let mut w = World::create(cfg.clone(), declared()).unwrap();
    create(&mut w, "crate:1", crate_attrs(3, "n", "already here"));
    w.step().unwrap();
    let mut cp = w.export_checkpoint();
    let Value::Map(m) = cp.clone() else { unreachable!("a checkpoint is an object") };
    let mut m: BTreeMap<nexus::Text, Value> = (*m).clone();
    let mut state: BTreeMap<nexus::Text, Value> = m.get("state").unwrap().as_map().unwrap().clone();
    let mut entities: BTreeMap<nexus::Text, Value> = state.get("entities").unwrap().as_map().unwrap().clone();
    let mut crate1: BTreeMap<nexus::Text, Value> = entities.get("crate:1").unwrap().as_map().unwrap().clone();
    let mut attrs: BTreeMap<nexus::Text, Value> = crate1.get("attrs").unwrap().as_map().unwrap().clone();
    attrs.insert("legacy".into(), s("imported input"));
    crate1.insert("attrs".into(), Value::Map(attrs.into()));
    entities.insert("crate:1".into(), Value::Map(crate1.into()));
    state.insert("entities".into(), Value::Map(entities.into()));
    let state_value = Value::Map(state.into());
    let state_hash = json::hash(&state_value);
    m.insert("state".into(), state_value);
    m.insert("state_hash".into(), state_hash.as_str().into());
    m.remove("checksum");
    let checksum = json::hash(&Value::Map(m.clone().into()));
    m.insert("checksum".into(), checksum.as_str().into());
    cp = Value::Map(m.into());
    let back = World::restore(cfg, declared(), &cp).unwrap();
    assert_eq!(back.state().attr("crate:1", "legacy"), Some(s("imported input")));
    assert_eq!(back.state().attr("crate:1", "mass"), Some(3.into()));
    assert_eq!(back.state().attrs("crate:1").unwrap().len(), 4);
    // The world keeps working after the import.
    let mut back = back;
    set(&mut back, "1", "crate:1", "mass", 8.into());
    back.step().unwrap();
    assert_eq!(back.state().attr("crate:1", "mass"), Some(8.into()));
    assert_eq!(back.state().attr("crate:1", "legacy"), Some(s("imported input")));
}

#[test]
fn a_bad_entity_type_is_refused() {
    let mut c = Content::new();
    assert!(c.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[{"key":"a","type":"float"}]}"#).unwrap()).is_err());
    assert!(c.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[{"key":"a","type":"int"},{"key":"a","type":"int"}]}"#).unwrap()).is_err());
    assert!(c.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[{"key":"a"}]}"#).unwrap()).is_err());
    assert!(c.add_entity_type(&json::parse(r#"{"id":"x:t","fields":[]}"#).unwrap()).is_err());
    c.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[]}"#).unwrap()).unwrap();
    assert!(c.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[]}"#).unwrap()).is_err(), "duplicate id");
    // The manifest carries the section, and a manifest without it loads back.
    let mut round = Content::new();
    round.add_entity_type(&json::parse(r#"{"id":"x:t","attributes":[{"key":"a","type":"int"}]}"#).unwrap()).unwrap();
    let m = round.manifest();
    let back = Content::from_manifest(&m).unwrap();
    assert_eq!(back.entity_types.len(), 1);
    assert_eq!(back.entity_types[0].id, "x:t");
    let empty = Content::new().manifest();
    assert!(empty.get("entity_types").is_none(), "left out when empty, so old content keeps its hash");
}
