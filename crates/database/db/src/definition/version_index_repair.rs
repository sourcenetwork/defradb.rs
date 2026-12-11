//! Startup repair of version indexes whose definitions prove they are orphaned.

use datastore::{BasicTxn, NamespaceView};
use schema::CollectionVersion;
use storage::corekv::{
    IterOptions, Iterator, Key, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture,
    RetryAttemptValue, RetryTxn, Store,
};
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};

use crate::error::{Error, Result};
use crate::DB;

/// Remove only indexes whose decoded key and definition establish an orphan.
pub(crate) async fn repair_orphaned_collection_version_indexes<S>(db: &DB<S>) -> Result<usize>
where
    S: Store,
{
    let attempt = RepairAttempt {
        crdts: db.crdts().clone(),
    };
    let value = db
        .store()
        .transact_retry(db.options().retry_options(), Box::new(attempt))
        .await
        .map_err(|error| match error.downcast_abort::<Error>() {
            Ok(error) => error,
            Err(error) => Error::Storage(error.into_storage()),
        })?;
    let report = value
        .downcast::<RepairReport>()
        .map_err(|_| Error::Other("invalid version index repair result".into()))?;
    if report.removed > 0 {
        tracing::warn!(
            count = report.removed,
            entries = ?report.samples,
            "Removed collection version index entries with no matching definitions"
        );
    }
    Ok(report.removed)
}

struct RepairAttempt {
    crdts: storage::Crdts,
}

impl RetryAttemptFn for RepairAttempt {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let txn = BasicTxn::from_retry_attempt_io(io, 0, self.crdts.clone());
            let report = remove_orphans(&txn.systemstore())
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(|error| crate::error::retry_io_error(error.into()))?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(report) as RetryAttemptValue)
        })
    }
}

struct RepairReport {
    removed: usize,
    samples: Vec<String>,
}

async fn remove_orphans(systemstore: &NamespaceView) -> Result<RepairReport> {
    let mut orphaned = Vec::new();
    let mut samples = Vec::new();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(CollectionVersionKey::version_prefix()))
        .await
        .map_err(Error::from)?;
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let key = match std::str::from_utf8(&pair.key) {
            Ok(key) => key,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Cannot decode collection version index key; entry retained"
                );
                continue;
            }
        };
        let Some(rest) = key.strip_prefix("/collection/version/") else {
            continue;
        };
        let Some((indexed_collection_id, version_id)) = rest.rsplit_once('/') else {
            continue;
        };
        let definition = systemstore
            .get(&CollectionKey::new(version_id).bytes())
            .await
            .map_err(Error::from)?;
        let orphaned_here = match definition {
            None => true,
            Some(bytes) => match serde_json::from_slice::<CollectionVersion>(&bytes) {
                Ok(definition) => definition.collection_id != indexed_collection_id,
                Err(error) => {
                    tracing::warn!(
                        %version_id,
                        %error,
                        "Cannot determine collection version index ownership; entry retained"
                    );
                    false
                }
            },
        };
        if orphaned_here {
            if samples.len() < 8 {
                samples.push(format!("{indexed_collection_id}/{version_id}"));
            }
            orphaned.push(pair.key.to_vec());
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    for key in &orphaned {
        systemstore.delete(key).await.map_err(Error::from)?;
    }
    Ok(RepairReport {
        removed: orphaned.len(),
        samples,
    })
}
