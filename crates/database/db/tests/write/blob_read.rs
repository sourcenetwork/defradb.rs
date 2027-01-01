//! A Blob reads as `{hash size bytes}` on every path; over the cap, its identity is answered beside the refusal.

use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::rest::{RestOperations, RestOperationsImpl};
use query::{QueryExecutor, QueryLimits, QueryRequest, QueryResponse, QueryRunner};

use crate::common::fixture::make_test_db_with_bus;

const BLOB_SDL: &str = "type Recording { title: String audio: Blob }";

const RELATION_SDL: &str = "\
    type Recording { title: String audio: Blob albums: [Album] }
    type Album { title: String cover: Blob recording: Recording }";

/// A database holding `sdl`, and the node answering over it with `cap` bytes
/// of Blob value at most.
async fn node(sdl: &str, cap: u64) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();

    let runner = Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )))
        .with_query_limits(QueryLimits {
            max_blob_response_bytes: cap,
            ..QueryLimits::default()
        }),
    );
    (db, runner)
}

async fn executor(sdl: &str, cap: u64) -> Arc<dyn QueryExecutor> {
    node(sdl, cap).await.1
}

async fn run(executor: &dyn QueryExecutor, request: &str) -> QueryResponse {
    executor
        .execute_prepared(QueryRequest::new(request), None)
        .await
}

/// Create one `Recording` holding the 5 bytes `hello`, and answer its ID.
async fn a_recording(executor: &dyn QueryExecutor) -> String {
    let created = run(
        executor,
        r#"mutation { add_Recording(input: {title: "talk", audio: "aGVsbG8="}) { _docID } }"#,
    )
    .await;
    assert!(!created.has_errors(), "{:?}", created.errors);
    let created = serde_json::to_value(&created.data).unwrap();
    created["add_Recording"][0]["_docID"]
        .as_str()
        .expect("a created Recording names its ID")
        .to_owned()
}

fn first_error(response: &QueryResponse) -> Option<&str> {
    response.errors.first().map(|error| error.message.as_str())
}

#[test]
fn a_configured_blob_response_cap_refuses_the_bytes_it_would_send() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 4).await;
        a_recording(executor.as_ref()).await;

        let read = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        assert_eq!(
            first_error(&read),
            Some(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
                 read it with bytes(offset:, length:)"
            )
        );
        let data = serde_json::to_value(&read.data).unwrap();
        assert!(
            data["Recording"][0]["audio"].get("bytes").is_none(),
            "a refusal carries no partial base64: {data}"
        );
    })
    .unwrap()
}

#[test]
fn a_blob_reached_through_a_relation_is_projected_as_its_members() {
    workers::block_on(async {
        let executor = executor(RELATION_SDL, 4).await;
        let recording = a_recording(executor.as_ref()).await;
        let created = run(
            executor.as_ref(),
            &format!(
                r#"mutation {{ add_Album(input: {{title: "live", recording: "{recording}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let read = run(
            executor.as_ref(),
            "{ Album { recording { audio { hash size } } } }",
        )
        .await;

        assert!(!read.has_errors(), "{:?}", read.errors);
        let data = serde_json::to_value(&read.data).unwrap();
        let audio = &data["Album"][0]["recording"]["audio"];
        assert!(audio["hash"].is_string(), "{audio}");
        assert_eq!(audio["size"], 5);
        assert!(
            audio.get("bytes").is_none(),
            "only the selected members are read: {audio}"
        );
    })
    .unwrap()
}

#[test]
fn a_blob_reached_through_a_relation_is_capped_like_a_root_one() {
    workers::block_on(async {
        let executor = executor(RELATION_SDL, 4).await;
        let recording = a_recording(executor.as_ref()).await;
        let created = run(
            executor.as_ref(),
            &format!(
                r#"mutation {{ add_Album(input: {{title: "live", recording: "{recording}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let read = run(
            executor.as_ref(),
            "{ Album { recording { audio { hash size bytes } } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
                 read it with bytes(offset:, length:)"
            )
        );
        let data = read.data.expect("the data is answered beside the refusal");
        let audio = &data["Album"][0]["recording"]["audio"];
        assert_eq!(audio["size"], 5, "{data}");
        assert!(audio["hash"].is_string(), "hash is uncapped and answered: {data}");
        assert!(
            audio.get("bytes").is_none(),
            "a refusal carries no partial base64: {data}"
        );
    })
    .unwrap()
}

#[test]
fn a_blob_field_selected_without_members_is_refused() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 1_048_576).await;

        let read = run(executor.as_ref(), "{ Recording { audio } }").await;

        assert_eq!(
            first_error(&read),
            Some(
                "Field \"audio\" of type \"Blob\" must have a selection of subfields. \
                 Did you mean \"audio { ... }\"?"
            )
        );
    })
    .unwrap()
}

#[test]
fn the_embedded_path_answers_hash_and_size_beside_the_cap_refusal() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 4).await;
        a_recording(executor.as_ref()).await;

        let read = run(
            executor.as_ref(),
            "{ Recording { audio { hash size bytes } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
                 read it with bytes(offset:, length:)"
            )
        );
        let data = read.data.expect("the data is answered beside the refusal");
        assert_eq!(data["Recording"][0]["audio"]["size"], 5);
        assert!(
            data["Recording"][0]["audio"]["hash"].is_string(),
            "hash is uncapped and answered: {data}"
        );
    })
    .unwrap()
}

#[test]
fn a_negative_offset_is_refused_naming_the_field_and_the_offset() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 1_048_576).await;
        a_recording(executor.as_ref()).await;

        let read = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: -1) } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some("bytes offset must not be negative. Field: Recording.audio, Offset: -1")
        );
    })
    .unwrap()
}

#[test]
fn a_blob_member_the_type_does_not_define_names_only_that_member() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 1_048_576).await;

        let read = run(executor.as_ref(), "{ Recording { audio { sha256 } } }").await;

        assert_eq!(
            first_error(&read),
            Some("Cannot query field \"sha256\" on type \"Blob\".")
        );
    })
    .unwrap()
}

#[test]
fn a_negative_length_is_refused_naming_the_field_and_the_length() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 1_048_576).await;
        a_recording(executor.as_ref()).await;

        let read = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 0, length: -1) } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some("bytes length must not be negative. Field: Recording.audio, Length: -1")
        );
    })
    .unwrap()
}

#[test]
fn a_slice_over_the_cap_is_refused_reporting_the_bytes_it_would_send() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 4).await;
        a_recording(executor.as_ref()).await;

        let read = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 0, length: 5) } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 5, Cap: 4; \
                 read it with bytes(offset:, length:)"
            )
        );
    })
    .unwrap()
}

#[test]
fn a_blob_reached_through_a_one_to_many_relation_is_projected_as_its_members() {
    workers::block_on(async {
        let executor = executor(RELATION_SDL, 4).await;
        let created = run(
            executor.as_ref(),
            r#"mutation { add_Recording(input: {title: "talk"}) { _docID } }"#,
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let data = serde_json::to_value(&created.data).unwrap();
        let recording = data["add_Recording"][0]["_docID"].as_str().unwrap().to_owned();

        let created = run(
            executor.as_ref(),
            &format!(
                r#"mutation {{ add_Album(input: {{title: "live", cover: "aGVsbG8=", recording: "{recording}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let read = run(executor.as_ref(), "{ Recording { albums { cover { hash size } } } }").await;

        assert!(!read.has_errors(), "{:?}", read.errors);
        let data = serde_json::to_value(&read.data).unwrap();
        let cover = &data["Recording"][0]["albums"][0]["cover"];
        assert!(cover["hash"].is_string(), "{cover}");
        assert_eq!(cover["size"], 5);
        assert!(
            cover.get("bytes").is_none(),
            "only the selected members are read: {cover}"
        );
    })
    .unwrap()
}

/// The stored query of `source`, as a peer's definition may store it.
fn stored_query(source: &str) -> serde_json::Value {
    let source = query::parse_query_with_limits(source, None, QueryLimits::default())
        .unwrap()
        .remove(0);
    query::select_to_go_json(&source)
}

/// Stores `sdl` over `stored` as a view, without the check adding one makes.
async fn store_view(database: &DB, sdl: &str, stored: serde_json::Value) {
    let mut view = query::parse_sdl_with_known_collections(sdl, Default::default())
        .unwrap()
        .remove(0);
    view.query = Some(schema::QuerySource::new(stored));
    database
        .create_view_collections_as(&RequestContext::ambient(), vec![view], None, None)
        .await
        .expect("store the view");
}

/// Stores a materialized view of every recording's title and audio.
async fn a_view(database: &DB) {
    store_view(
        database,
        "type RecordingView { title: String audio: Blob }",
        stored_query("query { Recording { title audio { hash size bytes } } }"),
    )
    .await;
}

#[test]
fn a_view_stored_with_two_members_under_one_name_is_refused_when_read() {
    workers::block_on(async {
        let (database, executor) = node(BLOB_SDL, 1_048_576).await;
        a_recording(executor.as_ref()).await;
        let mut stored =
            stored_query("query { Recording { title audio { bytes(offset: 0, length: 2) } } }");
        let audio = stored["Fields"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|field| field["Name"] == "audio")
            .and_then(|field| field["Fields"].as_array_mut())
            .expect("the source selects audio's members");
        let mut second = audio[0].clone();
        second["Arguments"]["offset"] = 2.into();
        audio.push(second);
        store_view(
            &database,
            "type RecordingView @storage(mode: OnDemand) { title: String audio: Blob }",
            stored,
        )
        .await;

        let read = run(executor.as_ref(), "{ RecordingView { audio { bytes } } }").await;

        assert!(read.has_errors(), "{:?}", read.errors);
        let refused = first_error(&read).unwrap_or_default();
        assert!(
            refused.contains(
                "two members of a Blob are answered under one name. \
                 Field: Recording.audio, Name: bytes"
            ),
            "{refused}"
        );
    })
    .unwrap()
}

async fn refresh(database: &Arc<DB>) -> db::Result<()> {
    database
        .refresh_views(db::CollectionSelector::with_names(vec![
            "RecordingView".to_string()
        ]))
        .await
}

#[test]
fn a_materialized_view_over_a_blob_projects_it_each_time_it_is_read() {
    workers::block_on(async {
        let (database, executor) = node(BLOB_SDL, 1_048_576).await;
        a_recording(executor.as_ref()).await;
        a_view(&database).await;
        refresh(&database).await.expect("materialize the view");

        for _ in 0..2 {
            let answered = run(executor.as_ref(), "{ RecordingView { audio { bytes } } }").await;
            assert!(!answered.has_errors(), "{:?}", answered.errors);
            let data = serde_json::to_value(&answered.data).unwrap();
            assert_eq!(data["RecordingView"][0]["audio"]["bytes"], "aGVsbG8=");
        }
    })
    .unwrap()
}

#[test]
fn a_version_query_keeps_the_refusal_of_the_blob_it_reads() {
    workers::block_on(async {
        let executor = executor(BLOB_SDL, 1_048_576).await;
        a_recording(executor.as_ref()).await;

        let read = run(
            executor.as_ref(),
            "{ Recording { title _version { cid } audio { bytes(offset: -1) } } }",
        )
        .await;

        assert_eq!(
            first_error(&read),
            Some("bytes offset must not be negative. Field: Recording.audio, Offset: -1")
        );
    })
    .unwrap()
}

#[test]
fn a_refresh_that_cannot_read_a_value_fails_and_keeps_the_rows_it_had() {
    workers::block_on(async {
        let (database, executor) = node(BLOB_SDL, 1_048_576).await;
        let id = a_recording(executor.as_ref()).await;
        a_view(&database).await;
        refresh(&database).await.expect("materialize the view");
        let over = STANDARD.encode(vec![7u8; 1_048_577]);
        let updated = run(
            executor.as_ref(),
            &format!(
                r#"mutation {{ update_Recording(docID: "{id}", input: {{audio: "{over}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        assert!(!updated.has_errors(), "{:?}", updated.errors);

        let refused = refresh(&database).await.unwrap_err().to_string();

        assert!(refused.contains("exceeds the cap"), "{refused}");
        let kept = run(executor.as_ref(), "{ RecordingView { audio { bytes } } }").await;
        assert!(!kept.has_errors(), "{:?}", kept.errors);
        let data = serde_json::to_value(&kept.data).unwrap();
        assert_eq!(data["RecordingView"][0]["audio"]["bytes"], "aGVsbG8=");
    })
    .unwrap()
}

#[test]
fn a_document_read_by_its_id_answers_its_blob_and_leaves_out_bytes_over_the_cap() {
    workers::block_on(async {
        for (cap, bytes) in [(5, Some("aGVsbG8=")), (4, None)] {
            let (database, executor) = node(BLOB_SDL, cap).await;
            let id = a_recording(executor.as_ref()).await;
            let runner = QueryRunner::with_arc_registry_and_provider(
                LensedAutoCommitFetcher::new(Arc::clone(&database)),
                DbCollectionProvider::new_arc(Arc::clone(&database)),
                Arc::new(DbTransactionRegistry::new(Arc::clone(&database))),
            )
            .with_query_limits(QueryLimits {
                max_blob_response_bytes: cap,
                ..QueryLimits::default()
            });
            let rest = RestOperationsImpl::new(Arc::new(runner));

            let read = rest
                .get_document("Recording", &id, None)
                .await
                .unwrap()
                .expect("the document is there");

            assert_eq!(read["title"], "talk");
            assert_eq!(read["audio"]["size"], 5);
            assert!(read["audio"]["hash"].is_string());
            assert_eq!(read["audio"].get("bytes").and_then(|b| b.as_str()), bytes);
        }
    })
    .unwrap()
}

const OWNED_SDL: &str = "\
    type Rec { title: String n: Int audio: Blob owner: Own }
    type Own { name: String pic: Blob recs: [Rec] }";

/// Two records of one owner, every Blob one byte over a cap of 4.
async fn owned_over_the_cap() -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, executor) = node(OWNED_SDL, 4).await;
    let owner = run(
        &*executor,
        r#"mutation { add_Own(input: {name: "ann", pic: "aGVsbG8="}) { _docID } }"#,
    )
    .await;
    let owner = serde_json::to_value(&owner.data).unwrap();
    let owner = owner["add_Own"][0]["_docID"].as_str().unwrap().to_owned();
    for n in [1, 2] {
        let created = run(
            &*executor,
            &format!(
                r#"mutation {{ add_Rec(input: {{title: "x", n: {n}, audio: "aGVsbG8=", owner: "{owner}"}}) {{ n }} }}"#
            ),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
    }
    (db, executor)
}

#[test]
fn a_group_reports_each_related_blob_over_the_cap_once() {
    workers::block_on(async {
        let (_db, executor) = owned_over_the_cap().await;
        for (request, refused) in [
            (
                "{ Rec(groupBy: [title]) { GROUP { owner { pic { bytes } } } } }",
                2,
            ),
            (
                "{ Rec(groupBy: [title]) { a: GROUP { owner { pic { bytes } } } b: GROUP { n } } }",
                2,
            ),
            (
                "{ Rec(groupBy: [title]) { GROUP(limit: 1) { owner { pic { bytes } } } } }",
                1,
            ),
            (
                "{ Rec(groupBy: [title]) { GROUP { owner { pic { size } } } } }",
                0,
            ),
            ("{ Rec(groupBy: [owner]) { owner { pic { bytes } } } }", 1),
            (
                "{ Rec(groupBy: [_ownerID]) { owner { pic { bytes } } } }",
                1,
            ),
            ("{ Rec(groupBy: [owner]) { owner { pic { size } } } }", 0),
            (
                "{ Rec(groupBy: [owner]) { owner { pic { bytes } } GROUP { owner { pic { bytes } } } } }",
                3,
            ),
            (
                "{ Rec(groupBy: [owner]) { owner { name } GROUP(filter: {n: {_eq: 2}}) { owner { pic { bytes } } } } }",
                1,
            ),
            (
                "{ Rec(groupBy: [title]) { title GROUP(groupBy: [owner]) { owner { pic { bytes } } } } }",
                1,
            ),
            (
                "{ Rec(groupBy: [title]) { title GROUP(groupBy: [_ownerID]) { owner { pic { bytes } } } } }",
                1,
            ),
        ] {
            let read = run(&*executor, &format!("query {request}")).await;
            assert_eq!(read.errors.len(), refused, "{request}: {:?}", read.errors);
        }
    })
    .unwrap();
}

#[test]
fn a_live_view_refuses_only_the_bytes_a_query_asks_for() {
    workers::block_on(async {
        let (db, executor) = owned_over_the_cap().await;
        for (query, sdl) in [
            (
                "Rec(groupBy: [title]) { title g: GROUP { audio { hash size bytes } } }",
                "type Grouped @storage(mode: OnDemand) { title: String g: [GroupedRec] }
                 interface GroupedRec { audio: Blob }",
            ),
            (
                "Rec { n owner { pic { hash size bytes } } }",
                "type Owned @storage(mode: OnDemand) { n: Int owner: OwnedOwn }
                 interface OwnedOwn { pic: Blob }",
            ),
        ] {
            DbTransactionRegistry::new(Arc::clone(&db))
                .add_view(
                    &RequestContext::ambient(),
                    query,
                    sdl,
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        for (request, refused) in [
            ("{ Grouped { g { audio { size } } } }", 0),
            ("{ Grouped { g { audio { bytes } } } }", 2),
            ("{ Owned { owner { pic { size } } } }", 0),
            ("{ Owned { owner { pic { bytes } } } }", 2),
            ("{ Owned { n } }", 0),
        ] {
            let read = run(&*executor, &format!("query {request}")).await;
            assert_eq!(read.errors.len(), refused, "{request}: {:?}", read.errors);
        }
    })
    .unwrap();
}
