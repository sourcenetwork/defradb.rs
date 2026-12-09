//! The text cutter cuts where it is pinned here, so names and versions can be
//! added without moving a chunk.

use std::sync::Arc;

use chunk_split::split::{
    Chunk, ChunkConfig, Cutter, Cutters, Registration, RegistryError, SplitterVersion, TextCutter,
    UnknownCutter, TEXT_CUTTER,
};

fn chunk(start: usize, end: usize, text: &str, hash: &str) -> Chunk {
    Chunk {
        start,
        end,
        text: text.into(),
        hash: hash.into(),
    }
}

/// A text, the settings it is cut with, and the chunks it cuts into.
fn pinned() -> Vec<(&'static str, usize, usize, Vec<Chunk>)> {
    vec![
        ("", 400, 2, Vec::new()),
        (
            "Hello",
            16,
            0,
            vec![chunk(
                0,
                5,
                "Hello",
                "185f8db32271fe25f561a6fc938b2e264306ec304eda518007d1764826381969",
            )],
        ),
        (
            "One sentence. Another one. And a third that is a little longer than the rest.",
            64,
            0,
            vec![
                chunk(
                    0,
                    27,
                    "One sentence. Another one. ",
                    "12085c44d2ce4f1297974315ac4cd42281dccefba3d8494ea7e687503411b68b",
                ),
                chunk(
                    27,
                    77,
                    "And a third that is a little longer than the rest.",
                    "05ae41f0e41d729e5d81c8a3f054dbc848880c03dcb6c859a782328fbf4ddad3",
                ),
            ],
        ),
        (
            "Alpha beta. Gamma delta. Epsilon zeta.",
            40,
            1,
            vec![chunk(
                0,
                38,
                "Alpha beta. Gamma delta. Epsilon zeta.",
                "1518321da13069540256e62f8b58e62b67b4aaa46edecb6d03a253d8fbbd8692",
            )],
        ),
        (
            "日本 の 文章 です。 もう 一つ の 文 です。",
            16,
            0,
            vec![
                chunk(
                    0,
                    12,
                    "日本 の 文章 です。 ",
                    "0d8f8e1269231b18950ff1d40aa2830ecaef9668cd7b4bd777e9f8a7b3f58308",
                ),
                chunk(
                    12,
                    25,
                    "もう 一つ の 文 です。",
                    "e722038a6af8caaa33c7366659ee068f156b5d692158a09f1e25d76c03a9982c",
                ),
            ],
        ),
        (
            "👍🏽👍🏽👍🏽",
            16,
            0,
            vec![chunk(
                0,
                6,
                "👍🏽👍🏽👍🏽",
                "0bcffed9608010b74fafde54b3272711cd3de8ccb52d1466965c9ea9b3a4f3f4",
            )],
        ),
    ]
}

fn config(max_chars: usize, overlap: usize) -> ChunkConfig {
    ChunkConfig::new(SplitterVersion::CURRENT.number(), max_chars, overlap).unwrap()
}

#[test]
fn the_text_cutter_cuts_where_the_splitter_cuts() {
    for (text, max_chars, overlap, expected) in pinned() {
        assert_eq!(
            TextCutter::new(config(max_chars, overlap)).cut(text),
            expected,
            "text {text:?} at {max_chars}/{overlap}"
        );
    }
}

#[test]
fn the_cutter_a_definition_names_is_the_text_one() {
    let config = config(64, 1);
    let named = Cutters::default().cutter(TEXT_CUTTER, config).unwrap();
    assert_eq!(named.name(), TEXT_CUTTER);
    assert_eq!(named.version(), SplitterVersion::CURRENT.number());
    assert_eq!(
        named.cut("Some text."),
        vec![chunk(
            0,
            10,
            "Some text.",
            "13b4c5aecd1b6d749afcee968fbf9c80f1ed1bbdbe1aaf25cb34ebd01144bbe9",
        )]
    );
    assert_eq!(
        TextCutter::new(config).cut("Some text."),
        named.cut("Some text.")
    );
}

#[test]
fn a_name_this_build_lacks_is_refused_rather_than_read_as_text() {
    let cutters = Cutters::default();
    for name in ["", "scene", "Text", "text-v2"] {
        let error = cutters.cutter(name, config(64, 0)).unwrap_err();
        assert_eq!(
            error,
            chunk_split::Error::UnknownCutter(UnknownCutter {
                name: name.into(),
                provided: format!("'{TEXT_CUTTER}'"),
            })
        );
        let message = error.to_string();
        assert!(message.contains(&format!("'{name}'")), "{message}");
        assert!(message.contains("Upgrade the node"), "{message}");
        assert!(message.contains("which provides 'text'"), "{message}");
    }
}

/// A cutter a provider outside the node registers, cutting at every space.
struct WordCutter {
    version: u32,
}

impl Cutter for WordCutter {
    fn name(&self) -> &'static str {
        "words"
    }

    fn version(&self) -> u32 {
        self.version
    }

    fn cut(&self, source: &str) -> Vec<Chunk> {
        let mut chunks = Vec::new();
        let mut start = 0;
        for word in source.split(' ') {
            let end = start + word.chars().count();
            chunks.push(Chunk {
                start,
                end,
                text: word.to_string(),
                hash: chunk_split::hash::text_hash(word),
            });
            start = end + 1;
        }
        chunks
    }
}

#[test]
fn a_registered_cutter_cuts_a_field_that_names_it() {
    let cutters = Cutters::new([Registration::new("words", |config: ChunkConfig| {
        WordCutter {
            version: config.version.number(),
        }
    })])
    .unwrap();
    assert_eq!(
        cutters.names().collect::<Vec<_>>(),
        vec!["text", "words"],
        "the text cutter is always there, and the names are sorted"
    );
    assert_eq!(cutters.provided(), "'text' and 'words'");
    let words = cutters.cutter("words", config(64, 0)).unwrap();
    assert_eq!(words.name(), "words");
    assert_eq!(words.version(), SplitterVersion::CURRENT.number());
    assert_eq!(
        words.cut("two words"),
        vec![
            chunk(0, 3, "two", &chunk_split::hash::text_hash("two")),
            chunk(4, 9, "words", &chunk_split::hash::text_hash("words")),
        ]
    );
    let text = cutters.cutter(TEXT_CUTTER, config(64, 0)).unwrap();
    assert_eq!(
        text.cut("two words"),
        TextCutter::new(config(64, 0)).cut("two words")
    );
}

#[test]
fn a_cutter_registered_twice_is_refused() {
    let error = Cutters::new([
        Registration::new("words", |_: ChunkConfig| WordCutter { version: 1 }),
        Registration::new("words", |_: ChunkConfig| WordCutter { version: 1 }),
    ])
    .unwrap_err();
    assert_eq!(
        error,
        chunk_split::Error::Cutters(RegistryError::Duplicate { name: "words" })
    );
    assert!(error.to_string().contains("registered twice"), "{error}");
}

#[test]
fn a_cutter_registered_under_another_name_is_refused() {
    let error = Cutters::new([Registration::new("sentences", |_: ChunkConfig| {
        WordCutter { version: 1 }
    })])
    .unwrap_err();
    assert_eq!(
        error,
        chunk_split::Error::Cutters(RegistryError::NameMismatch {
            registered: "sentences",
            reported: "words",
        })
    );
}

#[test]
fn a_cutter_of_another_version_than_the_definition_records_is_refused() {
    let cutters = Cutters::new([Registration::new("words", |_: ChunkConfig| WordCutter {
        version: 2,
    })])
    .unwrap();
    let error = cutters.cutter("words", config(64, 0)).unwrap_err();
    assert_eq!(
        error,
        chunk_split::Error::Cutters(RegistryError::VersionMismatch {
            name: "words".into(),
            recorded: SplitterVersion::CURRENT.number(),
            reported: 2,
        })
    );
    let message = error.to_string();
    assert!(message.contains("'words'"), "{message}");
    assert!(
        message.contains("version 2, not the version 1"),
        "{message}"
    );
}

#[test]
fn a_registered_cutter_is_one_object_shared_by_every_thread() {
    let cutters = Arc::new(
        Cutters::new([Registration::new("words", |_: ChunkConfig| WordCutter {
            version: 1,
        })])
        .unwrap(),
    );
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let cutters = Arc::clone(&cutters);
            std::thread::spawn(move || {
                let words = cutters.cutter("words", config(64, 0)).unwrap();
                words.cut("two words").len()
            })
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().unwrap(), 2);
    }
}

#[test]
fn the_text_cutter_reports_the_definitions_version() {
    let config = config(64, 0);
    assert_eq!(TextCutter::new(config).version(), config.version.number());
    assert_eq!(TextCutter::new(config).config(), &config);
}
