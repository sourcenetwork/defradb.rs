use std::sync::Arc;

use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{AppendLog, IterOptions, Store};
use storage::keys::{embedding_pending_log, embedding_retry_log};
use tracing::warn;

use crate::database::DB;
use crate::read::lensed::autocommit::LensedAutoCommitFetcher;
use crate::remote_inputs::Embedding;
use crate::search::async_embedding::backlog::{is_due, retry_delay, retry_level, RETRY_LEVELS};
use crate::search::async_embedding::record::PendingEmbedding;
use crate::search::async_embedding::replay_context;
use crate::search::embedding::{source_text, EmbeddingInput};
use crate::AutoCommitMutator;

const PAGE: usize = 256;

/// Where a planned record was read: the log of fresh records (level 0) or
/// the retry log of a level.
type Level = u8;

fn log_of(level: Level) -> AppendLog {
    match level {
        0 => embedding_pending_log(),
        level => embedding_retry_log(level),
    }
}

#[derive(Clone)]
struct Planned {
    level: Level,
    position: u64,
    pending: PendingEmbedding,
}

struct Ready {
    planned: usize,
    input: EmbeddingInput,
    expected: Document,
    expected_fields: RapidHashSet<String>,
}

/// One pass over the deferred embeddings that are due: the oldest page of
/// fresh records, then the due head of each retry level. Each successful or
/// stale record leaves the log; a failed one moves to the retry level of its
/// failure count and waits out that level's delay, so an outage costs one
/// provider round trip per record per delay, not per pass.
pub(crate) async fn drain_pending<S>(db: &Arc<DB<S>>) -> crate::Result<usize>
where
    S: Store + 'static,
{
    let now = now_micros(db);
    let Some(plan) = plan(db, now).await? else {
        return Ok(0);
    };
    let mut ready = Vec::new();
    let mut carry = Vec::new();
    let mut handled = 0;
    for (planned, entry) in plan.iter().enumerate() {
        match prepare(db, planned, &entry.pending).await {
            Ok(Some(prepared)) => ready.push(prepared),
            Ok(None) => handled += 1,
            Err(error) => {
                failed(
                    &entry.pending,
                    &error.to_string(),
                    "deferred embedding could not be prepared",
                );
                carry.push(entry);
            }
        }
    }
    let keys = ready
        .iter()
        .map(|entry| Embedding::new(entry.input.clone()))
        .collect::<Vec<_>>();
    let answers = db.remote_inputs().embeddings().get_many(keys).await;
    for (entry, answer) in ready.into_iter().zip(answers) {
        let planned = &plan[entry.planned];
        match answer {
            Ok(vector) => match write_vector(
                db,
                &planned.pending,
                entry.expected,
                entry.expected_fields,
                &vector,
            )
            .await
            {
                Ok(()) => handled += 1,
                Err(query::error::QueryError::DocumentNotFound(_))
                | Err(query::error::QueryError::DocumentDeleted(_)) => handled += 1,
                Err(error) => {
                    failed(
                        &planned.pending,
                        &error.to_string(),
                        "deferred embedding write failed",
                    );
                    carry.push(planned);
                }
            },
            Err(error) => {
                failed(
                    &planned.pending,
                    &error.to_string(),
                    "embedding provider failed after retries",
                );
                carry.push(planned);
            }
        }
    }
    let txn = db.new_txn(false).await?;
    let datastore = txn.datastore()?;
    for entry in &carry {
        let mut retry = entry.pending.clone();
        retry.failures = retry.failures.saturating_add(1);
        retry.not_before_micros =
            now.saturating_add(retry_delay(retry.failures).as_micros() as u64);
        datastore
            .append(&log_of(retry_level(retry.failures)), &retry.encode()?, None)
            .await?;
    }
    for level in 0..=RETRY_LEVELS {
        let mut positions = plan
            .iter()
            .filter(|entry| entry.level == level)
            .map(|entry| entry.position);
        let Some(first) = positions.next() else {
            continue;
        };
        let last = positions.next_back().unwrap_or(first);
        datastore.truncate_log(&log_of(level), first..=last).await?;
    }
    drop(datastore);
    txn.commit().await?;
    db.embedding_drains
        .backlog()
        .drained(plan.len() - carry.len(), carry.len());
    Ok(handled)
}

/// Warns about a failed record on its first failure and then each time its
/// count doubles, so a provider that stays down does not flood the log.
fn failed(pending: &PendingEmbedding, error: &str, what: &str) {
    let failures = pending.failures.saturating_add(1);
    if failures.is_power_of_two() {
        warn!(
            collection = %pending.collection,
            doc_id = %pending.doc_id,
            field = %pending.field,
            failures,
            retry_in_secs = retry_delay(failures).as_secs(),
            %error,
            "{what}; it is asked again after its retry delay"
        );
    }
}

fn now_micros<S>(db: &DB<S>) -> u64
where
    S: Store,
{
    match db.options().async_embedding_clock() {
        Some(clock) => clock.now_micros(),
        None => PLATFORM.elapsed().as_micros() as u64,
    }
}

/// The platform's monotonic clock, from the first time a drain read it.
static PLATFORM: regolith::sync::Lazy<web_time::Instant> =
    regolith::sync::Lazy::new(web_time::Instant::now);

async fn prepare<S>(
    db: &Arc<DB<S>>,
    planned: usize,
    pending: &PendingEmbedding,
) -> crate::Result<Option<Ready>>
where
    S: Store + 'static,
{
    let Some(collection) = db
        .get_collection(&pending.collection)
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?
    else {
        return Ok(None);
    };
    let Some(embedding) = collection
        .schema()
        .vector_embeddings
        .iter()
        .find(|embedding| embedding.field_name == pending.field)
    else {
        return Ok(None);
    };
    let fetched = LensedAutoCommitFetcher::new(Arc::clone(db))
        .get_by_ids(&pending.collection, std::slice::from_ref(&pending.doc_id))
        .await
        .map_err(|error| crate::error::Error::Other(error.to_string()))?;
    let Some(current) = fetched.into_docs().into_iter().next() else {
        return Ok(None);
    };
    if !same_vector(
        current.get(&pending.field),
        pending.expected_vector.as_ref(),
    ) {
        return Ok(None);
    }
    let mut expected_fields = embedding
        .fields
        .iter()
        .cloned()
        .collect::<RapidHashSet<_>>();
    expected_fields.insert(pending.field.clone());
    Ok(Some(Ready {
        planned,
        input: EmbeddingInput {
            provider: pending.provider.clone(),
            url: pending.url.clone(),
            model: pending.model.clone(),
            api_key: db.options().embedding_config().api_key.clone(),
            text: source_text(embedding, &current),
        },
        expected: current,
        expected_fields,
    }))
}

fn same_vector(current: Option<&NormalValue>, expected: Option<&NormalValue>) -> bool {
    fn present(value: Option<&NormalValue>) -> Option<&NormalValue> {
        value.filter(|value| !matches!(value, NormalValue::Null))
    }

    present(current) == present(expected)
}

async fn write_vector<S>(
    db: &Arc<DB<S>>,
    pending: &PendingEmbedding,
    expected: Document,
    expected_fields: RapidHashSet<String>,
    vector: &[f64],
) -> query::error::Result<()>
where
    S: Store + 'static,
{
    let Some(collection) = db
        .get_collection(&pending.collection)
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?
    else {
        return Ok(());
    };
    if !collection
        .schema()
        .vector_embeddings
        .iter()
        .any(|embedding| embedding.field_name == pending.field)
    {
        return Ok(());
    }
    let doc_id = DocID::from_string(&pending.doc_id)
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let mut patch = Document::new(collection.schema_arc());
    patch.set_id(doc_id);
    patch
        .set(
            pending.field.clone(),
            NormalValue::Float64Array(vector.to_vec()),
        )
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let mut modified = RapidHashSet::new();
    modified.insert(pending.field.clone());
    let context = replay_context(pending);
    AutoCommitMutator::new(Arc::clone(db))
        .update_if_fields_unchanged_as(
            &context,
            &pending.collection,
            expected,
            expected_fields,
            patch,
            modified,
        )
        .await
        .map(|_| ())
}

/// The records due at `now`: up to a page of fresh records, then, while the
/// page has room, the head of each retry level up to its first record that
/// is not due. A level's records come due in the order they were appended,
/// so each log is read from its head and truncated as one range.
async fn plan<S>(db: &DB<S>, now: u64) -> crate::Result<Option<Vec<Planned>>>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let datastore = snapshot.datastore()?;
    let read = async {
        let mut entries = Vec::new();
        for level in 0..=RETRY_LEVELS {
            if entries.len() >= PAGE {
                break;
            }
            let log = log_of(level);
            let mut iter = datastore
                .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
                .await
                .map_err(crate::error::Error::Storage)?;
            while entries.len() < PAGE {
                let Some(pair) = iter.next().await.map_err(crate::error::Error::Storage)? else {
                    break;
                };
                let pending = PendingEmbedding::decode(&pair.value)?;
                if !is_due(pending.not_before_micros, now) {
                    break;
                }
                entries.push(Planned {
                    level,
                    position: position(&pair.key)?,
                    pending,
                });
            }
            iter.close().await.map_err(crate::error::Error::Storage)?;
        }
        Ok::<_, crate::error::Error>(entries)
    }
    .await;
    let _ = snapshot.discard();
    let entries = read?;
    Ok((!entries.is_empty()).then_some(entries))
}

/// Every record the log holds, fresh and waiting to retry.
pub(crate) async fn pending_count<S>(db: &DB<S>) -> crate::Result<usize>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let datastore = snapshot.datastore()?;
    let count = async {
        let mut count = 0;
        for level in 0..=RETRY_LEVELS {
            let log = log_of(level);
            let mut iter = datastore
                .iterator(
                    IterOptions::default()
                        .with_prefix(log.entry_prefix().to_vec())
                        .with_keys_only(true),
                )
                .await
                .map_err(crate::error::Error::Storage)?;
            while iter
                .next()
                .await
                .map_err(crate::error::Error::Storage)?
                .is_some()
            {
                count += 1;
            }
            iter.close().await.map_err(crate::error::Error::Storage)?;
        }
        Ok::<_, crate::error::Error>(count)
    }
    .await;
    let _ = snapshot.discard();
    count
}

fn position(key: &[u8]) -> crate::Result<u64> {
    key.len()
        .checked_sub(20)
        .and_then(|start| std::str::from_utf8(&key[start..]).ok())
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| crate::error::Error::Other("embedding log entry without a position".into()))
}

#[cfg(test)]
mod tests {
    use super::same_vector;
    use document::NormalValue;

    #[test]
    fn an_empty_vector_matches_absent_or_null() {
        let null = NormalValue::Null;
        assert!(same_vector(None, Some(&null)));
        assert!(same_vector(Some(&null), None));
        assert!(same_vector(Some(&null), Some(&null)));
    }

    #[test]
    fn different_vectors_do_not_match() {
        let current = NormalValue::Float64Array(vec![1.0, 0.0, 0.0]);
        let expected = NormalValue::Float64Array(vec![0.0, 1.0, 0.0]);
        assert!(!same_vector(Some(&current), Some(&expected)));
    }
}
