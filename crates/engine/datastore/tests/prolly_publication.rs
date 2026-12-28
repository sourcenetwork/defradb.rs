//! A prolly publication staged in the transaction the owed-work drain runs:
//! `datastore::transact` hands it a `BasicTxn`, whose root view stages it.

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use datastore::BasicTxn;
use prolly::{tree::DEFAULT_TARGET, Tree};
use storage::corekv::engine_retry_options;
use storage::stores::prolly_nodes::ProllyNodes;
use storage::RegolithStore;

/// The tree the test publishes.
const TREE: &[u8] = b"tree";

fn entry(n: u32) -> (Vec<u8>, Vec<u8>) {
    (n.to_be_bytes().to_vec(), format!("heads-{n}").into_bytes())
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.in_txn")]
fn a_publication_staged_through_the_root_view_commits_with_the_transaction() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, (0..2_000).map(entry))
            .await
            .unwrap();
        let root = tree.root().unwrap();
        let publication = Arc::new(nodes.publication(TREE, &[root]));
        let staged = Arc::clone(&publication);

        datastore::transact::<_, (), Infallible, _>(&*store, engine_retry_options(5), move |txn| {
            let publication = Arc::clone(&staged);
            Box::pin(async move {
                publication
                    .stage(&mut txn.rootstore())
                    .await
                    .map_err(datastore::Error::Engine)?;
                txn.datastore()
                    .set(b"drained", b"page")
                    .await
                    .map_err(datastore::Error::widen)
            })
        })
        .await
        .unwrap();
        nodes.published(Arc::into_inner(publication).unwrap());
        assert_eq!(nodes.pending_bytes(), 0);

        let read = BasicTxn::new(&*store, 1, true).await.unwrap();
        assert_eq!(
            read.datastore().get(b"drained").await.unwrap(),
            Some(Bytes::from_static(b"page"))
        );
        let mut marks = ProllyNodes::mark(&*store).await.unwrap();
        assert!(!marks.is_empty(), "the stored roots name the tree");
        let page = ProllyNodes::reclaim(&*store, &mut marks, None, usize::MAX)
            .await
            .unwrap();
        assert_eq!(page.deleted, 0, "{page:?}");
        assert_eq!(
            page.scanned,
            marks.len(),
            "every node the roots reach is stored"
        );
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut cursor = tree.iter(&fresh);
        let mut read_back = 0;
        while let Some(item) = cursor.next().await {
            item.unwrap();
            read_back += 1;
        }
        assert_eq!(read_back, 2_000);
    })
    .unwrap()
}
