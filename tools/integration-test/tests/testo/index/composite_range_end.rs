use document::NormalValue::{Int, Null};
use schema::{IndexDescription, IndexedFieldDescription};
use storage::corekv::Store;
use storage::index::{Bound, CollectionIndex, IndexIterator, SimpleIndex};
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.index.query.composite-range-end")]
fn the_last_age_includes_every_rank() {
    workers::block_on(async {
        for descending in [false, true] {
            let store = RegolithStore::in_memory().unwrap();
            let index = SimpleIndex::new(
                1,
                IndexDescription {
                    id: 1,
                    name: "age_rank".into(),
                    fields: vec![
                        IndexedFieldDescription {
                            name: "age".into(),
                            descending: false,
                        },
                        IndexedFieldDescription {
                            name: "rank".into(),
                            descending,
                        },
                    ],
                    unique: false,
                    kind: None,
                    auto_generated: false,
                },
            );
            let mut write = store.new_txn(false).await.unwrap();
            for (id, age, rank) in [(1, 7, Null), (2, 6, Int(2)), (3, 7, Int(3)), (4, 8, Null)] {
                index.save(&mut write, id, &[Int(age), rank]).await.unwrap();
            }
            write.commit().await.unwrap();

            let read = store.new_txn(true).await.unwrap();
            for reverse in [false, true] {
                let mut scan = index.scan(read.as_ref(), reverse).await.unwrap();
                let all = scan.collect_all().await.unwrap();
                for inclusive in [true, false] {
                    let expected: Vec<_> = all
                        .iter()
                        .filter(|row| {
                            row.values[0] == Int(6) || (inclusive && row.values[0] == Int(7))
                        })
                        .map(|row| row.doc_short_id)
                        .collect();
                    let upper = if inclusive {
                        Bound::Inclusive(Int(7))
                    } else {
                        Bound::Exclusive(Int(7))
                    };
                    let mut range = index
                        .scan_range(read.as_ref(), &[], Bound::Unbounded, upper, reverse)
                        .await
                        .unwrap();
                    let ids: Vec<_> = range
                        .collect_all()
                        .await
                        .unwrap()
                        .into_iter()
                        .map(|row| row.doc_short_id)
                        .collect();
                    assert_eq!(
                        ids, expected,
                        "rank DESC: {descending}, reverse: {reverse}, inclusive: {inclusive}"
                    );
                }
            }
        }
    })
    .unwrap()
}
