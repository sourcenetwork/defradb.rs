//! `next_page` returns exactly the sequence `next` returns, directly and through a namespace.

use std::sync::Arc;

use bytes::Bytes;
use proptest::prelude::*;
use storage::corekv::{IterOptions, Iterator, KvPair, Reader, Store, Txn};
use storage::stores::datastore::Datastore;
use storage::RegolithStore;

#[derive(Debug, Clone)]
struct Case {
    keys: Vec<Vec<u8>>,
    scope: u8,
    reverse: bool,
    keys_only: bool,
    seek: Option<Vec<u8>>,
    max_entries: usize,
    max_bytes: usize,
}

fn key_strategy() -> impl Strategy<Value = Vec<u8>> {
    (
        prop::sample::select(vec![b'a', b'p', b'q']),
        prop::collection::vec(0u8..4, 0..4),
    )
        .prop_map(|(head, tail)| {
            let mut key = vec![head, b'/'];
            key.extend(tail);
            key
        })
}

fn case_strategy() -> impl Strategy<Value = Case> {
    (
        prop::collection::vec(key_strategy(), 0..40),
        0u8..3,
        any::<bool>(),
        any::<bool>(),
        prop::option::of(key_strategy()),
        1usize..6,
        prop::sample::select(vec![1usize, 5, 40, usize::MAX]),
    )
        .prop_map(
            |(keys, scope, reverse, keys_only, seek, max_entries, max_bytes)| Case {
                keys,
                scope,
                reverse,
                keys_only,
                seek,
                max_entries,
                max_bytes,
            },
        )
}

fn options(case: &Case) -> IterOptions {
    let opts = IterOptions::new()
        .with_reverse(case.reverse)
        .with_keys_only(case.keys_only);
    match case.scope {
        0 => opts,
        1 => opts.with_prefix(b"p/".to_vec()),
        _ => opts
            .with_start(b"a/\x01".to_vec())
            .with_end(b"q/\x02".to_vec()),
    }
}

async fn open(txn: &dyn Txn, case: &Case) -> Box<dyn Iterator> {
    let mut iter = txn.iterator(options(case)).await.unwrap();
    if let Some(target) = &case.seek {
        iter.seek(target).await.unwrap();
    }
    iter
}

async fn check<S>(store: S, case: Case)
where
    S: Store,
{
    let mut seed = store.new_txn(false).await.unwrap();
    for (index, key) in case.keys.iter().enumerate() {
        seed.set(key, &[index as u8; 3]).await.unwrap();
    }
    seed.commit().await.unwrap();
    for read_only in [true, false] {
        let txn = store.new_txn(read_only).await.unwrap();
        let mut single = open(txn.as_ref(), &case).await;
        let expected = single.collect_all().await.unwrap();
        single.close().await.unwrap();

        let mut paged = open(txn.as_ref(), &case).await;
        let mut got: Vec<KvPair> = Vec::new();
        loop {
            let before = got.len();
            let more = paged
                .next_page(case.max_entries, case.max_bytes, &mut got)
                .await
                .unwrap();
            let appended = got.len() - before;
            assert!(appended <= case.max_entries);
            if more {
                assert!(appended >= 1);
            } else {
                break;
            }
        }
        paged.close().await.unwrap();
        assert_eq!(got, expected);
        if case.keys_only {
            assert!(got.iter().all(|pair| pair.value == Bytes::new()));
        }
        txn.discard();
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn regolith_next_page_matches_next(case in case_strategy()) {
        workers::block_on(async {
            check(RegolithStore::in_memory().unwrap(), case).await;
        })
        .unwrap();
    }

    #[test]
    fn namespaced_next_page_matches_next(case in case_strategy()) {
        workers::block_on(async {
            check(Datastore::new(Arc::new(RegolithStore::in_memory().unwrap())), case).await;
        })
        .unwrap();
    }
}

#[test]
fn a_byte_cap_below_one_entry_still_appends_one() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        for key in [b"k1", b"k2", b"k3"] {
            txn.set(key, b"value").await.unwrap();
        }
        let mut iter = txn.iterator(IterOptions::new()).await.unwrap();
        let mut out = Vec::new();
        assert!(iter.next_page(10, 1, &mut out).await.unwrap());
        assert_eq!(out.len(), 1);
        assert!(!iter.next_page(10, usize::MAX, &mut out).await.unwrap());
        assert_eq!(out.len(), 3);
        iter.close().await.unwrap();
    })
    .unwrap()
}
