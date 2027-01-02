//! A Blob filter compares `{hash, size}` through the real planner and runner,
//! on every path a request reaches one: a root scan, a join, a mutation filter
//! and a related count (`defra.blob.filter`).

use std::sync::Arc;

use db::{DbCollectionProvider, LensedAutoCommitFetcher};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryRequest, QueryResponse};
use serde_json::{json, Value};

use crate::common::fixture::make_test_db_with_bus;

/// `Recording` reaches `Artist` both ways, so a nested selection or a related
/// count plans a join while a bare root query does not.
const SDL: &str = "type Recording { title: String audio: Blob artist: Artist }
                   type Artist { name: String recordings: [Recording] }";

const HELLO: &str = "aGVsbG8=";
const WORLD: &str = "d29ybGQ=";

/// The GraphQL object a `{hash, size}` identity is written as. A GraphQL
/// object's keys are names, so JSON's quoted keys do not parse.
fn identity_literal(identity: &Value) -> String {
    format!("{{hash: {}, size: {}}}", identity["hash"], identity["size"])
}

/// Build the request from `template`, holding `first` in place of every
/// `IDENTITY` and `second` in place of every `IDENTITY2`, so a test never
/// escapes a brace by hand.
fn with_identities(template: &str, first: &Value, second: Option<&Value>) -> String {
    // `IDENTITY2` first: replacing `IDENTITY` would eat its prefix.
    let request = match second {
        Some(second) => template.replace("IDENTITY2", &identity_literal(second)),
        None => template.to_owned(),
    };
    request.replace("IDENTITY", &identity_literal(first))
}

/// [`with_identities`] for a request holding one identity.
fn with_identity(template: &str, identity: &Value) -> String {
    with_identities(template, identity, None)
}

async fn executor() -> Arc<dyn QueryExecutor> {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();

    Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        ))),
    )
}

async fn run(executor: &dyn QueryExecutor, request: &str) -> QueryResponse {
    executor
        .execute_prepared(QueryRequest::new(request), None)
        .await
}

fn data(response: &QueryResponse) -> Value {
    assert!(!response.has_errors(), "{:?}", response.errors);
    serde_json::to_value(response.data.clone()).unwrap()
}

fn refusal(response: &QueryResponse) -> String {
    response
        .errors
        .first()
        .map(|error| error.message.clone())
        .expect("the request is refused")
}

/// Create a `Recording` holding the bytes `base64` names, linked to `artist`.
async fn add_recording(
    executor: &dyn QueryExecutor,
    title: &str,
    base64: &str,
    artist: Option<&str>,
) -> String {
    let link = match artist {
        Some(id) => format!(r#", artist: "{id}""#),
        None => String::new(),
    };
    let created = data(
        &run(
            executor,
            &format!(
                r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{base64}"{link}}}) {{ _docID }} }}"#
            ),
        )
        .await,
    );
    created["add_Recording"][0]["_docID"]
        .as_str()
        .expect("a created Recording names its ID")
        .to_owned()
}

async fn add_artist(executor: &dyn QueryExecutor, name: &str) -> String {
    let created = data(
        &run(
            executor,
            &format!(r#"mutation {{ add_Artist(input: {{name: "{name}"}}) {{ _docID }} }}"#),
        )
        .await,
    );
    created["add_Artist"][0]["_docID"]
        .as_str()
        .expect("a created Artist names its ID")
        .to_owned()
}

/// The `{hash, size}` identity the Recording titled `title` reads back, which
/// is the value a filter on the field takes.
async fn identity(executor: &dyn QueryExecutor, title: &str) -> Value {
    let read = data(
        &run(
            executor,
            &format!(
                r#"{{ Recording(filter: {{title: {{_eq: "{title}"}}}}) {{ audio {{ hash size }} }} }}"#
            ),
        )
        .await,
    );
    let audio = read["Recording"][0]["audio"].clone();
    assert!(audio["hash"].is_string(), "{read}");
    json!({ "hash": audio["hash"], "size": audio["size"] })
}

/// The titles a request answers, in the order it answers them.
fn titles(response: &QueryResponse, field: &str) -> Vec<String> {
    data(response)[field]
        .as_array()
        .expect("a list of documents")
        .iter()
        .map(|doc| doc["title"].as_str().expect("a title").to_owned())
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_equality_filter_selects_the_document_holding_that_value() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;

        let hit = run(
            executor,
            &with_identity(
                "{ Recording(filter: {audio: {_eq: IDENTITY}}) { title } }",
                &hello,
            ),
        )
        .await;
        assert_eq!(titles(&hit, "Recording"), ["talk"]);

        // The same hash at another size is another value.
        let other_size = json!({ "hash": hello["hash"], "size": 4242 });
        let miss = run(
            executor,
            &with_identity(
                "{ Recording(filter: {audio: {_eq: IDENTITY}}) { title } }",
                &other_size,
            ),
        )
        .await;
        assert!(titles(&miss, "Recording").is_empty(), "{miss:?}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_equality_filter_matches_through_a_nested_selection() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        let ann = add_artist(executor, "ann").await;
        add_recording(executor, "talk", HELLO, Some(&ann)).await;
        add_recording(executor, "hum", WORLD, Some(&ann)).await;
        let hello = identity(executor, "talk").await;

        // The join builds its own scan mapping, which must carry the marking.
        let hit = run(
            executor,
            &with_identity(
                "{ Recording(filter: {audio: {_eq: IDENTITY}}) { title artist { name } } }",
                &hello,
            ),
        )
        .await;
        assert_eq!(titles(&hit, "Recording"), ["talk"]);
        assert_eq!(
            data(&hit)["Recording"][0]["artist"]["name"],
            json!("ann"),
            "the join is answered beside the filter"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.in")]
fn a_blob_filter_lists_values_under_in_or_and_not() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;
        let world = identity(executor, "hum").await;

        let listed = data(
            &run(
                executor,
                &with_identities(
                    "{ Recording(filter: {audio: {_in: [IDENTITY, IDENTITY2]}}) { title } }",
                    &hello,
                    Some(&world),
                ),
            )
            .await,
        );
        assert_eq!(listed["Recording"].as_array().map(Vec::len), Some(2));

        let neither = run(
            executor,
            &with_identities(
                "{ Recording(filter: {audio: {_nin: [IDENTITY, IDENTITY2]}}) { title } }",
                &hello,
                Some(&world),
            ),
        )
        .await;
        assert!(titles(&neither, "Recording").is_empty(), "{neither:?}");

        let either = run(
            executor,
            &with_identity(
                "{ Recording(filter: {_or: [{audio: {_eq: IDENTITY}}, {title: {_eq: \"talk\"}}]}) { title } }",
                &world,
            ),
        )
        .await;
        assert_eq!(titles(&either, "Recording"), ["talk", "hum"]);

        let not = run(
            executor,
            &with_identity(
                "{ Recording(filter: {_not: {audio: {_eq: IDENTITY}}}) { title } }",
                &hello,
            ),
        )
        .await;
        assert_eq!(titles(&not, "Recording"), ["hum"]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_identity_passed_as_a_variable_filters_the_same() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;

        let hit = executor
            .execute_prepared(
                QueryRequest::new(
                    "query ($f: RecordingFilterArg) { Recording(filter: $f) { title } }",
                )
                .with_variables(json!({ "f": { "audio": { "_eq": hello } } })),
                None,
            )
            .await;
        assert_eq!(titles(&hit, "Recording"), ["talk"]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_selects_the_document_an_update_or_a_delete_changes() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;
        let world = identity(executor, "hum").await;

        let updated = data(
            &run(
                executor,
                &format!(
                    "mutation {{ update_Recording(filter: {{audio: {{_eq: {}}}}}, input: {{title: \"renamed\"}}) {{ title }} }}",
                    identity_literal(&hello)
                ),
            )
            .await,
        );
        assert_eq!(
            updated["update_Recording"][0]["title"],
            json!("renamed"),
            "{updated}"
        );

        let deleted = data(
            &run(
                executor,
                &format!(
                    "mutation {{ delete_Recording(filter: {{audio: {{_eq: {}}}}}) {{ _docID }} }}",
                    identity_literal(&world)
                ),
            )
            .await,
        );
        assert_eq!(
            deleted["delete_Recording"]
                .as_array()
                .expect("a list of deleted documents")
                .len(),
            1,
            "{deleted}"
        );

        let left = run(executor, "{ Recording { title } }").await;
        assert_eq!(titles(&left, "Recording"), ["renamed"]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_related_count_filtered_by_a_blob_counts_the_related_documents() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        let ann = add_artist(executor, "ann").await;
        add_recording(executor, "talk", HELLO, Some(&ann)).await;
        add_recording(executor, "hum", WORLD, Some(&ann)).await;
        let hello = identity(executor, "talk").await;

        let counted = data(
            &run(
                executor,
                &with_identity(
                    "{ Artist { name COUNT(recordings: {filter: {audio: {_eq: IDENTITY}}}) } }",
                    &hello,
                ),
            )
            .await,
        );
        assert_eq!(counted["Artist"][0]["COUNT"], json!(1), "{counted}");

        let all = data(&run(executor, "{ Artist { name COUNT(recordings: {}) } }").await);
        assert_eq!(all["Artist"][0]["COUNT"], json!(2), "{all}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_grouped_count_filtered_by_a_blob_counts_the_group_it_holds() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "live", HELLO, None).await;
        add_recording(executor, "live", WORLD, None).await;
        let hello = identity(executor, "live").await;

        let counted = data(
            &run(
                executor,
                &with_identity(
                    "{ Recording(groupBy: [title]) { title COUNT(GROUP: {filter: {audio: {_eq: IDENTITY}}}) } }",
                    &hello,
                ),
            )
            .await,
        );
        assert_eq!(counted["Recording"][0]["COUNT"], json!(1), "{counted}");

        let all = data(
            &run(
                executor,
                "{ Recording(groupBy: [title]) { title COUNT(GROUP: {}) } }",
            )
            .await,
        );
        assert_eq!(all["Recording"][0]["COUNT"], json!(2), "{all}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn an_aliased_blob_compares_by_identity() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;

        let hit = data(
            &run(
                executor,
                &with_identity(
                    "{ Recording(filter: {_alias: {a: {_eq: IDENTITY}}}) { a: audio { hash size } } }",
                    &hello,
                ),
            )
            .await,
        );
        assert_eq!(hit["Recording"].as_array().map(Vec::len), Some(1), "{hit}");
        assert_eq!(hit["Recording"][0]["a"]["hash"], hello["hash"], "{hit}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.like")]
fn a_pattern_operator_on_a_blob_is_refused_under_an_alias_and_an_aggregate_filter() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        let ann = add_artist(executor, "ann").await;
        add_recording(executor, "talk", HELLO, Some(&ann)).await;

        let aliased = run(
            executor,
            r#"{ Recording(filter: {_alias: {a: {_like: "%FF99%"}}}) { a: audio { hash } } }"#,
        )
        .await;
        assert_eq!(
            refusal(&aliased),
            "_like is not supported on a Blob field. Field: Recording.audio"
        );

        let aggregated = run(
            executor,
            r#"{ Artist { COUNT(recordings: {filter: {audio: {_like: "%FF99%"}}}) } }"#,
        )
        .await;
        assert_eq!(
            refusal(&aggregated),
            "_like is not supported on a Blob field. Field: Recording.audio"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.order")]
fn ordering_by_a_blob_is_refused_at_the_root_and_in_a_nested_select() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        let ann = add_artist(executor, "ann").await;
        add_recording(executor, "talk", HELLO, Some(&ann)).await;

        let root = run(executor, "{ Recording(order: {audio: ASC}) { title } }").await;
        assert_eq!(
            refusal(&root),
            "ordering is not supported on a Blob field. Field: Recording.audio"
        );

        let nested = run(
            executor,
            "{ Artist { name recordings(order: {audio: ASC}) { title } } }",
        )
        .await;
        assert_eq!(
            refusal(&nested),
            "ordering is not supported on a Blob field. Field: Recording.audio"
        );

        // `explain` loads the collections only when the check recurses.
        let explained = run(
            executor,
            "query @explain { Artist { name recordings(order: {audio: ASC}) { title } } }",
        )
        .await;
        assert_eq!(
            refusal(&explained),
            "ordering is not supported on a Blob field. Field: Recording.audio"
        );

        // Ordering by another field is served as usual.
        let ordered = run(executor, "{ Recording(order: {title: ASC}) { title } }").await;
        assert_eq!(titles(&ordered, "Recording"), ["talk"]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.other_field")]
fn a_filter_on_another_field_answers_the_blob_identity_it_selects() {
    workers::block_on(async {
        let executor = executor().await;
        let executor = executor.as_ref();
        add_recording(executor, "talk", HELLO, None).await;
        add_recording(executor, "hum", WORLD, None).await;
        let hello = identity(executor, "talk").await;

        let read = data(
            &run(
                executor,
                r#"{ Recording(filter: {title: {_eq: "talk"}}) { title audio { hash size } } }"#,
            )
            .await,
        );
        assert_eq!(
            read["Recording"][0]["audio"]["hash"], hello["hash"],
            "{read}"
        );
        assert_eq!(
            read["Recording"][0]["audio"]["size"], hello["size"],
            "{read}"
        );
    })
    .unwrap()
}
