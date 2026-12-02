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

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn matches_native_english_tokenizer() {
    let native = bm25::DefaultTokenizer::new(bm25::Language::English);
    let browser = EnglishTokenizer::default();
    for text in [
        "",
        "The athlete is RUNNING, runs, and ran. Runners' shoes!",
        "I'm sure they aren't there; we’re here and can't stay.",
        "Café CAFÉ cafe\u{301}, Straße, naïve, œuvre; 42.5 and 1,000",
        "🧗🐈 words🚀together 你好 Ελληνικά \u{10ffff}",
        "underscore_name, C++, email@example.com, re-entering",
        "the and an of with is to he her myself isn't",
    ] {
        assert_eq!(browser.tokenize(text), native.tokenize(text), "{text:?}");
    }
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
