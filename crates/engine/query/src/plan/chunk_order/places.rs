//! Where a chunk sits in its parent's current text.
//!
//! No chunk stores its position, so a read that needs one cuts the parent's
//! text with the field's settings and finds the chunk in the cut. Both the
//! chunks around a chunk and a page read the same cut, so the order they
//! report is the order the splitter gives.

use chunk_split::split::{split, ChunkConfig};

/// A chunk of a parent's text, and where it sits in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    /// The chunk's place in the parent's text: zero-based, in text order.
    pub(crate) place: usize,
    /// Where the chunk's own text starts in the parent's text, in characters.
    pub(crate) start: usize,
    /// Where the chunk's own text ends; the ranges cover the text with no gaps.
    pub(crate) end: usize,
    /// What the chunk stores: any repeated sentences and then its own text.
    pub(crate) text: String,
    /// The chunk's identity: hex SHA-256 of its text.
    pub(crate) hash: String,
}

/// The chunks `text` cuts into, in text order.
pub(crate) fn places(text: &str, config: &ChunkConfig) -> Vec<Placed> {
    split(text, config)
        .into_iter()
        .enumerate()
        .map(|(place, chunk)| Placed {
            place,
            start: chunk.start,
            end: chunk.end,
            text: chunk.text,
            hash: chunk.hash,
        })
        .collect()
}

/// The places the chunk `hash` appears at, in text order.
///
/// A text that holds a paragraph twice has two places for its chunk, since the
/// two uses of the paragraph are one chunk document.
pub(crate) fn places_of(cut: &[Placed], hash: &str) -> Vec<usize> {
    cut.iter()
        .filter(|chunk| chunk.hash == hash)
        .map(|chunk| chunk.place)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{places, places_of};
    use chunk_split::split::ChunkConfig;

    fn config() -> ChunkConfig {
        ChunkConfig::new(1, 64, 0).expect("the first splitter version is known")
    }

    #[test]
    fn an_empty_text_has_no_places() {
        assert!(places("", &config()).is_empty());
    }

    #[test]
    fn a_short_text_is_one_place() {
        let cut = places("Paragraph 0 is about rivers and nothing else.", &config());
        assert_eq!(cut.len(), 1);
        assert_eq!(cut[0].place, 0);
        assert_eq!(cut[0].start, 0);
        assert_eq!(places_of(&cut, &cut[0].hash), vec![0]);
    }

    #[test]
    fn places_follow_the_text_order_and_cover_it() {
        let body = (0..3)
            .map(|i| format!("Paragraph {i} is about rivers and nothing else."))
            .collect::<Vec<_>>()
            .join("\n\n");
        let cut = places(&body, &config());
        assert_eq!(cut.len(), 3);
        for (place, chunk) in cut.iter().enumerate() {
            assert_eq!(chunk.place, place);
            if place > 0 {
                assert_eq!(chunk.start, cut[place - 1].end);
            }
        }
    }

    #[test]
    fn a_paragraph_written_twice_has_two_places() {
        let paragraph = "Paragraph 0 is about rivers and nothing else.";
        // Both copies keep their trailing blank line, so they are one chunk: the
        // last chunk of a text has no blank line, so a copy there is not the same.
        let body = [
            paragraph,
            "Paragraph 1 is about music.",
            paragraph,
            "Paragraph 3 ends the text.",
        ]
        .join("\n\n");
        let cut = places(&body, &config());
        assert_eq!(cut.len(), 4);
        let twice = places_of(&cut, &cut[0].hash);
        assert_eq!(twice, vec![0, 2]);
    }
}
