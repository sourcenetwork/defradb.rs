use std::sync::Arc;

use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{IterOptions, Store};
use storage::keys::embedding_pending_log;
use tracing::warn;

use crate::database::DB;
use crate::read::lensed::autocommit::LensedAutoCommitFetcher;
use crate::remote_inputs::Embedding;
use crate::search::async_embedding::record::PendingEmbedding;
use crate::search::async_embedding::replay_context;
use crate::search::embedding::{source_text, EmbeddingInput};
use crate::AutoCommitMutator;

const PAGE: usize = 256;

#[derive(Clone)]
struct Planned {
    position: u64,
    encoded: Vec<u8>,
    pending: PendingEmbedding,
}

struct Ready {
    planned: usize,
    input: EmbeddingInput,
    expected: Document,
    expected_fields: RapidHashSet<String>,
}

/// One pass over the oldest page of deferred embeddings. Each successful or
/// stale entry leaves the log; provider failures are appended at the tail to
/// be retried without holding back the entries behind them.
pub(crate) async fn drain_pending<S>(db: &Arc<DB<S>>) -> crate::Result<usize>
where
    S: Store + 'static,
{
    let Some(plan) = plan(db).await? else {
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
                warn!(
                    collection = %entry.pending.collection,
                    doc_id = %entry.pending.doc_id,
                    field = %entry.pending.field,
                    %error,
                    "deferred embedding could not be prepared; the next sweep retries it"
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
                    warn!(
                        collection = %planned.pending.collection,
                        doc_id = %planned.pending.doc_id,
                        field = %planned.pending.field,
                        %error,
                        "deferred embedding write failed; the next sweep retries it"
                    );
                    carry.push(planned);
                }
            },
            Err(error) => {
                warn!(
                    collection = %planned.pending.collection,
                    doc_id = %planned.pending.doc_id,
                    field = %planned.pending.field,
                    %error,
                    "embedding provider failed after retries; the next sweep asks again"
                );
                carry.push(planned);
            }
        }
    }
    if !plan.is_empty() {
        let txn = db.new_txn(false).await?;
        let datastore = txn.datastore()?;
        for entry in &carry {
            datastore
                .append(&embedding_pending_log(), &entry.encoded, None)
                .await?;
        }
        datastore
            .truncate_log(
                &embedding_pending_log(),
                plan.first()
                    .expect("a non-empty plan has a first entry")
                    .position
                    ..=plan
                        .last()
                        .expect("a non-empty plan has a last entry")
                        .position,
            )
            .await?;
        drop(datastore);
        txn.commit().await?;
    }
    Ok(handled)
}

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

async fn plan<S>(db: &DB<S>) -> crate::Result<Option<Vec<Planned>>>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let datastore = snapshot.datastore()?;
    let log = embedding_pending_log();
    let read = async {
        let mut iter = datastore
            .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
            .await
            .map_err(crate::error::Error::Storage)?;
        let mut entries = Vec::new();
        while entries.len() < PAGE {
            let Some(pair) = iter.next().await.map_err(crate::error::Error::Storage)? else {
                break;
            };
            let pending = PendingEmbedding::decode(&pair.value)?;
            entries.push(Planned {
                position: position(&pair.key)?,
                encoded: pair.value.to_vec(),
                pending,
            });
        }
        iter.close().await.map_err(crate::error::Error::Storage)?;
        Ok::<_, crate::error::Error>(entries)
    }
    .await;
    let _ = snapshot.discard();
    let entries = read?;
    Ok((!entries.is_empty()).then_some(entries))
}

pub(crate) async fn pending_count<S>(db: &DB<S>) -> crate::Result<usize>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let datastore = snapshot.datastore()?;
    let log = embedding_pending_log();
    let count = async {
        let mut iter = datastore
            .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
            .await
            .map_err(crate::error::Error::Storage)?;
        let mut count = 0;
        while iter
            .next()
            .await
            .map_err(crate::error::Error::Storage)?
            .is_some()
        {
            count += 1;
        }
        iter.close().await.map_err(crate::error::Error::Storage)?;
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
