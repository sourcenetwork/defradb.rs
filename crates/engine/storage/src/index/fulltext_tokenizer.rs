//! Full-text BM25 tokenizer with build-time pre-normalized stop words and Snowball stemming.
//!
//! Matches `bm25::DefaultTokenizer` (deunicode normalization, lowercasing, Unicode word
//! segmentation, NLTK stop-word filtering, and `rust-stemmers` stemming) without pulling
//! `bm25/default_tokenizer`'s runtime `cached`/`darling`/`hashbrown`/`ahash` stack.

use bm25::Tokenizer;
use rapidhash::RapidHashSet;
use regolith::sync::Lazy;
use rust_stemmers::{Algorithm, Stemmer};
use unicode_segmentation::UnicodeSegmentation;

mod generated_stop_words {
    include!(concat!(env!("OUT_DIR"), "/fulltext_stop_words.rs"));
}

/// Languages supported by the native full-text tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Arabic,
    Danish,
    Dutch,
    English,
    French,
    German,
    Greek,
    Hungarian,
    Italian,
    Norwegian,
    Portuguese,
    Romanian,
    Russian,
    Spanish,
    Swedish,
    Tamil,
    Turkish,
}

impl Language {
    fn stemmer_algorithm(self) -> Algorithm {
        match self {
            Self::Arabic => Algorithm::Arabic,
            Self::Danish => Algorithm::Danish,
            Self::Dutch => Algorithm::Dutch,
            Self::English => Algorithm::English,
            Self::French => Algorithm::French,
            Self::German => Algorithm::German,
            Self::Greek => Algorithm::Greek,
            Self::Hungarian => Algorithm::Hungarian,
            Self::Italian => Algorithm::Italian,
            Self::Norwegian => Algorithm::Norwegian,
            Self::Portuguese => Algorithm::Portuguese,
            Self::Romanian => Algorithm::Romanian,
            Self::Russian => Algorithm::Russian,
            Self::Spanish => Algorithm::Spanish,
            Self::Swedish => Algorithm::Swedish,
            Self::Tamil => Algorithm::Tamil,
            Self::Turkish => Algorithm::Turkish,
        }
    }

    fn stop_words(self) -> &'static RapidHashSet<&'static str> {
        static EMPTY: Lazy<RapidHashSet<&'static str>> = Lazy::new(RapidHashSet::default);
        static ARABIC: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::ARABIC.iter().copied().collect());
        static DANISH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::DANISH.iter().copied().collect());
        static DUTCH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::DUTCH.iter().copied().collect());
        static ENGLISH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::ENGLISH.iter().copied().collect());
        static FRENCH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::FRENCH.iter().copied().collect());
        static GERMAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::GERMAN.iter().copied().collect());
        static GREEK: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::GREEK.iter().copied().collect());
        static HUNGARIAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::HUNGARIAN.iter().copied().collect());
        static ITALIAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::ITALIAN.iter().copied().collect());
        static NORWEGIAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::NORWEGIAN.iter().copied().collect());
        static PORTUGUESE: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::PORTUGUESE.iter().copied().collect());
        static ROMANIAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::ROMANIAN.iter().copied().collect());
        static RUSSIAN: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::RUSSIAN.iter().copied().collect());
        static SPANISH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::SPANISH.iter().copied().collect());
        static SWEDISH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::SWEDISH.iter().copied().collect());
        static TURKISH: Lazy<RapidHashSet<&'static str>> =
            Lazy::new(|| generated_stop_words::TURKISH.iter().copied().collect());

        match self {
            Self::Arabic => &ARABIC,
            Self::Danish => &DANISH,
            Self::Dutch => &DUTCH,
            Self::English => &ENGLISH,
            Self::French => &FRENCH,
            Self::German => &GERMAN,
            Self::Greek => &GREEK,
            Self::Hungarian => &HUNGARIAN,
            Self::Italian => &ITALIAN,
            Self::Norwegian => &NORWEGIAN,
            Self::Portuguese => &PORTUGUESE,
            Self::Romanian => &ROMANIAN,
            Self::Russian => &RUSSIAN,
            Self::Spanish => &SPANISH,
            Self::Swedish => &SWEDISH,
            Self::Tamil => &EMPTY,
            Self::Turkish => &TURKISH,
        }
    }
}

/// BM25 tokenizer supporting all Snowball stemmer languages.
pub struct FullTextTokenizer {
    stemmer: Stemmer,
    stop_words: &'static RapidHashSet<&'static str>,
}

impl FullTextTokenizer {
    pub fn new(language: Language) -> Self {
        Self {
            stemmer: Stemmer::create(language.stemmer_algorithm()),
            stop_words: language.stop_words(),
        }
    }
}

impl Default for FullTextTokenizer {
    fn default() -> Self {
        Self::new(Language::English)
    }
}

impl Tokenizer for FullTextTokenizer {
    fn tokenize(&self, input: &str) -> Vec<String> {
        if input.is_empty() {
            return Vec::new();
        }
        let text = deunicode::deunicode_with_tofu_cow(input, "[?]").to_lowercase();
        text.unicode_words()
            .filter(|word| !word.is_empty() && !self.stop_words.contains(word))
            .map(|word| self.stemmer.stem(word).into_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_matches_browser_tokenizer() {
        let native = FullTextTokenizer::new(Language::English);
        let browser = super::super::english_fulltext::EnglishTokenizer::default();
        for text in [
            "",
            "The athlete is RUNNING, runs, and ran. Runners' shoes!",
            "I'm sure they aren't there; we’re here and can't stay.",
            "Café CAFÉ cafe\u{301}, Straße, naïve, œuvre; 42.5 and 1,000",
            "🧗🐈 words🚀together 你好 Ελληνικά \u{10ffff}",
            "underscore_name, C++, email@example.com, re-entering",
            "the and an of with is to he her myself isn't",
        ] {
            assert_eq!(native.tokenize(text), browser.tokenize(text), "{text:?}");
        }
    }

    #[test]
    fn all_languages_pin_stored_token_format() {
        // Golden token vectors matching bm25 2.3.2 DefaultTokenizer across all
        // 17 supported Snowball languages so dependency bumps cannot silently
        // alter stored index terms.
        let cases: &[(Language, &str, &[&str])] = &[
            (Language::Arabic, "الكتب في المكتبة", &["lktb", "lmktb"]),
            (
                Language::Danish,
                "Hundene løber hurtigt i haven",
                &["hund", "lob", "hurt", "hav"],
            ),
            (
                Language::Dutch,
                "De huizen zijn mooi en groot",
                &["huiz", "mooi", "grot"],
            ),
            (
                Language::English,
                "The athlete is RUNNING, runs, and ran",
                &["athlet", "run", "run", "ran"],
            ),
            (
                Language::French,
                "L'été est magnifique pour les maisons",
                &["l'et", "magnif", "maison"],
            ),
            (
                Language::German,
                "Gemüse für Gießen und der Garten",
                &["gemus", "giess", "gart"],
            ),
            (
                Language::Greek,
                "Τα βιβλία είναι στο τραπέζι",
                &["biblia", "trapezi"],
            ),
            (
                Language::Hungarian,
                "A házak szépek és nagyok",
                &["haz", "szep", "nagy"],
            ),
            (
                Language::Italian,
                "Le case sono grandi e belle",
                &["cas", "grand", "bell"],
            ),
            (
                Language::Norwegian,
                "Hundene løper fort i hagen",
                &["hund", "lop", "fort", "hag"],
            ),
            (
                Language::Portuguese,
                "As casas são bonitas e grandes",
                &["cas", "bonit", "grand"],
            ),
            (
                Language::Romanian,
                "Casele sunt mari și frumoase",
                &["cas", "mar", "frumoas"],
            ),
            (
                Language::Russian,
                "Большие дома стоят в городе",
                &["bol'shie", "doma", "stoiat", "gorode"],
            ),
            (
                Language::Spanish,
                "Las casas son grandes y bonitas",
                &["cas", "grand", "bonit"],
            ),
            (
                Language::Swedish,
                "Hundarna springer snabbt i trädgården",
                &["hund", "spring", "snabbt", "tradgard"],
            ),
            (Language::Tamil, "test document", &["test", "document"]),
            (
                Language::Turkish,
                "Evler çok büyük ve güzel",
                &["ev", "buyuk", "guzel"],
            ),
        ];

        for &(lang, input, expected) in cases {
            let actual = FullTextTokenizer::new(lang).tokenize(input);
            assert_eq!(actual, expected, "language {lang:?} input {input:?}");
        }
    }
}
