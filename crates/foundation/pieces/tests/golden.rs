//! Pins where the cutter cuts and what the piece list's root is, for a fixed
//! set of values at a fixed set of sizes. A failure here means two nodes on
//! this build, or on builds either side of it, would cut one value two ways —
//! or agree on its pieces and disagree on its root, which is worse: the root
//! is the only thing they exchange.

use std::fmt::Write as _;
use std::path::PathBuf;

mod common;

use common::{noise, prose, Stream};
use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes};

/// The sizes every pinned value is cut at: the test sizes, an average that is
/// not a power of two, and the default a node ships with.
const SIZES: [(u32, u32, u32); 3] = [
    (4 * 1024, 8 * 1024, 32 * 1024),
    (4 * 1024, 6 * 1024, 16 * 1024),
    (64 * 1024, 128 * 1024, 512 * 1024),
];

/// How many pieces of each value the cut block pins by index, offset, length
/// and hash: enough that a moved boundary names itself, not five of them.
const PINNED_PIECES: usize = 5;

/// The values the pins are taken on: the edges of the sizes, the streams the
/// gear hash treats specially (all zeroes, prose cycles), and noise.
fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let mut mixed = noise(120_000);
    mixed.extend_from_slice(&vec![0u8; 40_000]);
    mixed.extend_from_slice(&prose(60_000));
    vec![
        ("empty", Vec::new()),
        ("one_byte", vec![0x21]),
        ("below_min", noise(1_000)),
        ("exactly_min", noise(4 * 1024)),
        ("noise", noise(200_000)),
        ("prose", prose(200_000)),
        ("zeros", vec![0u8; 150_000]),
        ("mixed", mixed),
        ("over_default_max", noise(700_000)),
    ]
}

fn sizes(triple: (u32, u32, u32)) -> PieceSizes {
    PieceSizes::new(triple.0, triple.1, triple.2).expect("sizes above the floor and in order")
}

/// One line per value and size set: the spec, the piece count, the total length and the root,
/// so a cut that moves without moving the sizes names itself.
fn piece_lines() -> String {
    let mut out = String::new();
    for (name, bytes) in samples() {
        for triple in SIZES {
            let cut = sizes(triple);
            let spec = CutSpec::fastcdc_v1(cut);
            let pieces = PieceCutter::cut(&bytes, cut);
            // The root pins the spec as well as the pieces.
            let list = PieceList::from_pieces(spec.clone(), &pieces)
                .expect("a cutter emits its pieces in order");
            writeln!(
                out,
                "{name} {}/{}/{} {} {} {} {}/{}/{}/{}",
                triple.0,
                triple.1,
                triple.2,
                list.len(),
                list.total_len(),
                list.root(),
                spec.cutter,
                spec.version,
                spec.normalization,
                spec.gear
            )
            .unwrap();
        }
    }
    out
}

/// One line per value and size set: the first pieces as `index:offset:len:hash`,
/// so a boundary that moves is visible on its own, not as a changed root only.
fn cut_lines() -> String {
    let mut out = String::new();
    for (name, bytes) in samples() {
        for triple in SIZES {
            let pieces = PieceCutter::cut(&bytes, sizes(triple));
            write!(out, "{name} {}/{}/{}", triple.0, triple.1, triple.2).unwrap();
            for piece in pieces.iter().take(PINNED_PIECES) {
                write!(
                    out,
                    " {}:{}:{}:{}",
                    piece.index(),
                    piece.offset(),
                    piece.len(),
                    piece.hash()
                )
                .unwrap();
            }
            out.push('\n');
        }
    }
    out
}

/// The whole fixture: the piece lines, then the cut lines.
fn render() -> String {
    let mut out = String::new();
    out.push_str("# value min/avg/max pieces total_len root spec\n");
    out.push_str(&piece_lines());
    out.push_str("# value min/avg/max index:offset:len:hash, first pieces of the cut\n");
    out.push_str(&cut_lines());
    out
}

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/v1.txt")
}

#[test]
fn the_cut_and_the_root_are_what_they_were_released_as() {
    let path = golden_path();
    let actual = render();
    // Rewriting the fixture is deliberate: a moved boundary is a new version.
    if std::env::var_os("PIECES_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).expect("the fixture this test renders");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "{} is missing. The cut and the root freeze there:\n{actual}",
            path.display()
        )
    });
    let changed: Vec<&str> = expected
        .lines()
        .filter(|line| !actual.lines().any(|new| new == *line))
        .chain(
            actual
                .lines()
                .filter(|line| !expected.lines().any(|old| old == *line)),
        )
        .collect();
    assert!(
        expected == actual,
        "the cut or the root of these values changed: {changed:?}. \
         A piece boundary and a list encoding are the wire format: keep them and add a version instead."
    );
}

#[test]
fn the_pinned_values_cover_the_sizes_they_are_pinned_at() {
    // A fixture whose values are all below the minimum would pin the trivial
    // cut at every size and stay green through a broken cutter.
    let mut multi = 0;
    let mut fallbacks = 0;
    for (_, bytes) in samples() {
        for triple in SIZES {
            let pieces = PieceCutter::cut(&bytes, sizes(triple));
            if pieces.len() > 1 {
                multi += 1;
            }
            if pieces.iter().any(|piece| piece.len() == triple.2) {
                fallbacks += 1;
            }
        }
    }
    assert!(
        multi >= 10,
        "only {multi} of the pinned cuts are multi-piece"
    );
    assert!(fallbacks >= 1, "no pinned cut reaches the maximum");
}

#[test]
fn a_pinned_value_cuts_the_same_through_any_stream_split() {
    // The pins are taken on one-call cuts; a node feeds the cutter slices.
    let mut stream = Stream::new(7);
    for (name, bytes) in samples() {
        for triple in SIZES {
            let one_call = PieceCutter::cut(&bytes, sizes(triple));
            let mut cutter = PieceCutter::new(sizes(triple));
            let mut pieces = Vec::new();
            let mut at = 0;
            while at < bytes.len() {
                let end = (at + 1 + (stream.next_u64() % 9_000) as usize).min(bytes.len());
                pieces.extend(cutter.push(&bytes[at..end]));
                at = end;
            }
            pieces.extend(cutter.finish());
            assert_eq!(
                pieces, one_call,
                "{name} at {}/{}/{}",
                triple.0, triple.1, triple.2
            );
        }
    }
}
