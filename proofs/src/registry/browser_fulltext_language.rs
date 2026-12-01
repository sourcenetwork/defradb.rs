use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, query, defra-wasm";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Browser full-text language",
        name: "BrowserUsesSupportedLanguage / SupportedLanguageOpens",
        axis: Tla,
        anchor: "crates/engine/storage/src/index/fulltext.rs FullTextIndex::try_new; crates/engine/storage/src/index/english_fulltext.rs check_language",
        model_ref: "MC_BrowserFulltextLanguage_{Green,Red_Unsupported}.cfg",
        tiers: &[Contract],
        bound_by: "crates/surfaces/wasm/tests/fulltext.rs browser_refuses_a_fulltext_language_it_does_not_ship",
    },
    Property {
        family: "Browser full-text language",
        name: "usesRequestedLanguage / englishOpens / browserRefusesOther / nativeOpens",
        axis: Lean,
        anchor: "crates/engine/storage/src/index/fulltext.rs FullTextIndex::try_new; crates/engine/storage/src/index/english_fulltext.rs check_language",
        model_ref: "BrowserFulltextLanguage (lake build)",
        tiers: &[Contract],
        bound_by: "crates/surfaces/wasm/tests/fulltext.rs english_stems_inflections_and_filters_stop_words; tools/integration-test/tests/testo/query/bm25/simple.rs native_fulltext_retains_spanish_analysis",
    },
];
