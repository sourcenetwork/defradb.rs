use crate::common::counting_store::CountingStore;
use datastore::{NamespaceView, SharedTxn};
use db::docid::map::set_doc_id_mapping;
use db::read::seek::resolve_cursor_seek_key;
use query::error::QueryError;
use query::planner::index_selection::CursorSeek;
use storage::corekv::{Key, Store};
use storage::keys::doc_id_index::{encode_doc_short_id, DocIDToDocRefKey};
use storage::keys::SEPARATOR;
use storage::namespace::Namespace;
use storage::RegolithStore;

fn seek(boundary: Option<&str>) -> CursorSeek {
    CursorSeek {
        seek_key: vec![1, 2, 3],
        boundary_doc_id: boundary.map(str::to_owned),
        inclusive: false,
        reversed: false,
        expected_index_name: "idx".to_string(),
        fetch_limit: None,
    }
}

async fn systemstore(store: &impl Store) -> NamespaceView {
    let txn = store.new_txn(false).await.unwrap();
    NamespaceView::new(
        SharedTxn::new(txn, storage::Crdts::default()),
        Namespace::Systemstore,
    )
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn cursor_boundary_uses_doc_short_id_suffix() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let systemstore = systemstore(&store).await;
        set_doc_id_mapping(&systemstore, 7, 42, "bae-boundary")
            .await
            .unwrap();

        let key = resolve_cursor_seek_key(&seek(Some("bae-boundary")), &systemstore, 7)
            .await
            .unwrap();
        let mut expected = vec![1, 2, 3, SEPARATOR];
        expected.extend_from_slice(&encode_doc_short_id(42));
        assert_eq!(key, expected);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn cursor_without_boundary_preserves_seek_key() {
    workers::block_on(async {
        let store = CountingStore::new(RegolithStore::in_memory().unwrap());
        let systemstore = systemstore(&store).await;
        let key = resolve_cursor_seek_key(&seek(None), &systemstore, 7)
            .await
            .unwrap();
        assert_eq!(key, [1, 2, 3]);
        assert_eq!(store.point_gets(), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn cursor_boundary_rejects_unknown_and_foreign_doc_ids() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let systemstore = systemstore(&store).await;
        set_doc_id_mapping(&systemstore, 7, 42, "bae-boundary")
            .await
            .unwrap();

        for (id, collection) in [("bae-unknown", 7), ("bae-boundary", 8)] {
            let err = resolve_cursor_seek_key(&seek(Some(id)), &systemstore, collection)
                .await
                .unwrap_err();
            let db::Error::QueryBoundary(QueryError::InvalidArgument(message)) = err else {
                panic!("unexpected error for {id} in collection {collection}: {err:?}");
            };
            assert_eq!(message, "invalid cursor");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn cursor_boundary_read_failure_is_an_execution_error() {
    workers::block_on(async {
        let mut key = vec![Namespace::Systemstore.prefix()];
        key.extend(DocIDToDocRefKey::new("bae-boundary").bytes());
        let store = CountingStore::blocking_get(RegolithStore::in_memory().unwrap(), key);
        let systemstore = systemstore(&store).await;
        set_doc_id_mapping(&systemstore, 7, 42, "bae-boundary")
            .await
            .unwrap();

        let err = resolve_cursor_seek_key(&seek(Some("bae-boundary")), &systemstore, 7)
            .await
            .unwrap_err();
        let db::Error::QueryBoundary(QueryError::Execution(message)) = err else {
            panic!("unexpected boundary lookup error: {err:?}");
        };
        assert!(
            message.starts_with("doc ID resolution error: "),
            "{message}"
        );
        assert!(message.contains("point read interrupted"), "{message}");
    })
    .unwrap()
}
