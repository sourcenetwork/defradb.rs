//! What waits on a document is released by the commit that changes the
//! document's verdicts: a block of it left waiting, or the blocks that count
//! changed. The blocks built on its first block and the chunks of it a peer
//! sent wait for exactly that, and the judgement that makes it so may run
//! long after the operation that allowed it arrived (owed work), so neither
//! that operation's arrival nor the document's own blocks can release them.

use std::sync::Arc;

use storage::corekv::OnCommit;

use super::error::Result;
use super::judge::DocumentJudged;
use crate::merge::governance::LocalCommitRelease;

/// Where a judgement that released something reports it once it commits.
pub(crate) type Release = Arc<dyn LocalCommitRelease>;

/// When `judged` released something, tell `release` about `doc_id` once the
/// transaction of `systemstore` commits.
pub(crate) async fn release_on_commit(
    systemstore: &datastore::NamespaceView,
    release: Option<&Release>,
    judged: &DocumentJudged,
    doc_id: &str,
) -> Result<()> {
    let Some(release) = release.filter(|_| judged.released).cloned() else {
        return Ok(());
    };
    let doc_id = doc_id.to_owned();
    systemstore
        .on_commit(OnCommit::Sync(Box::new(move || {
            release.document_judged(doc_id)
        })))
        .await
        .map_err(crate::Error::from)?;
    Ok(())
}
