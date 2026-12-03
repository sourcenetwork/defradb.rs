use crate::corekv::AppendLog;

/// The commit-ordered log of embeddings a write deferred until after its
/// commit: `/elog/head` and `/elog/row/<position>`.
pub fn embedding_pending_log() -> AppendLog {
    AppendLog::new(b"/elog/head".to_vec(), b"/elog/row/".to_vec())
}

/// The log of deferred embeddings waiting out the retry delay of `level`:
/// `/elog/retry/<level>/head` and `/elog/retry/<level>/row/<position>`. Every
/// entry of one level waits the same delay, so a level's entries come due in
/// the order they were appended.
pub fn embedding_retry_log(level: u8) -> AppendLog {
    let base = format!("/elog/retry/{level}/");
    AppendLog::new(
        format!("{base}head").into_bytes(),
        format!("{base}row/").into_bytes(),
    )
}
