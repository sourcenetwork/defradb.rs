fn main() {
    #[cfg(feature = "fts-english")]
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        let words = stop_words::get(stop_words::LANGUAGE::English);
        let out =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
        std::fs::write(out.join("english_stop_words.rs"), format!("&{words:?}"))
            .expect("write English stop words");
    }
}
