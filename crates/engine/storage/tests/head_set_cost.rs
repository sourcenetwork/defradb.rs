//! What one read of a head set costs as blind merges pile up on it, as a
//! policy's log head set takes one per operation. Run with `--ignored
//! --nocapture` in release.

use std::time::Instant;

use storage::corekv::{Reader, Store, Writer};
use storage::merge::head_set::Write;
use storage::RegolithStore;

#[test]
#[ignore = "a cost probe, run by hand in release"]
fn a_head_set_read_as_merges_pile_up() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let key = b"/acp/rel/p/heads".to_vec();
        let name = |n: u64| format!("op-{n:010}").into_bytes();
        let mut written = 0u64;
        for batch in [1_000u64, 4_000, 5_000, 10_000, 20_000] {
            for _ in 0..batch {
                let mut write = Write::default();
                write.add(&name(written + 1), written + 1);
                if written > 0 {
                    write.supersede(&name(written));
                }
                let mut txn = store.new_txn(false).await.unwrap();
                txn.merge(&key, &write.operand()).await.unwrap();
                txn.commit().await.unwrap();
                written += 1;
            }
            let txn = store.new_txn(true).await.unwrap();
            let start = Instant::now();
            let reads = 50;
            let mut size = 0;
            for _ in 0..reads {
                size = Reader::get_parts(&txn, &key, &[])
                    .await
                    .unwrap()
                    .unwrap()
                    .len();
            }
            println!(
                "{written:>6} merges: read {:>8.1} us, value {size} bytes",
                start.elapsed().as_secs_f64() * 1e6 / f64::from(reads)
            );
        }
    })
    .unwrap();
}
