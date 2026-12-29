use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const ANCHOR: &str = "crates/engine/query/src/sdl_parse/prescan.rs preprocess_empty_types";
const TESTS: &str = "tools/integration-test/tests/testo/collection_version/with_default_fields.rs string_defaults_preserve_empty_type_text; crates/engine/query/src/sdl_parse/prescan_tests.rs preprocess_empty_types_nested_comments_and_unicode, preprocess_empty_types_preserves_escaped_delimiters";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SDL empty types",
        name: "INV_TextIntact / INV_RealPatched: only actual empty declarations get a field",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_SdlEmptyTypes_{Green,Red_*}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "SDL empty types",
        name: "split / literal_intact / adjacent: preserve every intervening byte and patch both adjacent empty bodies",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "SdlEmptyTypes (lake build)",
        tiers: &[Contract],
        bound_by: TESTS,
    },
];
