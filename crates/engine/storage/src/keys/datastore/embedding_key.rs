use crate::corekv::AppendLog;

/// The commit-ordered log of embeddings a write deferred until after its
/// commit: `/elog/head` and `/elog/row/<position>`.
pub fn embedding_pending_log() -> AppendLog {
    AppendLog::new(b"/elog/head".to_vec(), b"/elog/row/".to_vec())
}
