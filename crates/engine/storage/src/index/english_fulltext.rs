//! The browser tokenizer uses the same English analysis as BM25's native tokenizer.

use bm25::Tokenizer;
use rapidhash::RapidHashSet;
use regolith::sync::Lazy;
use rust_stemmers::{Algorithm, Stemmer};
use unicode_segmentation::UnicodeSegmentation;

#[cfg(target_arch = "wasm32")]
use crate::corekv::{Error, Result};

const WORDS: &[&str] = include!(concat!(env!("OUT_DIR"), "/english_stop_words.rs"));
static STOP_WORDS: Lazy<RapidHashSet<&'static str>> = Lazy::new(|| WORDS.iter().copied().collect());

#[cfg(target_arch = "wasm32")]
pub fn check_language(language: &str) -> Result<()> {
    if super::fulltext::is_english(language) {
        return Ok(());
    }
    Err(Error::UnsupportedBrowserFulltextLanguage(language.into()))
}

pub struct EnglishTokenizer(Stemmer);

impl Default for EnglishTokenizer {
    fn default() -> Self {
        Self(Stemmer::create(Algorithm::English))
    }
}

impl Tokenizer for EnglishTokenizer {
    fn tokenize(&self, input: &str) -> Vec<String> {
        let text = deunicode::deunicode_with_tofu_cow(input, "[?]").to_lowercase();
        let stop_words = &*STOP_WORDS;
        text.unicode_words()
            .filter(|word| !stop_words.contains(word))
            .map(|word| self.0.stem(word).into_owned())
            .collect()
    }
}
