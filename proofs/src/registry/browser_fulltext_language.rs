use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, query, defra-wasm";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Browser full-text language",
        name: "BrowserUsesSupportedLanguage / SupportedLanguageWorks / CollectionStaysUsable",
        axis: Tla,
        anchor: "crates/engine/storage/src/index/fulltext.rs FullTextIndex::{new, try_new, search_scored}; crates/engine/query/src/runner/query/nested_fulltext.rs check_fulltext_analyzer",
        model_ref: "MC_BrowserFulltextLanguage_{Green,Red_Unsupported,Red_Alias,Red_Collection}.cfg",
        tiers: &[Contract],
        bound_by: "crates/surfaces/wasm/tests/fulltext.rs browser_refuses_a_fulltext_language_it_does_not_ship, english_stems_inflections_and_filters_stop_words, browser_can_use_a_collection_with_an_existing_non_english_index",
    },
    Property {
        family: "Browser full-text language",
        name: "usesNativeAnalyzer / englishNamesWork / browserRefusesOther",
        axis: Lean,
        anchor: "crates/engine/storage/src/index/fulltext.rs parse_language; crates/engine/storage/src/index/english_fulltext.rs check_language",
        model_ref: "BrowserFulltextLanguage (lake build)",
        tiers: &[Contract],
        bound_by: "crates/surfaces/wasm/tests/fulltext.rs english_stems_inflections_and_filters_stop_words; tools/integration-test/tests/testo/query/bm25/simple.rs english_fallback_names_use_english_analysis, native_fulltext_retains_spanish_analysis",
    },
];
