//! A namespace view's iterator pages with keys stripped of the namespace byte.

use datastore::BasicTxn;
use storage::corekv::{IterOptions, Iterator};
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.txn.one_sided_view_range")]
fn one_sided_view_ranges_stop_inside_the_namespace() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let write = BasicTxn::new(&store, 1, false).await.unwrap();
        write.blockstore().set(b"a", b"block").await.unwrap();
        write.encstore().set(b"z", b"encrypted").await.unwrap();
        let rows = [
            (b"a0", b"one"),
            (b"m1", b"two"),
            (b"m2", b"six"),
            (b"z0", b"ten"),
        ];
        for (key, value) in rows {
            write.datastore().set(key, value).await.unwrap();
        }
        write.commit().await.unwrap();

        let read = BasicTxn::new(&store, 2, true).await.unwrap();
        let data = read.datastore();
        for (opts, expected) in [
            (IterOptions::new().with_start(b"m1".to_vec()), &rows[1..]),
            (IterOptions::new().with_end(b"m2".to_vec()), &rows[..2]),
            (
                IterOptions::new()
                    .with_start(b"m1".to_vec())
                    .with_prefix(vec![b'm']),
                &rows[1..3],
            ),
        ] {
            for reverse in [false, true] {
                let opts = opts.clone().with_reverse(reverse);
                let mut single = data.iterator(opts.clone()).await.unwrap();
                let mut paged = data.iterator(opts).await.unwrap();
                let mut page = Vec::new();
                for i in 0..expected.len() {
                    let (key, value) = expected[if reverse { expected.len() - 1 - i } else { i }];
                    let pair = single.next().await.unwrap().unwrap();
                    assert_eq!(pair.key.as_slice(), key);
                    assert_eq!(pair.value.as_ref(), value);
                    page.clear();
                    let more = paged.next_page(1, usize::MAX, &mut page).await.unwrap();
                    assert_eq!(page, [pair]);
                    assert!(more || i + 1 == expected.len());
                }
                assert!(single.next().await.unwrap().is_none());
                page.clear();
                assert!(!paged.next_page(1, usize::MAX, &mut page).await.unwrap());
                assert!(page.is_empty());
                single.close().await.unwrap();
                paged.close().await.unwrap();
            }
        }
        drop(data);
        read.discard().unwrap();
    })
    .unwrap()
}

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
