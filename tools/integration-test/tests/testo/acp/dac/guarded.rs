//! A `Users` collection under a document policy, and the actions the DocID
//! spelling and untargeted mutation tests share.

use integration_test::actions::{Actions, AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

/// One action of a test.
pub type Action = ActionInstance<Actions>;

/// The clients that run these tests. Go checks a DocID as it is written.
pub const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// Adds the policy and every collection.
pub const OWNER: u64 = 1;
/// Holds no relation on anything.
pub const STRANGER: u64 = 2;

/// Each permission has its own relation; the owner has all of them, and `admin`
/// manages who reads.
const POLICY: &str = r#"
name: test
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: update
    expr: updater
  - name: delete
    expr: deleter
  relations:
  - name: reader
    types:
    - actor
  - name: updater
    types:
    - actor
  - name: deleter
    types:
    - actor
  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

const USERS: &str = r#"type Users @policy(id: "{policy}", resource: "users") {
    name: String
    age: Int
}"#;

/// A collection, or several, whose `{policy}` is the policy's ID.
pub fn collection(template: &str) -> Action {
    let mut parts = Vec::new();
    for (index, part) in template.split("{policy}").enumerate() {
        if index > 0 {
            parts.push(Text::reference("policy"));
        }
        parts.push(Text::from(part));
    }
    AddCollection {
        sdl: Text::concat(parts),
        ..Default::default()
    }
    .into()
}

/// The policy, and `Users` under it.
pub fn users() -> Vec<Action> {
    let policy = AddDACPolicy {
        policy: POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(OWNER),
            capture: captures([("policy", "/policyID")]),
            ..Default::default()
        },
        ..Default::default()
    };
    vec![policy.into(), collection(USERS)]
}

/// A document `seed` creates, so owns, its ID captured as `doc`.
pub fn add(collection: &str, seed: u64, doc: &str, doc_map: Value) -> Action {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc_map),
        common: Common {
            identity_seed: Some(seed),
            capture: captures([(doc, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// `request` as `seed` (anonymous without one), in transaction `txn` if
/// named, answering `expected`.
pub fn ask_in(
    txn: Option<usize>,
    seed: Option<u64>,
    request: impl Into<Text>,
    expected: Value,
) -> Action {
    Request {
        request: request.into(),
        expected_data: expected,
        txn,
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// [`ask_in`] outside a transaction.
pub fn ask(seed: Option<u64>, request: impl Into<Text>, expected: Value) -> Action {
    ask_in(None, seed, request, expected)
}

/// `request` failing with `error`.
pub fn refused(
    txn: Option<usize>,
    seed: Option<u64>,
    request: impl Into<Text>,
    error: &str,
) -> Action {
    Request {
        request: request.into(),
        expected_error: Some(error.into()),
        txn,
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The `Users` `seed` reads are exactly `expected`, in any order.
pub fn sees(seed: u64, expected: Value) -> Action {
    ask(
        Some(seed),
        "query { Users { name age } }",
        json!({ "Users": m::unordered(expected) }),
    )
}

/// Run `actions` as scenario `id` under `clients`.
pub fn run(id: &'static str, clients: &'static [ClientType], actions: Vec<Action>) {
    TestCase {
        id,
        actions,
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}
