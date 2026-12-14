//! A receiving node's collection-scoped registration survives a schema patch.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, AddReplicator, NewNode, PatchCollection, Request,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const POLICY: &str = r#"
description: A policy for the Users collection
name: test
resources:
- name: users
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_owner_on(node: &str) -> Common {
    Common {
        identity_seed: Some(2),
        ..on(node)
    }
}
