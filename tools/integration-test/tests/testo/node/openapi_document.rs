//! A running node answers `GET /openapi.json` with the document of the routes
//! it serves, and `GET /openapi.rs.json` with the same document. Only a Rust
//! node serves it, so the scenario does not run under go-http.

use integration_test::actions::{HttpAuth, OpenApiDocument};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// A root route with no security, which the document must not mount under
/// `/api/v0`.
fn exempt_root_route() -> Value {
    m::object(json!({
        "servers": [{ "url": "/" }],
        "get": m::object(json!({ "security": [], "x-defra-permission": "exempt" })),
    }))
}

/// What the document must say: Go's dialect, Go's operations unchanged, and
/// the security each generated operation carries.
fn served_document() -> Value {
    json!({
        "status": 200,
        "contentType": "application/json",
        "document": m::all(json!([
            m::object(json!({
                "openapi": "3.0.3",
                "components": m::object(json!({
                    "schemas": m::object(json!({
                        "collection": m::object(json!({
                            "properties": m::object(json!({
                                "ViewStorage": m::object(json!({
                                    "type": "string",
                                    "enum": ["OnDemand", "MaterializedPerPull", "Materialized"],
                                    "default": "Materialized",
                                })),
                            })),
                        })),
                        "rust_error": m::object(json!({
                            "type": "object",
                            "required": ["error"],
                            "properties": m::object(json!({
                                "error": m::object(json!({ "type": "string" })),
                                "code": m::object(json!({ "type": "string" })),
                                "outcome": m::object(json!({
                                    "type": "string",
                                    "enum": ["aborted", "indeterminate"],
                                })),
                            })),
                        })),
                    })),
                    "responses": m::object(json!({
                        "rust_error": m::object(json!({
                            "description": m::substring("HttpError"),
                            "content": {
                                "application/json": {
                                    "schema": m::json_reference("#/components/schemas/rust_error"),
                                },
                            },
                        })),
                    })),
                })),
                "paths": m::object(json!({
                    "/graphql": m::object(json!({
                        "post": m::object(json!({
                            "operationId": "post_graphql",
                            "tags": ["graphql"],
                        })),
                    })),
                    "/storage/stats": m::object(json!({
                        "get": m::object(json!({
                            "x-defra-permission": "dynamic",
                            "parameters": [m::object(json!({
                                "name": "versions",
                                "in": "query",
                                "schema": {"type": "boolean", "default": false},
                            }))],
                            "responses": m::object(json!({
                                "default": m::json_reference("#/components/responses/rust_error"),
                            })),
                        })),
                    })),
                    "/health-check": exempt_root_route(),
                    "/openapi.json": exempt_root_route(),
                    "/openapi.rs.json": exempt_root_route(),
                    "/version": m::object(json!({
                        "get": m::object(json!({ "security": [] })),
                    })),
                    "/events": m::object(json!({
                        "get": m::object(json!({
                            "security": [{}, { "bearerToken": [] }],
                            "x-defra-permission": "dynamic",
                        })),
                    })),
                })),
            })),
            m::not(m::object(json!({
                "paths": m::object(json!({
                    "/graphql/ws": m::object(json!({
                        "get": m::object(json!({
                            "operationId": m::nonempty_string(),
                        })),
                    })),
                })),
            }))),
            m::not(m::object(json!({
                "components": m::object(json!({
                    "schemas": m::object(json!({
                        "collection": m::object(json!({
                            "properties": m::object(json!({
                                "IsMaterialized": m::object(json!({})),
                            })),
                        })),
                    })),
                })),
            }))),
            m::same("document"),
        ])),
    })
}

#[test]
#[mantra_macros::req_test("defra.http.openapi")]
fn a_node_serves_the_document_of_its_routes_and_its_alias() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            OpenApiDocument {
                expected_data: served_document(),
                ..Default::default()
            }
            .into(),
            OpenApiDocument {
                alias: true,
                expected_data: served_document(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

/// `/graphql/ws` is not a route: every API mount answers it as an unknown
/// path. Only the HTTP clients send a raw request with a token.
#[test]
#[mantra_macros::req_test("defra.http.openapi")]
fn a_node_does_not_serve_graphql_ws() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: ["/api/v0", "/api/v1", "/api"]
            .into_iter()
            .map(|mount| {
                HttpAuth {
                    get: Some(Text::from(format!("{mount}/graphql/ws"))),
                    expected_data: m::object(json!({ "status": 404 })),
                    common: Common {
                        identity_seed: Some(1),
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .into()
            })
            .collect(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
