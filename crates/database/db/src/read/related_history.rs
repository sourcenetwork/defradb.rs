use cid::Cid;
use datastore::NamespaceView;
use storage::corekv::{AppendLog, IterOptions};
use storage::namespace::Namespace;

use crate::error::{Error, Result};

fn log(doc: u64) -> AppendLog {
    // One head gives independent document histories a common order.
    AppendLog::new(
        b"/arrival/history/head".to_vec(),
        format!("/arrival/history/doc/{doc:016x}/").into_bytes(),
    )
}

fn once_key(doc: u64, cid: &Cid) -> Vec<u8> {
    format!("/arrival/history/once/{doc:016x}/{cid}").into_bytes()
}

pub(crate) async fn record(
    headstore: &NamespaceView,
    doc: u64,
    cid: &Cid,
) -> storage::corekv::Result<()> {
    headstore
        .sibling(Namespace::Systemstore)
        .append(&log(doc), &cid.to_bytes(), Some(&once_key(doc, cid)))
        .await
}

pub(super) async fn position(store: &NamespaceView, doc: u64, cid: &Cid) -> Result<Option<u64>> {
    store
        .get(&once_key(doc, cid))
        .await?
        .map(|bytes| {
            bytes
                .as_ref()
                .try_into()
                .map(u64::from_be_bytes)
                .map_err(|_| Error::Serialization("invalid document history position".into()))
        })
        .transpose()
}

pub(super) async fn versions_through(
    store: &NamespaceView,
    doc: u64,
    cutoff: u64,
) -> Result<Box<dyn storage::corekv::Iterator>> {
    let log = log(doc);
    let mut end = log.entry_key(cutoff);
    end.push(0);
    Ok(store
        .iterator(
            IterOptions::new()
                .with_prefix(log.entry_prefix().to_vec())
                .with_end(end)
                .with_reverse(true),
        )
        .await?)
}
