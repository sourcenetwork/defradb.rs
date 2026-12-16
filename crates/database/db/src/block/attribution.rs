//! Durable auxiliary attribution. Denial markers contain no bytes or grants.

use cid::Cid;
use datastore::NamespaceView;

use crate::{Error, Result};

fn denial_key(cid: &Cid) -> Vec<u8> {
    format!("/block/deny/{cid}").into_bytes()
}

fn collection_key(cid: &Cid) -> Vec<u8> {
    format!("/block/collection/{cid}").into_bytes()
}

/// A permanent negative fact, independent of ownership and signature bytes.
pub(crate) async fn deny(systemstore: &NamespaceView, cid: &Cid) -> Result<()> {
    systemstore.set(&denial_key(cid), &[]).await?;
    Ok(())
}

pub async fn is_denied(systemstore: &NamespaceView, cid: &Cid) -> Result<bool> {
    Ok(systemstore.get(&denial_key(cid)).await?.is_some())
}

/// A collection signature has no document ID. This describes its policy
/// scope; the serving gate still makes the authorization decision.
pub(crate) async fn record_collection_signature(
    systemstore: &NamespaceView,
    cid: &Cid,
    version: &str,
) -> Result<()> {
    systemstore
        .set(&collection_key(cid), version.as_bytes())
        .await?;
    Ok(())
}

pub async fn collection_signature_version(
    systemstore: &NamespaceView,
    cid: &Cid,
) -> Result<Option<String>> {
    systemstore
        .get(&collection_key(cid))
        .await?
        .map(|bytes| {
            String::from_utf8(bytes.to_vec())
                .map_err(|error| Error::Serialization(error.to_string()))
        })
        .transpose()
}
