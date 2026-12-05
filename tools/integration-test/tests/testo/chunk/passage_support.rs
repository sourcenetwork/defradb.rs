//! Shared helpers for passage search: the chunks nearest to rivers.

use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::m;
use integration_test::scenario::Common;
use serde_json::{json, Value};

use super::embed_support::article_schema;
use super::support::CHUNKS;

/// `SIMILARITY` to rivers, as `sim`.
pub const SIM: &str = "sim: SIMILARITY(body_v: {vector: [1, 0, 0]})";

/// `Article` whose chunk vectors have an exact index, under `policy` when one is given.
pub fn add_exact_collection(policy: Option<&str>, node: Option<&str>) -> Actions {
    AddCollection {
        // HNSW can lose a near chunk among many equal vectors.
        sdl: article_schema(policy, "dimensions: 3, flat: {metric: COSINE}", "", ""),
        common: super::support::on(node),
        ..Default::default()
    }
    .into()
}

fn query(arguments: &str, fields: &str) -> String {
    format!("{CHUNKS}(order: {{_alias: {{sim: DESC}}}}{arguments}) {{ {fields} {SIM} }}")
}

/// The chunks nearest to rivers under `arguments`, best first, with `fields` of each.
pub fn passages(arguments: &str, fields: &str, expected: Value) -> Request {
    Request {
        request: format!("query {{ {} }}", query(arguments, fields)).into(),
        expected_data: json!({ CHUNKS: expected }),
        ..Default::default()
    }
}

/// [`passages`] with the text of each, read as `identity`.
pub fn passages_as(arguments: &str, expected: Value, identity: Option<u64>) -> Actions {
    Request {
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..passages(arguments, "text", expected)
    }
    .into()
}

/// The same query under `@explain(type: execute)`, whose chunk scan reads `scan`.
pub fn explained_passages(
    arguments: &str,
    fields: &str,
    scan: Value,
    identity: Option<u64>,
) -> Actions {
    Request {
        request: format!(
            "query @explain(type: execute) {{ {} }}",
            query(arguments, fields)
        )
        .into(),
        expected_data: m::explain_target("scanNode", false, 0, scan),
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The answer's only warning: the vector index was not used, for `reason`.
pub fn index_unused(reason: &str) -> Value {
    json!(m::object(json!({
        "warnings": [m::object(json!({
            "code": "VECTOR_INDEX_UNUSED",
            "detail": { "field": "body_v", "reason": reason },
            "message": m::nonempty_string(),
        }))],
    })))
}
