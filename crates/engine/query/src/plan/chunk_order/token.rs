//! The string a page returns so the next page can continue from it.
//!
//! A token carries the digest of the parent text it was made from, so a page
//! read on from a token reads the same text the reader was reading, and a
//! token made before an edit is refused rather than answered with the wrong
//! page.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::error::{QueryError, Result};
use crate::mapper::ChunkPageDirection;

/// What a page token carries: the text its page was read from, and where the
/// page after it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PageToken {
    /// The parent document the page read.
    pub(crate) parent: String,
    /// The parent field its text was cut from.
    pub(crate) field: String,
    /// The way its page read, which the page after it reads too.
    pub(crate) direction: String,
    /// The place the page after this token starts at.
    pub(crate) next: i64,
    /// The digest of the parent text the token was made from.
    pub(crate) text: String,
    /// The chunk the page ended on.
    pub(crate) last: String,
}

impl PageToken {
    /// The token for the page that ended on `last` and continues at `next`.
    pub(crate) fn new(
        parent: &str,
        field: &str,
        direction: ChunkPageDirection,
        next: i64,
        text: &str,
        last: &str,
    ) -> Self {
        Self {
            parent: parent.to_owned(),
            field: field.to_owned(),
            direction: direction.as_str().to_owned(),
            next,
            text: text.to_owned(),
            last: last.to_owned(),
        }
    }

    /// The string a reader passes back as `token`.
    pub(crate) fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        URL_SAFE_NO_PAD.encode(json)
    }

    /// The token `text` spells, or a refusal for a string that is not one.
    pub(crate) fn decode(text: &str) -> Result<Self> {
        let not_a_token = || QueryError::ChunkOrder("token is not a page token".to_string());
        let json = URL_SAFE_NO_PAD.decode(text).map_err(|_| not_a_token())?;
        serde_json::from_slice(&json).map_err(|_| not_a_token())
    }

    /// The way the page after this token reads.
    pub(crate) fn page_direction(&self) -> Option<ChunkPageDirection> {
        ChunkPageDirection::parse(&self.direction)
    }
}

#[cfg(test)]
mod tests {
    use super::PageToken;
    use crate::mapper::ChunkPageDirection;

    fn token() -> PageToken {
        PageToken::new(
            "bae-parent",
            "body",
            ChunkPageDirection::Backward,
            2,
            "abc",
            "def",
        )
    }

    #[test]
    fn a_token_survives_a_round_trip() {
        let token = token();
        assert_eq!(PageToken::decode(&token.encode()).unwrap(), token);
    }

    #[test]
    fn a_token_keeps_the_way_its_page_read() {
        let page = token();
        assert_eq!(
            PageToken::decode(&page.encode()).unwrap().page_direction(),
            Some(ChunkPageDirection::Backward)
        );
    }

    #[test]
    fn a_string_that_is_not_a_token_is_refused() {
        assert!(PageToken::decode("not a token").is_err());
        assert!(PageToken::decode("bm90IGpzb24").is_err());
    }
}
