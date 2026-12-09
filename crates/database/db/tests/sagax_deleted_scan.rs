//! The raw collection scan finds deletion markers by walking them beside the documents:
//! results match the runner without compiled queries for every pattern of deletions.

use std::sync::Arc;

use db::DB;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use proptest::prelude::*;
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::Value as JsonValue;
use storage::RegolithStore;

const SDL: &str = r#"
    type User { name: String }
    type Task { title: String }
"#;

#[derive(Debug, Clone)]
enum Pattern {
    Random(Vec<bool>),
    None,
    All,
    Ends,
    Run { from: usize, len: usize },
}

impl Pattern {
    fn mask(&self, count: usize) -> Vec<bool> {
        match self {
            Pattern::Random(bits) => (0..count).map(|i| bits[i % bits.len()]).collect(),
            Pattern::None => vec![false; count],
            Pattern::All => vec![true; count],
            Pattern::Ends => (0..count).map(|i| i == 0 || i + 1 == count).collect(),
            Pattern::Run { from, len } => (0..count)
                .map(|i| i >= from % count && i < from % count + len)
                .collect(),
        }
    }
}

fn pattern() -> impl Strategy<Value = Pattern> {
    prop_oneof![
        prop::collection::vec(any::<bool>(), 1..40).prop_map(Pattern::Random),
        Just(Pattern::None),
        Just(Pattern::All),
        Just(Pattern::Ends),
        (0..40usize, 9..25usize).prop_map(|(from, len)| Pattern::Run { from, len }),
    ]
}

async fn run_json(runner: &impl QueryExecutor, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert!(
        !resp.has_errors(),
        "query `{gql}` errored: {:?}",
        resp.errors
    );
    resp.data.expect("response data")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn deletion_flags_match_without_compiled_queries(
        users in 1..40usize,
        tasks in 1..40usize,
        user_pattern in pattern(),
        task_pattern in pattern(),
        limit in 1..12usize,
    ) {
        workers::block_on(async move {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::open_from_arc(store).await.unwrap());
            let versions = db.add_collection(&RequestContext::ambient(), SDL).await.unwrap();
            let user = versions.iter().find(|v| v.name == "User").unwrap().clone();
            let task = versions.iter().find(|v| v.name == "Task").unwrap().clone();
            let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
            for (collection, version, field, count, pattern) in [
                ("User", &user, "name", users, &user_pattern),
                ("Task", &task, "title", tasks, &task_pattern),
            ] {
                let mask = pattern.mask(count);
                for (index, deleted) in mask.into_iter().enumerate() {
                    let mut doc = Document::new(version.clone());
                    doc.set(field, NormalValue::String(format!("d{index:03}"))).unwrap();
                    let created = mutator.create(collection, doc).await.unwrap();
                    if deleted {
                        mutator.delete(collection, &created.doc_id).await.unwrap();
                    }
                }
            }

            let both = vec![user, task];
            let plain = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), both.clone());
            let compiled = QueryRunner::new(db::AutoCommitFetcher::new(db), both)
                .with_default_sagax()
                .unwrap();
            for (collection, field) in [("User", "name"), ("Task", "title")] {
                for query in [
                    format!("query {{ {collection} {{ {field} _deleted }} }}"),
                    format!("query {{ {collection}(limit: {limit}) {{ {field} }} }}"),
                    format!("query {{ {collection}(showDeleted: true) {{ {field} _deleted }} }}"),
                    format!("query {{ {collection}(showDeleted: true, limit: {limit}) {{ {field} _deleted }} }}"),
                    format!("query {{ {collection}(showDeleted: true) {{ _docID {field} _deleted }} }}"),
                ] {
                    prop_assert_eq!(
                        run_json(&plain, &query).await,
                        run_json(&compiled, &query).await,
                        "mismatch for {}", query
                    );
                }
            }
            Ok::<(), TestCaseError>(())
        })
        .unwrap()?;
    }
}
