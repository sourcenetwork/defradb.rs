//! The shipped browser uses fetch; explicitly lean builds refuse without HTTP.

#![cfg(target_arch = "wasm32")]

use defra_wasm::DefraClient;
use serde_json::{json, Value};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

async fn client() -> (DefraClient, String) {
    let host = option_env!("DEFRA_BROWSER_EMBEDDING_URL").unwrap_or("");
    assert!(
        !host.is_empty(),
        "run through .github/scripts/wasm-browser-tests.py for the HTTP fixture"
    );
    let name = format!("browser_embeddings_{}", js_sys::Date::now());
    let endpoint = format!("{host}/{name}");
    let config = serde_wasm_bindgen::to_value(&json!({"dbName": name})).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    client
        .add_collection(&format!(
            r#"type Article {{
        text: String
        vector: [Float32!] @embedding(fields: ["text"], provider: "openai",
            model: "text-embedding-3-small", url: "{endpoint}")
    }}"#
        ))
        .await
        .unwrap();
    (client, endpoint)
}

async fn execute(client: &mut DefraClient, query: &str) -> Value {
    let value = client
        .exec_request(query, JsValue::UNDEFINED)
        .await
        .unwrap();
    serde_wasm_bindgen::from_value(value).unwrap()
}

async fn requests(endpoint: &str) -> Value {
    let response = JsFuture::from(
        web_sys::window()
            .unwrap()
            .fetch_with_str(&format!("{endpoint}/requests")),
    )
    .await
    .unwrap()
    .dyn_into::<web_sys::Response>()
    .unwrap();
    assert_eq!(response.status(), 200);
    let value = JsFuture::from(response.json().unwrap()).await.unwrap();
    serde_wasm_bindgen::from_value(value).unwrap()
}

async fn supplied_vector(client: &mut DefraClient) {
    let value = execute(
        client,
        r#"mutation {
        add_Article(input: {text: "supplied", vector: [1, 2, 3]}) { text vector }
    }"#,
    )
    .await;
    assert!(value["gql"].get("errors").is_none(), "{value}");
    let document = &value["gql"]["data"]["add_Article"][0];
    assert_eq!(document["text"], "supplied");
    let vector = document["vector"].as_array().unwrap();
    assert_eq!(vector.len(), 3);
    for (got, expected) in vector.iter().zip([1.0, 2.0, 3.0]) {
        assert_eq!(got.as_f64(), Some(expected), "{value}");
    }
}

#[cfg(feature = "embedding-http")]
#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.wasm.remote_embeddings")]
async fn browser_generated_vectors_use_fetch() {
    let (mut client, endpoint) = client().await;
    let value = execute(
        &mut client,
        r#"mutation {
        add_Article(input: {text: "generated"}) { text vector }
    }"#,
    )
    .await;
    assert!(value["gql"].get("errors").is_none(), "{value}");
    assert_eq!(
        value["gql"]["data"]["add_Article"],
        json!([{"text":"generated", "vector":[0.25, 0.5, 0.75]}])
    );
    supplied_vector(&mut client).await;
    let recorded = requests(&endpoint).await;
    let calls = recorded["requests"].as_array().unwrap();
    assert_eq!(
        calls.len(),
        1,
        "caller-supplied vectors must not contact the provider: {recorded}"
    );
    assert_eq!(calls[0]["model"], "text-embedding-3-small");
    assert_eq!(calls[0]["input"], "generated\n");
}

#[cfg(not(feature = "embedding-http"))]
#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.wasm.remote_embeddings")]
async fn lean_browser_refuses_generated_vectors_but_keeps_supplied_ones() {
    let (mut client, endpoint) = client().await;
    let value = execute(
        &mut client,
        r#"mutation {
        add_Article(input: {text: "generated"}) { text vector }
    }"#,
    )
    .await;
    let message = value["gql"]["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("remote embedding requests are not available in this build"),
        "{value}"
    );
    assert!(value["gql"]["data"].is_null(), "{value}");
    supplied_vector(&mut client).await;
    assert_eq!(requests(&endpoint).await, json!({"requests": []}));
}
