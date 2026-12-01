#![cfg(target_arch = "wasm32")]

use db::index::{fulltext_index_name, IndexManager};
use db::{LensedAutoCommitFetcher, DB};
use defra_wasm::DefraClient;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, FullTextIndexDescription};
use serde_json::{json, Value};
use std::sync::Arc;
use storage::backends::regolith::RegolithStore;
use storage::corekv::{Reader, Store, Writer};
use storage::index::CollectionIndex;
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.bm25.english_analysis")]
#[mantra_macros::req_test("defra.bm25.browser_language")]
async fn english_stems_inflections_and_filters_stop_words() {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": "fulltext_english" })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    client
        .add_collection(
            r#"type Article {
                title: String @fulltext
                body: String @fulltext(language: "EnGLiSh")
                alias: String @fulltext(language: "en")
            }"#,
        )
        .await
        .unwrap();

    let created: Value = serde_wasm_bindgen::from_value(
        client.exec_request(
            r#"mutation { add_Article(input: {title: "The athlete is running", body: "The athlete is running", alias: "The athlete is running"}) { title } }"#,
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
                    alias: BM25(query: "runs", fields: ["alias"])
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
    assert!(article["alias"].as_f64().unwrap() > 0.0);
    assert_eq!(article["stopWord"].as_f64(), Some(0.0));
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.bm25.browser_language")]
async fn browser_refuses_a_fulltext_language_it_does_not_ship() {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": "fulltext_language" })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    let error = client
        .add_collection(r#"type Article { title: String @fulltext(language: "SpANisH") }"#)
        .await
        .unwrap_err();

    assert_eq!(
        error.as_string().as_deref(),
        Some("Schema error: unsupported browser full-text language 'SpANisH'; use 'english'")
    );
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.bm25.browser_language")]
async fn browser_can_use_a_collection_with_an_existing_non_english_index() {
    let mut schema = CollectionVersion::new(
        "Article",
        "v1",
        "articles",
        vec![FieldDescription::new(
            "1",
            "title",
            FieldKind::string(),
            CType::LwwRegister,
        )],
    );
    let mut fulltext = FullTextIndexDescription::new("title");
    fulltext.language = "spanish".into();
    schema.fulltext_indexes = vec![fulltext];
    let manager = IndexManager::from_collection(1, &schema, &Default::default()).unwrap();
    let index = manager
        .get_index(&fulltext_index_name("title"))
        .and_then(|entry| entry.as_fulltext())
        .unwrap();

    let store = RegolithStore::in_memory().unwrap();
    let mut txn = store.new_txn(false).await.unwrap();
    let old_values = ["Los gatos caminan".into()];
    let new_values = ["Los gatos corren".into()];
    index.save(&mut txn, 1, &old_values).await.unwrap();
    assert_eq!(index.stats(&txn).await.unwrap(), (0, 0.0));
    index
        .update(&mut txn, 1, &old_values, &new_values)
        .await
        .unwrap();
    index.delete(&mut txn, 1, &new_values).await.unwrap();
    assert_eq!(index.stats(&txn).await.unwrap(), (0, 0.0));
    assert_eq!(
        index
            .search_scored(&txn, "gato")
            .await
            .unwrap_err()
            .to_string(),
        "unsupported browser full-text language 'spanish'; use 'english'"
    );

    let mut existing_posting = index.key_prefix();
    existing_posting.extend_from_slice(b"gato/1");
    txn.set(&existing_posting, b"posting").await.unwrap();
    index.remove_all(&mut txn).await.unwrap();
    assert!(txn.get(&existing_posting).await.unwrap().is_none());

    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let runner = QueryRunner::new(LensedAutoCommitFetcher::new(db), vec![schema]);
    let response = runner
        .execute(QueryRequest::new(
            r#"{ Article { BM25(query: "gato", fields: ["title"]) } }"#,
        ))
        .await;
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(
        response.errors[0].message,
        "fulltext search error: unsupported browser full-text language 'spanish'; use 'english'"
    );
}
