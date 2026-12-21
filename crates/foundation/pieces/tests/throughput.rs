//! What the write path costs: cutting a value into pieces and hashing each as
//! it is cut, over a value large enough that the rate is the steady-state rate
//! rather than the cost of the first piece.
//!
//! Ignored by default: 256 MiB is a measurement, not a check the suite should
//! pay for on every run. The rate is only the steady-state rate in an optimized
//! build, so measure in release:
//!
//! ```text
//! cargo test --offline --release -p pieces --test throughput -- --ignored --nocapture
//! ```

mod common;

use std::time::Instant;

use common::Stream;
use pieces::{CutSpec, Piece, PieceCutter, PieceList, PieceSizes, PieceWriter, ValueId};

/// The value the brief measures: big enough that a per-piece cost is amortized
/// past the noise of the first allocation.
const LEN: usize = 256 * 1024 * 1024;

#[test]
#[ignore = "a 256 MiB measurement, run in release on demand"]
fn cutting_and_hashing_256_mib_reports_its_rate() {
    let bytes = Stream::new(0x9e37_79b9_7f4a_7c15).bytes(LEN);

    let start = Instant::now();
    let pieces = PieceCutter::cut(&bytes, PieceSizes::DEFAULT);
    let cut = start.elapsed();

    // Every piece's hash was taken as the piece was made, so the rate below is
    // the cost of the whole write path short of the store itself.
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(PieceSizes::DEFAULT), &pieces)
        .expect("a cutter emits its pieces in order");
    let total = start.elapsed();

    let mib = LEN as f64 / (1024.0 * 1024.0);
    let cut_mib_s = mib / cut.as_secs_f64();
    let total_mib_s = mib / total.as_secs_f64();

    println!(
        "{} MiB in {} pieces: cut+hash {:.0} MiB/s ({:?}), with the list built {:.0} MiB/s ({:?}), root {}",
        LEN / (1024 * 1024),
        pieces.len(),
        cut_mib_s,
        cut,
        total_mib_s,
        total,
        list.root()
    );

    assert_eq!(list.total_len() as usize, LEN);

    // The one extra pass the value's id costs: BLAKE3 over the whole value.
    let start = Instant::now();
    let id = ValueId::of(&bytes);
    let value_hash = start.elapsed();
    let value_hash_mib_s = mib / value_hash.as_secs_f64();

    // …and the whole write path with it, which is the cut plus one hash of the
    // value and nothing else over the bytes.
    let start = Instant::now();
    let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Count::default())
        .expect("sizes this build cuts at");
    writer.write(&bytes).expect("a sink that never fails");
    let streamed = start.elapsed();
    let (streamed_id, streamed_root, _) = writer.finish().expect("a sink that never fails");
    let streamed_mib_s = mib / streamed.as_secs_f64();

    println!(
        "with the value id: cut+piece hash+value hash {:.0} MiB/s ({:?}), the value hash alone {:.0} MiB/s ({:?})",
        streamed_mib_s, streamed, value_hash_mib_s, value_hash
    );
    assert_eq!(streamed_id, id, "the writer's id is the whole value's");
    assert_eq!(streamed_root, list.root(), "the same cut has the same root");
    // Only meaningful where the rate is: an unoptimized build cuts the same
    // pieces far slower, and that is the profile's fault, not the cutter's.
    if !cfg!(debug_assertions) {
        assert!(
            cut_mib_s > 100.0,
            "cutting and hashing 256 MiB at {cut_mib_s:.0} MiB/s is slower than a disk"
        );
        assert!(
            streamed_mib_s > cut_mib_s / 2.0,
            "the value's hash halved the write path: {cut_mib_s:.0} MiB/s cut, {streamed_mib_s:.0} MiB/s streamed"
        );
    }
}

/// A sink that keeps nothing: the measurement is the cut and the hashes, not
/// the store and not the memory.
#[derive(Default)]
struct Count(usize);

impl pieces::PieceSink for Count {
    fn put(&mut self, _piece: &Piece) -> pieces::Result<()> {
        self.0 += 1;
        Ok(())
    }
}
