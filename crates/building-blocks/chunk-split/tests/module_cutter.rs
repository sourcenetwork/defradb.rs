//! A cutter module decides where a text is cut and the host turns its ranges into
//! chunks, so ranges that are not a cut of the text are refused rather than stored.

use chunk_split::split::{
    from_ranges, ChunkConfig, CutModule, Cutter, ModuleCutter, SplitterVersion,
};

/// Cuts where a module says: this one cuts one range per paragraph.
struct ByParagraph;

impl CutModule for ByParagraph {
    fn run(&self, request: &[u8]) -> chunk_split::Result<Vec<u8>> {
        let request: serde_json::Value =
            serde_json::from_slice(request).map_err(|error| chunk_split::Error::ModuleRefused {
                reason: error.to_string(),
            })?;
        let text = request["text"]
            .as_str()
            .ok_or_else(|| chunk_split::Error::ModuleRefused {
                reason: "no text".to_string(),
            })?;
        let mut ranges = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive("\n\n") {
            at += line.chars().count();
            ranges.push([at - line.chars().count(), at]);
        }
        serde_json::to_vec(&serde_json::json!({ "ranges": ranges })).map_err(|error| {
            chunk_split::Error::ModuleRefused {
                reason: error.to_string(),
            }
        })
    }
}

/// Answers whatever ranges it is given, so a bad cut can be asked for.
struct Ranges(Vec<(usize, usize)>);

impl CutModule for Ranges {
    fn run(&self, _request: &[u8]) -> chunk_split::Result<Vec<u8>> {
        serde_json::to_vec(&serde_json::json!({ "ranges": self.0 })).map_err(|error| {
            chunk_split::Error::ModuleRefused {
                reason: error.to_string(),
            }
        })
    }
}

/// Refuses every cut, as a module that cannot run its rules does.
struct Refusing(&'static str);

impl CutModule for Refusing {
    fn run(&self, _request: &[u8]) -> chunk_split::Result<Vec<u8>> {
        Err(chunk_split::Error::ModuleRefused {
            reason: self.0.to_string(),
        })
    }
}

/// The hash of the module a cutter here runs: the definition records it.
const MODULE_HASH: &str = "9f2c1b0e5d4a3c2b1a0f9e8d7c6b5a4938271605f4e3d2c1b0a9f8e7d6c5b4a39";

fn config(max_chars: usize, overlap: usize) -> ChunkConfig {
    ChunkConfig::new(SplitterVersion::CURRENT.number(), max_chars, overlap).unwrap()
}

fn cutter<M>(module: M) -> ModuleCutter<M>
where
    M: CutModule,
{
    ModuleCutter::new("scenes", 2, config(1600, 0), MODULE_HASH, module)
}

#[test]
fn a_module_cuts_a_text_into_the_chunks_its_ranges_name() {
    let text = "First scene.\n\nSecond scene.\n\nThird scene.";
    let chunks = cutter(ByParagraph).cut(text).unwrap();
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>(),
        ["First scene.\n\n", "Second scene.\n\n", "Third scene."]
    );
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| (chunk.start, chunk.end))
            .collect::<Vec<_>>(),
        [(0, 14), (14, 29), (29, 41)]
    );
    assert_eq!(
        chunks[0].hash,
        chunk_split::hash::text_hash("First scene.\n\n")
    );
}

#[test]
fn a_module_cuts_by_characters_not_bytes() {
    let text = "日本語.\n\nSecond.";
    let chunks = cutter(ByParagraph).cut(text).unwrap();
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>(),
        ["日本語.\n\n", "Second."]
    );
}

#[test]
fn the_module_the_definition_names_is_the_cutter_of_its_chunks() {
    let cutter = cutter(ByParagraph);
    assert_eq!(cutter.name(), "scenes");
    assert_eq!(cutter.version(), 2);
    assert_eq!(cutter.hash(), Some(MODULE_HASH));
}

#[test]
fn ranges_that_leave_a_gap_are_refused() {
    let error = cutter(Ranges(vec![(0, 4), (5, 9)]))
        .cut("One. Two.")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("starts at 5 where the one before it ends at 4"),
        "{error}"
    );
}

#[test]
fn ranges_that_stop_before_the_text_ends_are_refused() {
    let error = cutter(Ranges(vec![(0, 4)])).cut("One. Two.").unwrap_err();
    assert!(
        error.to_string().contains("ends at 4 of the text's 9"),
        "{error}"
    );
}

#[test]
fn a_cut_that_covers_nothing_is_refused() {
    let error = cutter(Ranges(vec![])).cut("One. Two.").unwrap_err();
    assert!(error.to_string().contains("cuts nothing"), "{error}");
}

#[test]
fn a_chunk_past_the_end_of_the_text_is_refused() {
    let error = cutter(Ranges(vec![(0, 4), (4, 20)]))
        .cut("One. Two.")
        .unwrap_err();
    assert!(
        error.to_string().contains("runs past the text's 9"),
        "{error}"
    );
}

#[test]
fn a_chunk_longer_than_the_definition_allows_is_refused() {
    let cutter = ModuleCutter::new(
        "scenes",
        1,
        config(4, 0),
        MODULE_HASH,
        Ranges(vec![(0, 5), (5, 9)]),
    );
    let error = cutter.cut("One. Two.").unwrap_err();
    assert!(
        error.to_string().contains("longer than the definition's 4"),
        "{error}"
    );
}

#[test]
fn a_module_that_refuses_the_cut_is_named_with_what_it_said() {
    let error = cutter(Refusing("no scenes in this text"))
        .cut("One.")
        .unwrap_err();
    let text = error.to_string();
    assert!(text.contains("'scenes' version 2"), "{text}");
    assert!(text.contains("no scenes in this text"), "{text}");
}

#[test]
fn ranges_cover_the_whole_text_with_no_gaps() {
    let text = "One. Two.\n\nThree.\n\nFour. Five.";
    let chunks = from_ranges(text, &[(0, 11), (11, 19), (19, 30)]).unwrap();
    assert_eq!(chunks.first().unwrap().start, 0);
    assert_eq!(chunks.last().unwrap().end, text.chars().count());
    for pair in chunks.windows(2) {
        assert_eq!(pair[0].end, pair[1].start);
    }
}

#[test]
fn an_empty_text_cuts_into_no_chunk() {
    assert!(from_ranges("", &[]).unwrap().is_empty());
}

#[test]
fn one_character_ranges_over_a_long_text_are_cut_in_one_pass() {
    let text: String = std::iter::repeat_n('あ', 20_000).collect();
    let ranges: Vec<(usize, usize)> = (0..20_000).map(|i| (i, i + 1)).collect();
    let chunks = from_ranges(&text, &ranges).unwrap();
    assert_eq!(chunks.len(), 20_000);
    for (i, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.start, i);
        assert_eq!(chunk.text, "あ");
    }
}

#[test]
fn more_ranges_than_characters_are_refused_before_any_chunk_is_built() {
    let error = from_ranges("ab", &[(0, 0); 5]).unwrap_err();
    let chunk_split::Error::InvalidRanges { reason } = &error else {
        panic!("expected InvalidRanges, got {error:?}");
    };
    assert!(reason.contains("names 5 chunks"), "{reason}");
}
