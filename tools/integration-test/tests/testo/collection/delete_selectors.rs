//! Repeating a DELETE selector must not broaden the batch or change its target.
use integration_test::{actions::AddCollection, test_case::State, ClientType};
use net::http::{Client, StatusCode};
use std::collections::BTreeSet;
use testo::prelude::Multiplier;

#[test]
#[mantra_macros::req_test("defra.collection.delete.first_selector")]
fn later_selectors_cannot_change_the_collection_or_scope() {
    let state = testo::action::execute(
        State::default(),
        &ClientType::RustHttp.apply(&[AddCollection {
            sdl: "type Users { name: String } type Books { title: String }".into(),
            ..Default::default()
        }
        .into()]),
    );
    state.http_on("db", |client| async move {
        let users = client.collection_versions().await.unwrap();
        let original = users.iter().find(|v| v.name=="Users").unwrap();
        let books = users.iter().find(|v| v.name=="Books").unwrap();
        client.patch_collection(None, r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#, None).await.unwrap();
        let ids = async || client.collection_versions().await.unwrap().into_iter().map(|v|v.version_id).collect::<BTreeSet<_>>();
        let before = ids().await;
        assert_eq!(before.len(),3);
        let http = Client::new(edge::testing::edge());
        let delete = |query: &str| http.delete(format!("{}/api/v0/collections?{query}",client.base_url()));
        for query in [
            "name=Users&active-only=bad&active-only=true",
            "name=&name=Books",
            "name=%2C%2C&name=Books",
        ] {
            let refused = delete(query).send().await.unwrap();
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(ids().await, before, "{query}");
        }
        let response = delete("name=Users&name=Books&active-only=true&active-only=false").send().await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        assert_eq!(ids().await,BTreeSet::from([original.version_id.clone(),books.version_id.clone()]));
    }).unwrap();
}
