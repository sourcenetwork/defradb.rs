//! Actions the collection identity scenarios share.

use integration_test::actions::shared::KeyType;
use integration_test::actions::{AddCollection, GetCollections, NewNode};
use integration_test::scenario::{captures, Common};
use serde_json::Value;

pub use super::super::create_gate::common::{sdl, Action};

/// A node that signs, so an in-process request signs with its caller's key.
pub fn signing_node(name: &str) -> Action {
    NewNode {
        enable_signing: true,
        key_type: Some(KeyType::Secp256k1),
        common: Common {
            node: Some(name.into()),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` defines `template` on `node`, with each `{name}` the policy
/// captured as `name`.
pub fn define(
    node: &str,
    seed: Option<u64>,
    template: &str,
    names: &[&str],
    error: Option<&str>,
) -> Action {
    AddCollection {
        sdl: sdl(template, names),
        expected_error: error.map(Into::into),
        common: Common {
            node: Some(node.into()),
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The collection `name` on `node`, matched against `expected`, with a
/// pointer captured as a name when `capture` gives one.
pub fn collection(
    node: &str,
    name: &str,
    expected: Value,
    capture: Option<(&str, &str)>,
) -> Action {
    GetCollections {
        collection_name: Some(name.into()),
        expected_data: expected,
        common: Common {
            node: Some(node.into()),
            capture: capture.map(|c| captures([c])).unwrap_or_default(),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}
