#![cfg(target_arch = "wasm32")]

use defra_wasm::DefraClient;
use serde_json::{json, Value};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.bm25.english_analysis")]
async fn english_stems_inflections_and_filters_stop_words() {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": "fulltext_english" })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    client
        .add_collection(
            r#"type Article {
                title: String @fulltext
                body: String @fulltext(language: "EnGLiSh")
            }"#,
        )
        .await
        .unwrap();

    let created: Value = serde_wasm_bindgen::from_value(
        client.exec_request(
            r#"mutation { add_Article(input: {title: "The athlete is running", body: "The athlete is running"}) { title } }"#,
            JsValue::UNDEFINED,
        ).await.unwrap(),
    ).unwrap();
    assert!(created["gql"].get("errors").is_none(), "{created}");

    let result: Value = serde_wasm_bindgen::from_value(
        client
            .exec_request(
                r#"{ Article {
                    defaultLanguage: BM25(query: "runs", fields: ["title"])
                    explicitEnglish: BM25(query: "runs", fields: ["body"])
                    stopWord: BM25(query: "the", fields: ["title"])
                } }"#,
                JsValue::UNDEFINED,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    let article = &result["gql"]["data"]["Article"][0];
    assert!(article["defaultLanguage"].as_f64().unwrap() > 0.0);
    assert!(article["explicitEnglish"].as_f64().unwrap() > 0.0);
    assert_eq!(article["stopWord"].as_f64(), Some(0.0));
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.bm25.browser_language")]
async fn browser_refuses_a_fulltext_language_it_does_not_ship() {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": "fulltext_language" })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    let error = client
        .add_collection(r#"type Article { title: String @fulltext(language: "spanish") }"#)
        .await
        .unwrap_err();

    assert_eq!(
        error.as_string().as_deref(),
        Some("Schema error: unsupported browser full-text language 'spanish'; use 'english'")
    );
}
