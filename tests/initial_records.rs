//! The initial state of a world as data, beside the setup command list (spec 21: `create_world` takes
//! "configuration, seed, initial records"; spec 7: the record collections), and the two brought to one world.

use edict::{scenario, DomainProfile, WorldPackage};
use nexus::{Intent, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn intent(id: &str, issuer: &str, ty: &str, p: Value) -> Intent {
    Intent {
        operation_id: id.into(),
        issuer_id: issuer.into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: p,
    }
}

/// Two stores holding one resource, set up by commands only: the shape every package had before initial records.
fn stock_package() -> WorldPackage {
    let mut p = WorldPackage::new("example:stock", "0.1.0", "stock", 7, DomainProfile::Minimal).unwrap();
    p.content.add_resource("example:widget").unwrap();
    for id in ["store:a", "store:b"] {
        p.setup.push(intent(&format!("setup:entity:{id}"), "host:test", "core:create_entity", Value::map([("id", s(id)), ("type", s("example:store"))])));
        p.setup.push(intent(
            &format!("setup:account:{id}"),
            "host:test",
            "core:create_account",
            Value::map([("id", s(&format!("account:{id}"))), ("owner", s(id))]),
        ));
    }
    p.setup.push(intent(
        "setup:stock",
        "host:test",
        "core:produce",
        Value::map([("account", s("account:store:a")), ("resource", s("example:widget")), ("quantity", 12.into())]),
    ));
    p
}

/// A package written before initial records existed keeps its package hash: an old document stores its hash and
/// the loader checks it, so the hashed body of a setup-only package must not change (an empty `initial_records`
/// section is left out of the body).
#[test]
fn a_setup_only_package_keeps_its_package_hash() {
    let stock = stock_package().package_hash();
    let mut reference_pkg = WorldPackage::new("example:exchange_network", "1", "exchange_network", 42, DomainProfile::PersistentSociety).unwrap();
    reference_pkg.content = scenario::content();
    reference_pkg.setup = scenario::setup_commands();
    let reference = reference_pkg.package_hash();
    assert_eq!(stock, "9f1136480a2e18a69d87731e51303fa0656929c5d5973135842416e6422201c3");
    assert_eq!(reference, "bfef73534a95831e23064b49a285edcd93ac494bd9b7d9afcf88dfef586cf28c");
}
