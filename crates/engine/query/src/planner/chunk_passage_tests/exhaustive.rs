//! The routed page is the exhaustive one, row by row, whatever the library holds.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::library::{Library, Stored, CHUNKS, PARENTS};
use super::{answer, passages, Validator};

/// A small pseudo-random sequence, so a failing case can be run again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    fn one_in(&mut self, sides: u64) -> bool {
        self.roll(sides) == 0
    }

    /// A vector from a small grid, so that many scores tie.
    fn vector(&mut self) -> Option<[f64; 2]> {
        (!self.one_in(8)).then(|| [self.roll(5) as f64 - 2.0, self.roll(3) as f64])
    }

    fn library(&mut self) -> Library {
        let mut chunks: Vec<Stored> = Vec::new();
        for paragraph in 0..self.roll(30) as usize {
            let copies = 1 + self.roll(5).saturating_sub(3);
            let parent = self.roll(4) as usize;
            let listed = !self.one_in(5);
            for _ in 0..copies {
                chunks.push(Stored {
                    parent,
                    paragraph,
                    listed,
                    honest: !self.one_in(10),
                    vector: self.vector(),
                });
            }
        }
        let mut library = Library::new(chunks);
        if self.one_in(3) {
            library.deleted_parents.insert(self.roll(4) as usize);
        }
        library
    }

    fn validator(&mut self, library: &Library) -> Option<Arc<Validator>> {
        match self.roll(4) {
            0 => Some(Validator::refusing(
                PARENTS,
                vec![Library::parent_id(self.roll(4) as usize)],
            )),
            1 => {
                let refused = (0..library.chunks.len())
                    .filter(|_| self.one_in(3))
                    .map(Library::chunk_id)
                    .collect();
                Some(Validator::refusing(CHUNKS, refused))
            }
            _ => None,
        }
    }
}

#[test]
fn a_routed_page_is_the_exhaustive_page_row_by_row() {
    let mut routed = 0;
    for seed in 0..400 {
        let mut dice = Dice(seed);
        let mut library = dice.library();
        let validator = dice.validator(&library);
        let arguments = match dice.one_in(3) {
            true => format!(", limit: {}, offset: {}", 1 + dice.roll(4), dice.roll(6)),
            false => format!(", limit: {}", 1 + dice.roll(8)),
        };
        library.searchable = false;
        let library = Arc::new(library);
        let expected = answer(&library, validator.clone(), &passages(&arguments));
        let mut library = Arc::into_inner(library).unwrap();
        library.searchable = true;
        library.every_chunk_read.store(false, Ordering::Relaxed);
        let library = Arc::new(library);
        let found = answer(&library, validator.clone(), &passages(&arguments));
        assert_eq!(found.rows, expected.rows, "seed {seed}{arguments}");
        assert_eq!(found.reasons, Vec::<String>::new(), "seed {seed}");
        assert_eq!(library.open_streams.load(Ordering::Relaxed), 0);
        if library.searches.load(Ordering::Relaxed) > 0
            && !library.every_chunk_read.load(Ordering::Relaxed)
        {
            routed += 1;
        }
    }
    // Enough of the cases must be ones the index answered.
    assert!(routed > 100, "the index answered {routed} cases");
}

#[test]
fn an_approximate_index_never_leaves_a_page_short_or_shows_a_refused_chunk() {
    for seed in 0..200 {
        let mut dice = Dice(1_000 + seed);
        let mut library = dice.library();
        for id in 0..library.chunks.len() as u64 {
            if dice.one_in(3) {
                library.missed.insert(id);
            }
        }
        let validator = dice.validator(&library);
        library.searchable = false;
        let library = Arc::new(library);
        let all = answer(&library, validator.clone(), &passages(""));
        let mut library = Arc::into_inner(library).unwrap();
        library.searchable = true;
        let limit = 1 + dice.roll(8) as usize;
        let query = passages(&format!(", limit: {limit}"));
        let found = answer(&Arc::new(library), validator, &query);
        assert_eq!(found.rows.len(), all.rows.len().min(limit), "seed {seed}");
        assert!(
            found.rows.iter().all(|row| all.rows.contains(row)),
            "seed {seed}"
        );
    }
}
