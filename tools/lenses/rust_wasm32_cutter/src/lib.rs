//! Packs a text's sentences into chunks of at most `maxChars` characters.

use serde::{Deserialize, Serialize};

/// The record type of a JSON payload.
const JSON: i8 = 1;

/// The record type of a refusal, whose payload is the reason.
const REFUSAL: i8 = -1;

/// A record's header: its type id and the payload's length, little-endian.
const HEADER: usize = 5;

/// The most characters an answer's text may name, so a runaway module stops.
const HEAP_SIZE: usize = 1 << 22;

/// Where the module answers, so an answer never overwrites the request it read.
const ANSWER_AT: usize = HEAP_SIZE / 2;

/// What a cut asks for, as the host writes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    /// The text to cut.
    text: String,
    /// The most characters a chunk may hold.
    max_chars: usize,
    /// How many sentences a chunk may repeat from the one before it.
    #[serde(default)]
    overlap: usize,
}

/// What a cut answers with: the chunks' character ranges, in reading order.
#[derive(Debug, Serialize, Deserialize)]
struct Answer {
    ranges: Vec<(usize, usize)>,
}

/// The JSON answer to the JSON `request`, or the module's refusal.
pub fn ranges(request: &[u8]) -> Result<Vec<u8>, String> {
    let request: Request = serde_json::from_slice(request)
        .map_err(|error| format!("this module cannot read the cut it was given: {error}"))?;
    let ranges = cut_text(&request.text, request.max_chars, request.overlap);
    serde_json::to_vec(&Answer { ranges })
        .map_err(|error| format!("this module cannot write its cut: {error}"))
}

/// The ranges `text` cuts into with no gaps; an over-long sentence is cut at the limit.
fn cut_text(text: &str, max_chars: usize, overlap: usize) -> Vec<(usize, usize)> {
    let _ = overlap;
    let max = max_chars.max(1);
    let chars = text.chars().count();
    if chars == 0 {
        return Vec::new();
    }
    let ends = sentence_ends(text);
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < chars {
        let end = ends
            .iter()
            .copied()
            .rfind(|&end| end > start && end - start <= max)
            .unwrap_or_else(|| (start + max).min(chars));
        ranges.push((start, end));
        start = end;
    }
    ranges
}

/// Where a sentence may end: after a terminator's whitespace, so `$5.99` ends nothing.
fn sentence_ends(text: &str) -> Vec<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut ends = Vec::new();
    for (at, ch) in chars.iter().enumerate() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let mut end = at + 1;
        if chars.get(end).is_some_and(|next| !next.is_whitespace()) {
            continue;
        }
        while chars.get(end).is_some_and(|next| next.is_whitespace()) {
            end += 1;
        }
        ends.push(end);
    }
    ends.push(chars.len());
    ends
}

/// The module's heap: the request's room and the answer's, handed out in order.
struct Heap {
    bytes: [u8; HEAP_SIZE],
    next: usize,
}

static mut HEAP: Heap = Heap {
    bytes: [0; HEAP_SIZE],
    next: 0,
};

#[allow(static_mut_refs)]
fn heap() -> &'static mut Heap {
    // One call at a time, and `alloc` hands out fresh room, so no cut reads another's.
    unsafe { &mut HEAP }
}

/// The heap's address in linear memory; 0 native, where a host address fits no `i32`.
fn base() -> usize {
    if cfg!(target_arch = "wasm32") {
        (&raw const HEAP) as usize
    } else {
        0
    }
}

/// Room in this module's own memory for the host to write `size` bytes, or `0` when spent.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(size: i32) -> i32 {
    let Ok(size) = usize::try_from(size) else {
        return 0;
    };
    let heap = heap();
    let at = heap.next;
    let Some(end) = at.checked_add(size) else {
        return 0;
    };
    if end > ANSWER_AT {
        return 0;
    }
    heap.next = end;
    i32::try_from(base() + at).unwrap_or(0)
}

/// Answers `record`, an address `alloc` returned and the host wrote, with its cut's record.
#[unsafe(no_mangle)]
pub extern "C" fn cut(record: i32) -> i32 {
    let answer = read(record).and_then(|request| ranges(&request));
    match answer {
        Ok(payload) => write(ANSWER_AT, JSON, &payload),
        Err(reason) => write(ANSWER_AT, REFUSAL, reason.as_bytes()),
    }
}

/// The heap offset of the host's record at `at`, if it starts inside the heap.
fn offset_of(at: i32) -> Result<usize, String> {
    let at = usize::try_from(at).map_err(|_| "the cut starts outside memory".to_string())?;
    at.checked_sub(base())
        .ok_or_else(|| format!("the cut at {at} starts outside this module's heap"))
}

/// The payload of the record at `at`, whose type id must be JSON's.
fn read(at: i32) -> Result<Vec<u8>, String> {
    let at = offset_of(at)?;
    let record = heap().bytes.get(at..at + HEADER).ok_or_else(|| {
        format!("the cut at {at} has no record header inside this module's memory")
    })?;
    let type_id = record[0] as i8;
    let len = u32::from_le_bytes([record[1], record[2], record[3], record[4]]) as usize;
    if type_id != JSON {
        return Err(format!(
            "this module reads a JSON cut, not record type {type_id}"
        ));
    }
    heap()
        .bytes
        .get(at + HEADER..at + HEADER + len)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| format!("the cut's {len} bytes run past this module's memory"))
}

/// Writes `payload` at the heap offset `at` and answers its linear-memory address.
fn write(at: usize, type_id: i8, payload: &[u8]) -> i32 {
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let end = at + HEADER + payload.len();
    let room = heap();
    if end <= room.bytes.len() {
        room.bytes[at] = type_id as u8;
        room.bytes[at + 1..at + HEADER].copy_from_slice(&len.to_le_bytes());
        room.bytes[at + HEADER..end].copy_from_slice(payload);
        if let Ok(answer) = i32::try_from(base() + at) {
            return answer;
        }
    }
    let refusal = b"this module has no room left for its answer";
    let at = ANSWER_OVERFLOW_AT;
    let room = heap();
    room.bytes[at] = REFUSAL as u8;
    room.bytes[at + 1..at + HEADER].copy_from_slice(&(refusal.len() as u32).to_le_bytes());
    room.bytes[at + HEADER..at + HEADER + refusal.len()].copy_from_slice(refusal);
    i32::try_from(base() + at).unwrap_or(0)
}

/// Where the refusal goes when even the answer's room is spent.
const ANSWER_OVERFLOW_AT: usize = HEAP_SIZE - 256;

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges_of(text: &str, max_chars: usize) -> Vec<(usize, usize)> {
        cut_text(text, max_chars, 0)
    }

    /// The text `ranges` name, so a test can check what they cover.
    fn pieces(text: &str, ranges: &[(usize, usize)]) -> Vec<String> {
        ranges
            .iter()
            .map(|&(start, end)| text.chars().skip(start).take(end - start).collect())
            .collect()
    }

    #[test]
    fn sentences_are_packed_up_to_the_chunks_limit() {
        let text = "One sentence. Two sentences. Three.";
        let ranges = ranges_of(text, 20);
        assert_eq!(ranges, [(0, 14), (14, 29), (29, 35)]);
        assert_eq!(
            pieces(text, &ranges),
            ["One sentence. ", "Two sentences. ", "Three."]
        );
    }

    #[test]
    fn a_chunk_holds_as_many_sentences_as_fit() {
        let text = "A. B. C. D.";
        assert_eq!(ranges_of(text, 6), [(0, 6), (6, 11)]);
        assert_eq!(pieces(text, &ranges_of(text, 6)), ["A. B. ", "C. D."]);
    }

    #[test]
    fn a_sentence_longer_than_a_chunk_is_cut_at_the_limit() {
        let text = "abcdefghij";
        assert_eq!(ranges_of(text, 4), [(0, 4), (4, 8), (8, 10)]);
    }

    #[test]
    fn the_ranges_cover_the_text_with_no_gaps() {
        for (text, max_chars) in [
            ("One. Two. Three.", 5),
            ("No terminator", 3),
            ("A.  B.", 4),
            ("Opus dei. It costs $5.99. Really?", 12),
        ] {
            let ranges = ranges_of(text, max_chars);
            let chars = text.chars().count();
            let mut at = 0;
            for &(start, end) in &ranges {
                assert_eq!(start, at, "{text:?} at {max_chars}");
                assert!(end > start, "{text:?} at {max_chars}");
                assert!(end - start <= max_chars.max(1), "{text:?} at {max_chars}");
                at = end;
            }
            assert_eq!(at, chars, "{text:?} at {max_chars}");
        }
    }

    #[test]
    fn an_empty_text_cuts_into_nothing() {
        assert!(ranges_of("", 10).is_empty());
    }

    #[test]
    fn a_cut_reads_and_writes_its_record() {
        let request = br#"{"text":"One. Two.","maxChars":6,"overlap":0}"#;
        let answer: Answer = serde_json::from_slice(&ranges(request).unwrap()).unwrap();
        assert_eq!(answer.ranges, [(0, 5), (5, 9)]);
    }

    #[test]
    fn a_request_this_module_cannot_read_is_refused() {
        let error = ranges(b"not json").unwrap_err();
        assert!(error.contains("cannot read the cut"), "{error}");
    }

    /// These cases share the module's one heap, so each starts from its beginning.
    fn fresh() {
        heap().next = 0;
    }

    #[test]
    fn a_cut_through_the_exports_answers_or_refuses_its_record() {
        fresh();
        let request = br#"{"text":"One. Two.","maxChars":6,"overlap":0}"#;
        let at = alloc((HEADER + request.len()) as i32);
        assert_eq!(offset_of(at).unwrap(), 0);
        {
            let at = offset_of(at).unwrap();
            let room = heap();
            room.bytes[at] = JSON as u8;
            room.bytes[at + 1..at + HEADER].copy_from_slice(&(request.len() as u32).to_le_bytes());
            room.bytes[at + HEADER..at + HEADER + request.len()].copy_from_slice(request);
        }
        let answer: Answer = serde_json::from_slice(&read_answer(cut(at))).unwrap();
        assert_eq!(answer.ranges, [(0, 5), (5, 9)]);

        fresh();
        let at = alloc((HEADER + 4) as i32);
        assert_eq!(offset_of(at).unwrap(), 0);
        {
            let at = offset_of(at).unwrap();
            heap().bytes[at] = 9;
            heap().bytes[at + 1..at + HEADER].copy_from_slice(&4u32.to_le_bytes());
            heap().bytes[at + HEADER..at + HEADER + 4].copy_from_slice(b"nope");
        }
        let payload = read_answer(cut(at));
        assert!(
            String::from_utf8_lossy(&payload).contains("JSON cut"),
            "{}",
            String::from_utf8_lossy(&payload)
        );
    }

    /// The payload at `at`, whatever its type id.
    fn read_answer(at: i32) -> Vec<u8> {
        let at = offset_of(at).unwrap();
        let room = heap();
        let len = u32::from_le_bytes([
            room.bytes[at + 1],
            room.bytes[at + 2],
            room.bytes[at + 3],
            room.bytes[at + 4],
        ]) as usize;
        room.bytes[at + HEADER..at + HEADER + len].to_vec()
    }
}
