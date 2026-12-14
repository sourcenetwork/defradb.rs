use std::fmt::Write as _;

const NATIVE_LANGUAGES: &[(&str, stop_words::LANGUAGE)] = &[
    ("ARABIC", stop_words::LANGUAGE::Arabic),
    ("DANISH", stop_words::LANGUAGE::Danish),
    ("DUTCH", stop_words::LANGUAGE::Dutch),
    ("ENGLISH", stop_words::LANGUAGE::English),
    ("FRENCH", stop_words::LANGUAGE::French),
    ("GERMAN", stop_words::LANGUAGE::German),
    ("GREEK", stop_words::LANGUAGE::Greek),
    ("HUNGARIAN", stop_words::LANGUAGE::Hungarian),
    ("ITALIAN", stop_words::LANGUAGE::Italian),
    ("NORWEGIAN", stop_words::LANGUAGE::Norwegian),
    ("PORTUGUESE", stop_words::LANGUAGE::Portuguese),
    ("ROMANIAN", stop_words::LANGUAGE::Romanian),
    ("RUSSIAN", stop_words::LANGUAGE::Russian),
    ("SPANISH", stop_words::LANGUAGE::Spanish),
    ("SWEDISH", stop_words::LANGUAGE::Swedish),
    ("TURKISH", stop_words::LANGUAGE::Turkish),
];

fn normalized_words(language: stop_words::LANGUAGE) -> Vec<String> {
    stop_words::get(language)
        .iter()
        .map(|word| deunicode::deunicode_with_tofu_cow(word, "[?]").into_owned())
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let english = normalized_words(stop_words::LANGUAGE::English);
    std::fs::write(out.join("english_stop_words.rs"), format!("&{english:?}"))
        .expect("write English stop words");

    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        let mut generated = String::new();
        for &(name, ref language) in NATIVE_LANGUAGES {
            let words = normalized_words(language.clone());
            writeln!(generated, "pub(super) const {name}: &[&str] = &{words:?};")
                .expect("format stop words");
        }
        std::fs::write(out.join("fulltext_stop_words.rs"), generated)
            .expect("write native stop words");
    }
}
