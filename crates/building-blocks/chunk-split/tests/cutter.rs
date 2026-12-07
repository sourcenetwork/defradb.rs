//! The text cutter cuts exactly where the free `split` does, so names and
//! versions can be added without moving a chunk.

use chunk_split::split::{
    cutter, split, ChunkConfig, Cutter, SplitterVersion, TextCutter, UnknownCutter, TEXT_CUTTER,
};

const SETTINGS: [(usize, usize); 6] = [(16, 0), (40, 0), (40, 1), (64, 1), (400, 2), (1600, 3)];

fn samples() -> Vec<String> {
    let mut prose = String::new();
    for i in 0..40 {
        prose.push_str(&format!(
            "Sentence number {i} talks about item {} and its owner. ",
            i * 7 % 13
        ));
        if i % 5 == 4 {
            prose.push_str("\n\n");
        }
    }
    let mut doc = String::new();
    for section in 0..8 {
        doc.push_str(&format!("## Section {section}\n\n"));
        for para in 0..3 {
            doc.push_str(&format!(
                "Paragraph {para} of section {section} has some words. It ends here. Then one more.\n\n"
            ));
        }
    }
    vec![
        String::new(),
        "Hello".into(),
        "One sentence. Another one. And a third that is a little longer than the rest.".into(),
        "# Heading\n\nA paragraph under the heading. It has two sentences.\n\nAnother one.".into(),
        "日本 の 文章 です。 もう 一つ の 文 です。".into(),
        "👍🏽".repeat(30),
        "x".repeat(200),
        prose,
        doc,
    ]
}

fn config(max_chars: usize, overlap: usize) -> ChunkConfig {
    ChunkConfig::new(SplitterVersion::CURRENT.number(), max_chars, overlap).unwrap()
}

#[test]
fn the_text_cutter_cuts_where_the_splitter_cuts() {
    for text in samples() {
        for (max_chars, overlap) in SETTINGS {
            let config = config(max_chars, overlap);
            assert_eq!(
                TextCutter::new(config).cut(&text),
                split(&text, &config),
                "text {text:?} at {max_chars}/{overlap}"
            );
        }
    }
}

#[test]
fn the_cutter_a_definition_names_is_the_text_one() {
    let config = config(64, 1);
    let named = cutter(TEXT_CUTTER, config).unwrap();
    assert_eq!(named, TextCutter::new(config));
    assert_eq!(named.name(), TEXT_CUTTER);
    assert_eq!(named.version(), SplitterVersion::CURRENT.number());
    assert_eq!(
        named.cut("One. Two. Three."),
        split("One. Two. Three.", &config)
    );
}

#[test]
fn a_name_this_build_lacks_is_refused_rather_than_read_as_text() {
    for name in ["", "scene", "Text", "text-v2"] {
        let error = cutter(name, config(64, 0)).unwrap_err();
        assert_eq!(
            error,
            chunk_split::Error::UnknownCutter(UnknownCutter { name: name.into() })
        );
        let message = error.to_string();
        assert!(message.contains(&format!("'{name}'")), "{message}");
        assert!(message.contains("Upgrade the node"), "{message}");
    }
}

#[test]
fn the_text_cutter_reports_the_definitions_version() {
    let config = config(64, 0);
    assert_eq!(TextCutter::new(config).version(), config.version.number());
    assert_eq!(TextCutter::new(config).config(), &config);
}
