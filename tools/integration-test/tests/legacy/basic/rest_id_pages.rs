//! The REST page does a count and a list. Both must see the request transaction.

use super::rest_transactions::request;
use integration_test::TestCluster;
use net::http::{Client, Method, StatusCode};
use serde_json::json;

async fn page(client: &Client, api: &str, tx: Option<&str>, limit: usize, visible: &[String]) {
    let mut result = request(
        client,
        api,
        Method::GET,
        &format!("/collections/Items?limit={limit}&offset=0"),
        tx,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(result["total"], visible.len(), "{result}");
    assert_eq!(result["offset"], 0);
    assert_eq!(result["limit"], limit);
    assert_eq!(result["has_more"], visible.len() > limit);
    let mut ids: Vec<String> = serde_json::from_value(result["doc_ids"].take()).unwrap();
    if limit < visible.len() {
        assert_eq!(ids.len(), 1);
        assert!(visible.contains(&ids[0]), "unexpected ID: {ids:?}");
    } else {
        ids.sort_unstable();
        assert_eq!(ids, visible);
    }
}

#[nuclei::test]
#[mantra_macros::req_test("go.txn.docs.read-own-writes", "go.txn.docs.uncommitted-invisible")]
async fn document_id_pages_count_and_list_the_same_transaction() {
    edge::compat(async move {
        let cluster = TestCluster::builder().rust_nodes(1).build().await.unwrap();
        let api = cluster.api_url(0);
        let client = Client::builder(edge::testing::edge())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let schema = client
            .post(format!("{api}/api/v0/collections"))
            .body("type Items { name: String }")
            .send()
            .await
            .unwrap();
        assert_eq!(
            schema.status(),
            StatusCode::OK,
            "{}",
            schema.text().await.unwrap()
        );

        let mut committed = Vec::new();
        for (finish, names) in [
            (Method::POST, ["one", "two"]),
            (Method::DELETE, ["three", "four"]),
        ] {
            let begin = request(
                &client,
                api,
                Method::POST,
                "/tx",
                None,
                None,
                StatusCode::OK,
            )
            .await;
            let tx = begin["id"].to_string();
            let ids = request(
                &client,
                api,
                Method::POST,
                "/collections/Items",
                Some(&tx),
                Some(json!([{"name": names[0]}, {"name": names[1]}])),
                StatusCode::OK,
            )
            .await;
            let staged: [String; 2] = serde_json::from_value(ids).unwrap();
            let mut inside = committed.clone();
            inside.extend(staged);
            inside.sort_unstable();
            assert!(inside.windows(2).all(|pair| pair[0] != pair[1]));
            page(&client, api, Some(&tx), inside.len(), &inside).await;
            page(&client, api, Some(&tx), 1, &inside).await;
            page(&client, api, None, 2, &committed).await;

            if finish == Method::POST {
                committed = inside;
            }
            request(
                &client,
                api,
                finish,
                &format!("/tx/{tx}"),
                None,
                None,
                StatusCode::OK,
            )
            .await;
            page(&client, api, None, 2, &committed).await;
        }
    })
    .await;
}
