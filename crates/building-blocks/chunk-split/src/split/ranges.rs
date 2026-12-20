//! The chunks a cutter module's character ranges name: the host builds and hashes
//! them, so a module decides only where a text is cut.

use crate::split::Chunk;

/// The chunks `ranges` name in `text`, or why they are not a cut of it.
pub fn from_ranges(text: &str, ranges: &[(usize, usize)]) -> crate::Result<Vec<Chunk>> {
    let chars = text.chars().count();
    if ranges.is_empty() && chars != 0 {
        return Err(crate::Error::InvalidRanges {
            reason: "it cuts nothing".to_string(),
        });
    }
    let mut chunks = Vec::with_capacity(ranges.len());
    let mut at = 0;
    for &(start, end) in ranges {
        if start != at {
            return Err(crate::Error::InvalidRanges {
                reason: format!("a chunk starts at {start} where the one before it ends at {at}"),
            });
        }
        if end <= start {
            return Err(crate::Error::InvalidRanges {
                reason: format!("a chunk from {start} to {end} holds nothing"),
            });
        }
        if end > chars {
            return Err(crate::Error::InvalidRanges {
                reason: format!(
                    "a chunk from {start} to {end} runs past the text's {chars} characters"
                ),
            });
        }
        let cut = text
            .chars()
            .skip(start)
            .take(end - start)
            .collect::<String>();
        chunks.push(Chunk {
            start,
            end,
            hash: crate::hash::text_hash(&cut),
            text: cut,
        });
        at = end;
    }
    if at != chars {
        return Err(crate::Error::InvalidRanges {
            reason: format!("the last chunk ends at {at} of the text's {chars} characters"),
        });
    }
    Ok(chunks)
}
