#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
    use query::runner::QueryRunner;
    use query::txn::TransactionRegistry;
    use query::{QueryExecutor, QueryRequest};
    use serde_json::json;
    use storage::RegolithStore;
    use wasm_bindgen_test::*;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    #[allow(clippy::arc_with_non_send_sync)]
    async fn query_in_txn_sees_uncommitted_schema() {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(DB::new(store).unwrap());
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        let handle = registry.begin(false).await.unwrap();

        let id = handle.as_str().parse().unwrap();
        registry
            .add_collection_as(
                &defra_core::RequestContext::default().with_txn(Some(id)),
                "type TxnOnly { value: Int }",
                schema::IfExists::Refuse,
            )
            .await
            .unwrap();

        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(Arc::clone(&db)),
            DbCollectionProvider::new_arc(db),
            Arc::clone(&registry),
        );
        let response = runner
            .execute_in_txn(QueryRequest::new("{ TxnOnly { value } }"), &handle)
            .await;

        assert!(
            !response.has_errors(),
            "transaction query failed: {:?}",
            response.errors
        );
        assert_eq!(response.data, Some(json!({ "TxnOnly": [] })));

        registry.discard(&handle).await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn browser_patch_is_visible_only_in_its_transaction_until_commit() {
        use crate::client::DefraClient;
        use wasm_bindgen::JsValue;

        let config = js_sys::JSON::parse(
            &json!({"dbName": format!("txn-patch-{}", js_sys::Date::now())}).to_string(),
        )
        .unwrap();
        let mut client = DefraClient::create(config).await.unwrap();
        client
            .add_collection("type Account { name: String }")
            .await
            .unwrap();
        let txn = client.txn_begin(false).await.unwrap();
        client
            .patch_collection(
                r#"[{"op":"add","path":"/Account/Fields/-","value":{"Name":"email","Kind":11}}]"#,
                JsValue::UNDEFINED,
                Some(txn.clone()),
            )
            .await
            .unwrap();

        let options = js_sys::JSON::parse(&json!({"txnId": txn}).to_string()).unwrap();
        let uncommitted = client
            .exec_request("{ Account { email } }", options)
            .await
            .unwrap();
        let uncommitted: serde_json::Value = crate::bindings::from_js(uncommitted).unwrap();
        assert_eq!(uncommitted["gql"]["data"], json!({"Account": []}));

        let outside = client
            .exec_request("{ Account { email } }", JsValue::UNDEFINED)
            .await
            .unwrap();
        let outside: serde_json::Value = crate::bindings::from_js(outside).unwrap();
        assert!(outside["gql"]["errors"].is_array());

        client.txn_commit(&txn).await.unwrap();
        let committed = client
            .exec_request("{ Account { email } }", JsValue::UNDEFINED)
            .await
            .unwrap();
        let committed: serde_json::Value = crate::bindings::from_js(committed).unwrap();
        assert_eq!(committed["gql"]["data"], json!({"Account": []}));
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn browser_lists_lenses_inside_a_transaction() {
        use crate::client::DefraClient;

        let config = js_sys::JSON::parse(
            &json!({"dbName": format!("txn-list-lenses-{}", js_sys::Date::now())}).to_string(),
        )
        .unwrap();
        let mut client = DefraClient::create(config).await.unwrap();
        let txn = client.txn_begin(false).await.unwrap();
        let listed = client.list_lenses(Some(txn.clone())).await.unwrap();
        let listed: serde_json::Value = crate::bindings::from_js(listed).unwrap();
        assert_eq!(listed, json!({}));
        client.txn_discard(&txn).await.unwrap();
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn browser_sets_an_active_version_only_in_its_transaction() {
        use crate::client::DefraClient;
        use wasm_bindgen::JsValue;

        let config = js_sys::JSON::parse(
            &json!({"dbName": format!("txn-set-active-{}", js_sys::Date::now())}).to_string(),
        )
        .unwrap();
        let mut client = DefraClient::create(config).await.unwrap();
        client
            .add_collection("type Account { name: String }")
            .await
            .unwrap();
        let versions: serde_json::Value =
            crate::bindings::from_js(client.get_collections().unwrap()).unwrap();
        let first = versions[0]["VersionID"].as_str().unwrap().to_owned();
        let patch =
            r#"[{"op":"add","path":"/Account/Fields/-","value":{"Name":"email","Kind":11}}]"#;
        client
            .patch_collection(patch, JsValue::UNDEFINED, None)
            .await
            .unwrap();

        let txn = client.txn_begin(false).await.unwrap();
        client
            .set_active_collection_version(&first, Some(txn.clone()))
            .await
            .unwrap();
        let options = js_sys::JSON::parse(&json!({"txnId": txn}).to_string()).unwrap();
        let inside = client
            .exec_request("{ Account { email } }", options)
            .await
            .unwrap();
        let inside: serde_json::Value = crate::bindings::from_js(inside).unwrap();
        assert!(inside["gql"]["errors"].is_array(), "{inside}");

        let outside = client
            .exec_request("{ Account { email } }", JsValue::UNDEFINED)
            .await
            .unwrap();
        let outside: serde_json::Value = crate::bindings::from_js(outside).unwrap();
        assert_eq!(outside["gql"]["data"], json!({"Account": []}));

        client.txn_discard(&txn).await.unwrap();
        client.close().await.unwrap();
    }
}
