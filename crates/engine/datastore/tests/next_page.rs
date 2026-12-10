//! A namespace view's iterator pages with keys stripped of the namespace byte.

use datastore::BasicTxn;
use storage::corekv::{IterOptions, Iterator};
use storage::RegolithStore;

#[test]
fn view_next_page_matches_next() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let txn = BasicTxn::new(&store, 1, false).await.unwrap();
        let data = txn.datastore();
        let system = txn.systemstore();
        for i in 1..=20u8 {
            data.set(&[b'k', i], &[i; 4]).await.unwrap();
            system.set(&[b'k', i], b"other").await.unwrap();
        }
        let opts = || IterOptions::new().with_prefix(vec![b'k']);
        let mut single = data.iterator(opts()).await.unwrap();
        let expected = single.collect_all().await.unwrap();
        single.close().await.unwrap();
        assert_eq!(expected.len(), 20);
        assert_eq!(expected[0].key, vec![b'k', 1]);

        for (entries, bytes) in [(1, usize::MAX), (7, usize::MAX), (50, 1), (50, 12)] {
            let mut paged = data.iterator(opts()).await.unwrap();
            let mut got = Vec::new();
            while paged.next_page(entries, bytes, &mut got).await.unwrap() {}
            paged.close().await.unwrap();
            assert_eq!(got, expected);
        }
        drop((data, system));
        txn.discard().unwrap();
    })
    .unwrap()
}
