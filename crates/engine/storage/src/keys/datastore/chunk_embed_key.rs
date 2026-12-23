use crate::corekv::AppendLog;

const LOGS: &str = "/celog/";

/// The log of the chunks of one chunk collection that wait for their vectors,
/// for the node that wrote them.
/// Head: `/celog/<collShortID>/head`
/// Entries: `/celog/<collShortID>/row/<position>`
pub fn chunk_embed_log(collection_short_id: u32) -> AppendLog {
    let base = format!("{LOGS}{collection_short_id}/");
    AppendLog::new(
        format!("{base}head").into_bytes(),
        format!("{base}row/").into_bytes(),
    )
}

/// What the keys of every collection's log start with.
pub fn chunk_embed_logs() -> Vec<u8> {
    LOGS.as_bytes().to_vec()
}

/// The collection whose log `key` belongs to.
pub fn chunk_embed_log_owner(key: &[u8]) -> Option<u32> {
    let rest = key.strip_prefix(LOGS.as_bytes())?;
    let end = rest.iter().position(|byte| *byte == b'/')?;
    std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

/// A key past every key of the collection's log, and before the next log's.
pub fn chunk_embed_log_end(collection_short_id: u32) -> Vec<u8> {
    let after_slash = char::from(b'/' + 1);
    format!("{LOGS}{collection_short_id}{after_slash}").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_key_names_its_collection_and_lies_before_the_logs_end() {
        for id in [1, 7, 70, 700, u32::MAX] {
            let log = chunk_embed_log(id);
            for key in [
                log.head_key().to_vec(),
                log.entry_key(1),
                log.entry_key(u64::MAX),
            ] {
                assert_eq!(chunk_embed_log_owner(&key), Some(id));
                assert!(key < chunk_embed_log_end(id));
            }
            for other in [1, 7, 70, 700] {
                let first = chunk_embed_log(other).head_key().to_vec();
                assert!(
                    other == id
                        || (first < chunk_embed_log_end(id)) == (first.as_slice() < log.head_key())
                );
            }
        }
        assert_eq!(chunk_embed_log_owner(b"/celog/x/head"), None);
        assert_eq!(chunk_embed_log_owner(b"/iplog/7/head"), None);
    }
}
