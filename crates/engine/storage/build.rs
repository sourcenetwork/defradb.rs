fn main() {
    let words = stop_words::get(stop_words::LANGUAGE::English);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    std::fs::write(out.join("english_stop_words.rs"), format!("&{words:?}"))
        .expect("write English stop words");
}
