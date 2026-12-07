use std::sync::Arc;

use datastore::NamespaceView;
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

#[cfg(not(test))]
const PAGE: usize = 256;
#[cfg(test)]
const PAGE: usize = 2;
const LEVELS: usize = RETRY_LEVELS as usize + 1;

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
    pending: PendingEmbedding,
}

struct LogRemoval {
    level: Level,
    positions: std::ops::RangeInclusive<u64>,
}

struct Plan {
    entries: Vec<Planned>,
    removals: Vec<LogRemoval>,
}

#[derive(Default)]
struct LevelScan {
    entries: Vec<Planned>,
    ranges: [Option<(u64, u64)>; LEVELS],
    next: [Option<u64>; LEVELS],
    exhausted: [bool; LEVELS],
}

struct Ready {
    planned: usize,
    input: EmbeddingInput,
    expected: Document,
    expected_fields: RapidHashSet<String>,
}

/// One pass over the deferred embeddings that are due. Each log gets a fair
/// share of the page before fresh records fill the rest, so a stream of fresh
/// records cannot starve a retry level. Each successful or stale record leaves
/// the log; a failed one moves to the retry level of its failure count and
/// waits out that level's delay, so an outage costs one provider round trip
/// per record per delay, not per pass.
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
    for (planned, entry) in plan.entries.iter().enumerate() {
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
        let planned = &plan.entries[entry.planned];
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
    let retry_now = if carry.is_empty() {
        now
    } else {
        now_micros(db)
    };
    let txn = db.new_txn(false).await?;
    let datastore = txn.datastore()?;
    for entry in &carry {
        let mut retry = entry.pending.clone();
        retry.failures = retry.failures.saturating_add(1);
        retry.not_before_micros =
            retry_now.saturating_add(retry_delay(retry.failures).as_micros() as u64);
        datastore
            .append(&log_of(retry_level(retry.failures)), &retry.encode()?, None)
            .await?;
    }
    for removal in &plan.removals {
        datastore
            .truncate_log(&log_of(removal.level), removal.positions.clone())
            .await?;
    }
    drop(datastore);
    txn.commit().await?;
    db.embedding_drains
        .backlog()
        .drained(plan.entries.len() - carry.len(), carry.len());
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

async fn read_level(
    datastore: &NamespaceView,
    level: Level,
    now: u64,
    limit: usize,
    scan: &mut LevelScan,
) -> crate::Result<bool> {
    let log = log_of(level);
    let mut options = IterOptions::default().with_prefix(log.entry_prefix().to_vec());
    if let Some(start) = scan.next[usize::from(level)] {
        options = options.with_start(log.entry_key(start));
    }
    let mut iter = datastore
        .iterator(options)
        .await
        .map_err(crate::error::Error::from)?;
    let mut taken = 0;
    while taken < limit {
        let Some(pair) = iter.next().await.map_err(crate::error::Error::Storage)? else {
            iter.close().await.map_err(crate::error::Error::Storage)?;
            return Ok(true);
        };
        let Ok(position) = position(&pair.key) else {
            warn!(
                level,
                key = %String::from_utf8_lossy(&pair.key),
                "deferred embedding record has no log position; leaving its log untouched"
            );
            iter.close().await.map_err(crate::error::Error::Storage)?;
            return Ok(true);
        };
        let pending = match PendingEmbedding::decode(&pair.value) {
            Ok(pending) => pending,
            Err(error) => {
                warn!(
                    level,
                    position,
                    %error,
                    "discarding an undecodable deferred embedding record"
                );
                let removal = scan.ranges[usize::from(level)].get_or_insert((position, position));
                removal.1 = position;
                scan.next[usize::from(level)] = Some(position.saturating_add(1));
                continue;
            }
        };
        if !is_due(pending.not_before_micros, now) {
            iter.close().await.map_err(crate::error::Error::Storage)?;
            return Ok(true);
        }
        let removal = scan.ranges[usize::from(level)].get_or_insert((position, position));
        removal.1 = position;
        scan.next[usize::from(level)] = Some(position.saturating_add(1));
        scan.entries.push(Planned { pending });
        taken += 1;
    }
    iter.close().await.map_err(crate::error::Error::Storage)?;
    Ok(false)
}

/// The records due at `now`. Each log gets a fair share first, then the
/// remaining page comes from the logs in order. Every value examined on the
/// way is removed, including one that cannot be decoded, so corruption is
/// discarded without blocking the records behind it.
async fn plan<S>(db: &DB<S>, now: u64) -> crate::Result<Option<Plan>>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let datastore = snapshot.datastore()?;
    let read = async {
        let mut scan = LevelScan::default();
        let fair_share = PAGE.div_ceil(LEVELS);
        for level in 0..=RETRY_LEVELS {
            if scan.entries.len() == PAGE {
                break;
            }
            scan.exhausted[usize::from(level)] = read_level(
                &datastore,
                level,
                now,
                fair_share.min(PAGE - scan.entries.len()),
                &mut scan,
            )
            .await?;
        }
        for level in 0..=RETRY_LEVELS {
            if scan.entries.len() == PAGE {
                break;
            }
            if scan.exhausted[usize::from(level)] {
                continue;
            }
            scan.exhausted[usize::from(level)] =
                read_level(&datastore, level, now, PAGE - scan.entries.len(), &mut scan).await?;
        }
        let removals = scan
            .ranges
            .into_iter()
            .enumerate()
            .filter_map(|(level, range)| {
                range.map(|(first, last)| LogRemoval {
                    level: level as u8,
                    positions: first..=last,
                })
            })
            .collect();
        Ok::<_, crate::error::Error>(Plan {
            entries: scan.entries,
            removals,
        })
    }
    .await;
    let _ = snapshot.discard();
    let plan = read?;
    Ok((!plan.entries.is_empty() || !plan.removals.is_empty()).then_some(plan))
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
                .map_err(crate::error::Error::from)?;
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
    use super::{log_of, plan, same_vector, PendingEmbedding};
    use crate::database::DB;
    use document::NormalValue;
    use storage::RegolithStore;

    fn pending(doc_id: &str) -> PendingEmbedding {
        PendingEmbedding {
            collection: "Users".into(),
            doc_id: doc_id.into(),
            field: "name_v".into(),
            expected_vector: None,
            provider: "openai".into(),
            url: "http://localhost".into(),
            model: "model".into(),
            creator: None,
            encrypt_doc: false,
            encrypt_fields: Vec::new(),
            failures: 0,
            not_before_micros: 0,
        }
    }

    async fn append_records(db: &DB<RegolithStore>, level: u8, records: &[PendingEmbedding]) {
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        for record in records {
            datastore
                .append(&log_of(level), &record.encode().unwrap(), None)
                .await
                .unwrap();
        }
        drop(datastore);
        txn.commit().await.unwrap();
    }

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

    #[test]
    fn retry_levels_share_a_page_with_fresh_records() {
        workers::block_on(async {
            let db = DB::with_options(
                RegolithStore::in_memory().unwrap(),
                crate::DbOptions::default(),
            )
            .unwrap();
            append_records(&db, 0, &[pending("one"), pending("two"), pending("three")]).await;
            append_records(&db, 1, &[pending("retry")]).await;

            let plan = plan(&db, 1_000_000).await.unwrap().unwrap();

            assert_eq!(plan.entries.len(), super::PAGE);
            assert!(plan.removals.iter().any(|removal| removal.level == 1));
        })
        .unwrap();
    }

    #[test]
    fn an_undecodable_record_is_removed_without_blocking_the_log() {
        workers::block_on(async {
            let db = DB::with_options(
                RegolithStore::in_memory().unwrap(),
                crate::DbOptions::default(),
            )
            .unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let datastore = txn.datastore().unwrap();
            datastore
                .append(&log_of(0), b"not a pending embedding", None)
                .await
                .unwrap();
            drop(datastore);
            txn.commit().await.unwrap();
            append_records(&db, 0, &[pending("one"), pending("two")]).await;

            let plan = plan(&db, 1_000_000).await.unwrap().unwrap();

            assert_eq!(plan.entries.len(), super::PAGE);
            assert_eq!(plan.removals.len(), 1);
            assert_eq!(plan.removals[0].positions, 1..=3);
        })
        .unwrap();
    }
}
