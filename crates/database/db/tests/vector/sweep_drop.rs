//! The sweep yields between indexes, and an index can be dropped while it
//! does. What it keeps in memory of one has to go with the drop.

use std::pin::pin;
use std::sync::Arc;

use futures::poll;

use crate::database::DB;

/// A drop evicts the index's caches once it has committed. A sweep that had
/// read the collection before must not make them again.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_sweep_keeps_no_cache_for_an_index_dropped_while_it_yields() {
    workers::block_on(async {
        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type SweptProbe { embedding: [Float32!] @index(name: \"by_embedding\", \
             vector: {dimensions: 4, diskann: {R: 8, m: 2, residentCodes: true}}) }",
        )
        .await
        .unwrap();

        let mut sweep = pin!(db.rebuild_due_vector_indexes());
        assert!(
            poll!(sweep.as_mut()).is_pending(),
            "the sweep yields before the index"
        );
        db.drop_index("SweptProbe", "by_embedding").await.unwrap();
        sweep.await.unwrap();

        assert_eq!(db.vector_codes().len(), 0, "the dropped index has a cache");
    })
    .unwrap()
}
