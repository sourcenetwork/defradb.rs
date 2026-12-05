//! A general join's target-row cap is the runner's `QueryLimits::max_join_rows`.

use document::DocID;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

use crate::executor::{QueryExecutor, QueryRequest};
use crate::limits::QueryLimits;
use crate::runner::QueryRunner;
use crate::test_utils::{doc_from_json, MockFetcher};

fn collection(name: &str, fields: &[&str]) -> CollectionVersion {
    let mut descriptions = vec![FieldDescription::new(
        "0",
        "_docID",
        FieldKind::doc_id(),
        CType::LwwRegister,
    )];
    for (index, field) in fields.iter().enumerate() {
        descriptions.push(FieldDescription::new(
            (index + 1).to_string(),
            *field,
            FieldKind::string(),
            CType::LwwRegister,
        ));
    }
    CollectionVersion::new(name, "v1", format!("coll-{name}"), descriptions)
}

fn runner(max_join_rows: usize) -> QueryRunner<MockFetcher> {
    let fetcher = MockFetcher::new();
    let mut book = doc_from_json(r#"{"title":"One","authorKey":"a"}"#);
    book.set_id(DocID::new_v0_from_seed("book"));
    fetcher.add_doc("Book", book);
    for key in ["a", "b", "c"] {
        let mut author = doc_from_json(&format!(r#"{{"name":"{key}","key":"{key}"}}"#));
        author.set_id(DocID::new_v0_from_seed(&format!("author-{key}")));
        fetcher.add_doc("Author", author);
    }
    QueryRunner::new(
        fetcher,
        vec![
            collection("Book", &["title", "authorKey"]),
            collection("Author", &["name", "key"]),
        ],
    )
    .with_query_limits(QueryLimits {
        max_join_rows,
        ..QueryLimits::default()
    })
}

const QUERY: &str =
    r#"query { Book { title a: _join(collection: "Author", on: {authorKey: "key"}) { name } } }"#;

#[test]
fn a_join_past_the_configured_row_cap_is_refused() {
    workers::block_on(async {
        let response = runner(2).execute(QueryRequest::new(QUERY)).await;
        let messages: Vec<&str> = response.errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains("general join scanned more than 2 target documents"),
            "{messages:?}"
        );

        for rows in [3, 0] {
            let response = runner(rows).execute(QueryRequest::new(QUERY)).await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(
                response.data,
                Some(serde_json::json!({"Book": [{"title": "One", "a": [{"name": "a"}]}]}))
            );
        }
    })
    .unwrap()
}
