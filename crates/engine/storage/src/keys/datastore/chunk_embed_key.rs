use crate::corekv::AppendLog;

/// The log of the chunks of one chunk collection that wait for their vectors,
/// for the node that wrote them.
/// Head: `/celog/<collShortID>/head`
/// Entries: `/celog/<collShortID>/row/<position>`
pub fn chunk_embed_log(collection_short_id: u32) -> AppendLog {
    let base = format!("/celog/{collection_short_id}/");
    AppendLog::new(
        format!("{base}head").into_bytes(),
        format!("{base}row/").into_bytes(),
    )
}
