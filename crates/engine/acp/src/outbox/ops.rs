//! Reads and writes of owed changes, through whatever transaction runs them.
//!
//! The counts of what is owed (per object, per actor a delete names on an
//! object, and for the node) are owed values
//! ([`storage::merge::owed`]): a staged part that only [`stage`] adds to and
//! a settled part that only [`settle`] adds to, both by blind merges. What is
//! owed is the difference. A count is never put or deleted, so a reader of
//! its staged part is refused at commit only by staging, never by a settle
//! (`proofs/tla/OwedParts.tla`, `proofs/lean/OwedParts.lean`). A fully
//! settled count stays as one small folded operand and reads as nothing
//! owed, exactly as an absent key does.
//!
//! A tuple keeps no count: its live sequences are its record of what is owed
//! on it (`proofs/lean/OwedLive.lean`), and stagers of one tuple are ordered
//! by its head key, which only staging reads and writes.

use storage::corekv::{IterOptions, Reader, Store, Writer};
use storage::merge::counter_i64;
use storage::merge::owed::{self, part, Counters};

use super::keys::{self, OwedTupleState};
use super::record::{
    InFlight, NewOwedChange, OwedAuthority, OwedChange, OwedOp, OwedState, OwedSubject, OwedTuple,
};
use crate::error::{Error, Result};
use crate::relation::OWNER_RELATION;

fn storage_error(error: storage::corekv::Error) -> Error {
    Error::Storage(error.to_string())
}

fn inconsistent(what: &str, seq: u64) -> Error {
    Error::Storage(format!("owed ACP change {seq} has no {what}"))
}

/// The first counter of a count: changes on the node; deletes wider than one
/// actor on an object; deletes naming an actor on an object.
pub(super) const FIRST: usize = 0;
/// The second counter: deletes of the owner relation naming an actor on an
/// object, and transfers of an object away from an actor; archives of an
/// object. The node's leaves it at zero.
pub(super) const SECOND: usize = 1;
/// How far the settled part sits from the staged one.
const SETTLED: usize = 2;

/// What a count owes, of its first and of its second counter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Owed {
    pub(super) first: u64,
    pub(super) second: u64,
}

impl Owed {
    fn of(counters: Counters) -> Self {
        Self {
            first: counters[FIRST].saturating_sub(counters[FIRST + SETTLED]),
            second: counters[SECOND].saturating_sub(counters[SECOND + SETTLED]),
        }
    }
}

/// The parts a reader names to decide on the staged `counters`.
pub(super) fn staged_parts(counters: &[usize]) -> Vec<u32> {
    counters.iter().map(|&counter| part(counter)).collect()
}

/// What the count at `key` owes, read through `parts`: validated at commit
/// against staging that touches one of them, never against a settle. No
/// parts reads it unvalidated. An absent count owes nothing.
pub(super) async fn owed_at<R>(reader: &R, key: &[u8], parts: &[u32]) -> Result<Owed>
where
    R: Reader + ?Sized,
{
    let Some(bytes) = reader.get_parts(key, parts).await.map_err(storage_error)? else {
        return Ok(Owed::default());
    };
    owed::read(bytes.as_ref())
        .map(Owed::of)
        .ok_or_else(|| Error::Serialization("owed ACP count is malformed".into()))
}

/// What a live key holds: whether its change is a delete, or a transfer,
/// which revokes no tuple of its own (its actor's denial is counted).
const LIVE_ADD: &[u8] = &[0];
const LIVE_DELETE: &[u8] = &[1];
const LIVE_TRANSFER: &[u8] = &[2];

/// What is unsettled on one tuple, from its live sequences: the first and
/// last are its oldest and latest, and how many there are, and how many of
/// them are deletes, are its counts. Only settling passes, reports and exact
/// relationship observations ask, in transactions of their own.
pub(crate) async fn tuple_state<R>(reader: &R, tuple: &OwedTuple) -> Result<Option<OwedTupleState>>
where
    R: Reader + ?Sized,
{
    let prefix = keys::live_prefix(tuple);
    let mut iter = reader
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .map_err(storage_error)?;
    let mut state: Option<OwedTupleState> = None;
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        let seq = keys::live_seq(&entry.key, &prefix)?;
        let delete = match entry.value.as_ref() {
            LIVE_ADD | LIVE_TRANSFER => 0,
            LIVE_DELETE => 1,
            _ => {
                return Err(Error::Serialization(
                    "owed ACP live key is malformed".into(),
                ))
            }
        };
        state = Some(match state {
            Some(state) => OwedTupleState {
                latest: seq,
                unsettled: state.unsettled.saturating_add(1),
                deletes: state.deletes.saturating_add(delete),
                ..state
            },
            None => OwedTupleState {
                oldest: seq,
                latest: seq,
                unsettled: 1,
                deletes: delete,
            },
        });
    }
    Ok(state)
}

/// The adds owed on `tuple`, oldest first, or none when a delete of it is
/// owed as well. The scan is validated, as [`tuple_unsettled_in`]'s is.
pub(crate) async fn live_adds<R>(reader: &R, tuple: &OwedTuple) -> Result<Vec<OwedChange>>
where
    R: Reader + ?Sized,
{
    let prefix = keys::live_prefix(tuple);
    let mut iter = reader
        .iterator(
            IterOptions::new()
                .with_prefix(prefix.clone())
                .with_validation(true),
        )
        .await
        .map_err(storage_error)?;
    let mut sequences = Vec::new();
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        if entry.value.as_ref() != LIVE_ADD {
            return Ok(Vec::new());
        }
        sequences.push(keys::live_seq(&entry.key, &prefix)?);
    }
    drop(iter);
    let mut adds = Vec::with_capacity(sequences.len());
    for seq in sequences {
        adds.push(
            change(reader, seq)
                .await?
                .ok_or_else(|| inconsistent("record", seq))?,
        );
    }
    Ok(adds)
}

/// The sequence of the latest change ever staged on `tuple`, which settling
/// leaves in place: what an answer about the tuple must postdate. Read as a
/// whole value, so a change staged on the tuple that commits first aborts the
/// decision resting on it.
pub async fn tuple_head<R>(reader: &R, tuple: &OwedTuple) -> Result<Option<u64>>
where
    R: Reader + ?Sized,
{
    let Some(bytes) = reader
        .get(&keys::head_key(tuple))
        .await
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    <[u8; 8]>::try_from(bytes.as_ref())
        .map(|seq| Some(u64::from_be_bytes(seq)))
        .map_err(|_| Error::Serialization("owed ACP head is malformed".into()))
}

/// Whether `tuple` owes a change, and whether the oldest one it owes is at
/// rest (refused, or waiting for authority): one that will not settle by
/// itself. `None` when nothing is owed on it.
pub(crate) async fn tuple_rest<R>(reader: &R, tuple: &OwedTuple) -> Result<Option<bool>>
where
    R: Reader + ?Sized,
{
    let Some(state) = tuple_state(reader, tuple).await? else {
        return Ok(None);
    };
    let oldest = change(reader, state.oldest)
        .await?
        .ok_or_else(|| inconsistent("record", state.oldest))?;
    Ok(Some(!matches!(oldest.state, OwedState::Staged)))
}

/// Whether `tuple` has a change owed to the provider that this transaction
/// sees: one it staged itself, or one committed before it and not settled.
/// The scan is validated, so a change on the tuple that commits first aborts
/// the decision resting on it, and the re-run decides again.
pub async fn tuple_unsettled_in<R>(reader: &R, tuple: &OwedTuple) -> Result<bool>
where
    R: Reader + ?Sized,
{
    let mut iter = reader
        .iterator(
            IterOptions::new()
                .with_prefix(keys::live_prefix(tuple))
                .with_validation(true),
        )
        .await
        .map_err(storage_error)?;
    Ok(iter.next().await.map_err(storage_error)?.is_some())
}

/// The deletes owed on one object as this transaction sees them, each its
/// tuple: from the object's live keys, whose last eight bytes are the
/// change's sequence, and the change's record.
pub(super) async fn owed_deletes_on<R>(
    reader: &R,
    policy_id: &str,
    resource: &str,
    object: &str,
) -> Result<Vec<OwedTuple>>
where
    R: Reader + ?Sized,
{
    let prefix = keys::object_live_prefix(policy_id, resource, object);
    let mut iter = reader
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(storage_error)?;
    let mut seqs = Vec::new();
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        if entry.value.as_ref() != LIVE_DELETE {
            continue;
        }
        let seq = entry
            .key
            .len()
            .checked_sub(8)
            .and_then(|at| <[u8; 8]>::try_from(&entry.key[at..]).ok())
            .map(u64::from_be_bytes)
            .ok_or_else(|| Error::Serialization("owed ACP live key is malformed".into()))?;
        seqs.push(seq);
    }
    drop(iter);
    let mut deletes = Vec::with_capacity(seqs.len());
    for seq in seqs {
        let change = change(reader, seq)
            .await?
            .ok_or_else(|| inconsistent("record", seq))?;
        deletes.push(change.tuple);
    }
    Ok(deletes)
}

/// How many changes are unsettled on one object: its tuples' live
/// sequences. Only reports and tests ask; no decision rests on it.
pub(super) async fn unsettled_on<R>(
    reader: &R,
    policy_id: &str,
    resource: &str,
    object: &str,
) -> Result<u64>
where
    R: Reader + ?Sized,
{
    let prefix = keys::object_live_prefix(policy_id, resource, object);
    let mut iter = reader
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(storage_error)?;
    let mut count = 0;
    while iter.next().await.map_err(storage_error)?.is_some() {
        count += 1;
    }
    Ok(count)
}

/// The sequences unsettled on one object, in order: its tuples' live
/// sequences. Read by the delete that archives it, which drops those not
/// yet sent; nothing decided rests on it.
pub(super) async fn live_on<R>(
    reader: &R,
    policy_id: &str,
    resource: &str,
    object: &str,
) -> Result<Vec<u64>>
where
    R: Reader + ?Sized,
{
    let prefix = keys::object_live_prefix(policy_id, resource, object);
    let mut iter = reader
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(storage_error)?;
    let mut seqs = Vec::new();
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        let tail = entry
            .key
            .len()
            .checked_sub(8)
            .ok_or_else(|| Error::Serialization("owed ACP live key is malformed".into()))?;
        seqs.push(keys::live_seq(&entry.key, &entry.key[..tail])?);
    }
    seqs.sort_unstable();
    Ok(seqs)
}

/// The node's count, read without validation: every staging and settling
/// transaction merges into it, and none may conflict on it.
pub(super) async fn unsettled<R>(reader: &R) -> Result<u64>
where
    R: Reader + ?Sized,
{
    Ok(owed_at(reader, keys::UNSETTLED_KEY, &[]).await?.first)
}

/// The node's count, read validated on what was staged only: a transaction
/// that stages and commits after this read aborts the reader, whose re-run
/// reads again; a settle never does, and only lowers what is owed.
pub(super) async fn unsettled_validated<R>(reader: &R) -> Result<u64>
where
    R: Reader + ?Sized,
{
    let parts = staged_parts(&[FIRST]);
    Ok(owed_at(reader, keys::UNSETTLED_KEY, &parts).await?.first)
}

/// How many changes one acting DID has unsettled, read without validation as
/// the node's count is.
pub(super) async fn unsettled_by<R>(reader: &R, actor: &identity::Did) -> Result<u64>
where
    R: Reader + ?Sized,
{
    let Some(bytes) = reader
        .get_parts(&keys::actor_key(actor), &[])
        .await
        .map_err(storage_error)?
    else {
        return Ok(0);
    };
    let count: [u8; 8] = bytes
        .as_ref()
        .try_into()
        .map_err(|_| Error::Serialization("owed ACP count is malformed".into()))?;
    Ok(u64::try_from(i64::from_be_bytes(count)).unwrap_or(0))
}

pub(super) async fn change<R>(reader: &R, seq: u64) -> Result<Option<OwedChange>>
where
    R: Reader + ?Sized,
{
    reader
        .get(&keys::queue_key(seq))
        .await
        .map_err(storage_error)?
        .map(|bytes| OwedChange::decode(&bytes))
        .transpose()
}

/// The changes after `after` in sequence order, until their records pass
/// `max_bytes`: at least one when any is left.
pub(super) async fn page<R>(
    reader: &R,
    after: Option<u64>,
    max_bytes: usize,
    max_changes: usize,
) -> Result<Vec<OwedChange>>
where
    R: Reader + ?Sized,
{
    let mut options = IterOptions::new().with_prefix(keys::queue_prefix());
    match after {
        Some(u64::MAX) => return Ok(Vec::new()),
        Some(seq) => options = options.with_start(keys::queue_key(seq + 1)),
        None => {}
    }
    let mut iter = reader.iterator(options).await.map_err(storage_error)?;
    let mut page = Vec::new();
    let mut bytes = 0;
    while bytes < max_bytes && page.len() < max_changes {
        let Some(entry) = iter.next().await.map_err(storage_error)? else {
            break;
        };
        bytes += entry.value.len();
        page.push(OwedChange::decode(&entry.value)?);
    }
    Ok(page)
}

/// How many changes the store still owes in the layout before the counts
/// were split ([`keys::LEGACY_QUEUE_PREFIX`]): one record each, deleted when it
/// settled. The rest of that layout (counts settled to zero, the sequence
/// counter, notes of discarded changes) owes nothing and is not counted.
pub(crate) async fn legacy_changes<R>(reader: &R) -> Result<u64>
where
    R: Reader + ?Sized,
{
    let options = IterOptions::new().with_prefix(keys::LEGACY_QUEUE_PREFIX.to_vec());
    let mut iter = reader.iterator(options).await.map_err(storage_error)?;
    let mut count = 0;
    while iter.next().await.map_err(storage_error)?.is_some() {
        count += 1;
    }
    Ok(count)
}

async fn put<T>(txn: &T, key: &[u8], value: &[u8]) -> Result<()>
where
    T: Writer + ?Sized,
{
    txn.set_shared(key, value).await.map_err(storage_error)
}

async fn remove<T>(txn: &T, key: &[u8]) -> Result<()>
where
    T: Writer + ?Sized,
{
    txn.delete_shared(key).await.map_err(storage_error)
}

async fn merge<T>(txn: &T, key: &[u8], operand: &[u8]) -> Result<()>
where
    T: Writer + ?Sized,
{
    txn.merge_shared(key, operand).await.map_err(storage_error)
}

/// The amounts one change adds to a count: to the staged part when it is
/// staged, to the settled part when it is settled.
fn amounts(first: bool, second: bool, settled: bool) -> Counters {
    let at = if settled { SETTLED } else { 0 };
    let mut counters = [0; owed::COUNTERS];
    counters[FIRST + at] = u64::from(first);
    counters[SECOND + at] = u64::from(second);
    counters
}

/// Merge one change into every count it is part of, staged or settled.
/// Only merges: no count is read here, and none is put or deleted.
async fn account<T>(txn: &T, change: &OwedChange, settled: bool) -> Result<()>
where
    T: Writer + ?Sized,
{
    let tuple = &change.tuple;
    let delete = change.op == OwedOp::Delete;
    let delta = |first, second| owed::delta(amounts(first, second, settled));
    if delete && !matches!(tuple.subject, OwedSubject::Actor { .. }) {
        let object = keys::object_key(&tuple.policy_id, &tuple.resource, &tuple.object);
        merge(txn, &object, &delta(true, false)).await?;
    }
    if change.op == OwedOp::Archive {
        let object = keys::object_key(&tuple.policy_id, &tuple.resource, &tuple.object);
        merge(txn, &object, &delta(false, true)).await?;
    }
    // A transfer takes the owner relation from its actor: counted as such a
    // delete naming it, it denies the actor on the object until it settles.
    if change.op == OwedOp::Transfer {
        let actor = keys::subject_key(
            &tuple.policy_id,
            &tuple.resource,
            &tuple.object,
            &change.actor,
        );
        merge(txn, &actor, &delta(true, true)).await?;
    }
    if let (true, OwedSubject::Actor { did }) = (delete, &tuple.subject) {
        let subject = keys::subject_key(&tuple.policy_id, &tuple.resource, &tuple.object, did);
        merge(
            txn,
            &subject,
            &delta(true, tuple.relation == OWNER_RELATION),
        )
        .await?;
    }
    // A reader owed with its registration, and an archive, were never added
    // to the admission counts, so their settles take nothing from them: both
    // read the record.
    if change.with_registration || change.outside_admission_counts {
        return Ok(());
    }
    merge(txn, keys::UNSETTLED_KEY, &delta(true, false)).await?;
    let actor = storage::merge::counter_i64(if settled { -1 } else { 1 });
    merge(txn, &keys::actor_key(&change.actor), &actor).await
}

/// What a change's record says about how it was staged, beside the change.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct StageMarks {
    /// Owed with its object's registration ([`OwedChange::with_registration`]).
    pub with_registration: bool,
    /// An archive staged by its actor's own delete
    /// ([`OwedChange::deleted_by_actor`]).
    pub deleted_by_actor: bool,
}

/// Record `new` in `txn`. The tuple's head key is read before the sequence
/// is allocated and written after: a transaction that stages the same tuple
/// and commits first aborts this one, and the attempt that then commits read
/// that commit before it took its own, later, sequence. Settling never
/// touches the head key, so a settle of the tuple aborts nothing.
///
/// A transfer orders its whole object the same way
/// (`proofs/tla/OwnerTransfer.tla`, `CommitConflict`). Every staging on the
/// object blind-merges its staging marker; a transfer reads that marker
/// validated and writes the object's transfer key, which every other change
/// reads validated. Of a transfer and another change staged on one object at
/// once, the one that commits second is aborted, and its next attempt takes
/// a later sequence: changes on an object around a transfer hold their places
/// in the queue in the order they committed. Two changes that are not
/// transfers do not conflict by this, and a settle touches neither key.
pub(super) async fn stage<T>(
    txn: &T,
    sequences: &dyn Store,
    new: NewOwedChange,
    marks: StageMarks,
) -> Result<OwedChange>
where
    T: Reader + Writer + ?Sized,
{
    let head_key = keys::head_key(&new.tuple);
    txn.get(&head_key).await.map_err(storage_error)?;
    let transfer_key =
        keys::transfer_key(&new.tuple.policy_id, &new.tuple.resource, &new.tuple.object);
    let staged_key = keys::staged_key(&new.tuple.policy_id, &new.tuple.resource, &new.tuple.object);
    if new.op == OwedOp::Transfer {
        txn.get(&staged_key).await.map_err(storage_error)?;
    } else {
        txn.get(&transfer_key).await.map_err(storage_error)?;
    }
    let seq = sequences
        .allocate(keys::SEQUENCE_KEY, 1)
        .await
        .map_err(storage_error)?
        .start;
    let change = OwedChange {
        with_registration: marks.with_registration,
        deleted_by_actor: marks.deleted_by_actor,
        outside_admission_counts: new.op == OwedOp::Archive,
        ..OwedChange::staged(seq, new)
    };
    let record = change.encode_admitted()?;

    put(txn, &keys::queue_key(seq), &record).await?;
    put(txn, &head_key, &seq.to_be_bytes()).await?;
    if change.op == OwedOp::Transfer {
        put(txn, &transfer_key, &seq.to_be_bytes()).await?;
    }
    let live = match change.op {
        OwedOp::Add => LIVE_ADD,
        OwedOp::Transfer => LIVE_TRANSFER,
        OwedOp::Delete | OwedOp::Archive => LIVE_DELETE,
    };
    put(txn, &keys::live_key(&change.tuple, seq), live).await?;
    merge(txn, &staged_key, &counter_i64(1)).await?;
    account(txn, &change, false).await?;
    Ok(change)
}

/// Delete the record of change `seq`, which the provider now holds or its
/// owner gave up, and merge it into the settled part of every count it is in.
/// `false` when no such change is owed. The record, read validated, is what
/// makes a settle count only a change still owed: two settles of one change
/// conflict on it, and the second finds nothing.
pub(super) async fn settle<T>(txn: &T, seq: u64) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let Some(settled) = change(txn, seq).await? else {
        return Ok(false);
    };
    let live = keys::live_key(&settled.tuple, seq);
    if txn.get(&live).await.map_err(storage_error)?.is_none() {
        return Err(inconsistent("live sequence", seq));
    }
    remove(txn, &keys::queue_key(seq)).await?;
    remove(txn, &live).await?;
    account(txn, &settled, true).await?;
    Ok(true)
}

/// The record's bytes, the provider's words kept with it halved until it
/// fits. A change is admitted only if it fits parked or in flight with
/// [`super::RESERVED_REASON_BYTES`] of words in each place, so this ends; a
/// record written with longer words, by this version or an earlier one,
/// is cut here before anything is added to it.
fn encode_fitting(change: &mut OwedChange) -> Result<Vec<u8>> {
    loop {
        match change.encode() {
            Ok(record) => return Ok(record),
            Err(Error::OwedChangeTooLarge { .. }) if change.shorten_reason() => {}
            Err(error) => return Err(error),
        }
    }
}

/// Record what a submission of change `seq` came to: its state, how many
/// submissions in a row the provider answered this way, and its words. The
/// answer is known, so the change is no longer in flight. Only the change's
/// own record is written; its tuple's state and the counts stay as they are,
/// since the change is as unsettled as before. `false` when no such change
/// is owed.
///
/// The provider's words are cut until the record fits.
pub(super) async fn mark<T>(
    txn: &T,
    seq: u64,
    state: OwedState,
    attempts: u32,
    error: Option<String>,
) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let Some(mut marked) = change(txn, seq).await? else {
        return Ok(false);
    };
    marked.attempts = attempts;
    marked.state = state;
    marked.last_error = error;
    marked.in_flight = None;
    let record = encode_fitting(&mut marked)?;
    put(txn, &keys::queue_key(seq), &record).await?;
    Ok(true)
}

/// Store `flight` with every change of `seqs`, before the request it names
/// is sent: the digest first, then the same digest with the transaction
/// hash. Each must be owed and staged, and unmarked or marked with the same
/// digest. Only the changes' own records are written. `false`, with nothing
/// written, when one is not.
pub(super) async fn mark_in_flight<T>(txn: &T, seqs: &[u64], flight: &InFlight) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let mut marked = Vec::with_capacity(seqs.len());
    for &seq in seqs {
        let Some(mut owed) = change(txn, seq).await? else {
            return Ok(false);
        };
        let same = owed
            .in_flight
            .as_ref()
            .is_none_or(|earlier| earlier.digest == flight.digest);
        if owed.state != OwedState::Staged || !same {
            return Ok(false);
        }
        owed.in_flight = Some(flight.clone());
        marked.push((seq, encode_fitting(&mut owed)?));
    }
    for (seq, record) in marked {
        put(txn, &keys::queue_key(seq), &record).await?;
    }
    Ok(true)
}

/// Clear the in-flight mark of change `seq`: its request is known not to
/// have taken effect, or nothing on this node can tell that it did. With
/// `alone` the change goes in a request of its own from now on. `false`
/// when no such change is owed or it is not marked with `digest`.
pub(super) async fn clear_in_flight<T>(txn: &T, seq: u64, digest: &str, alone: bool) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let Some(mut owed) = change(txn, seq).await? else {
        return Ok(false);
    };
    if owed.in_flight.as_ref().map(|flight| flight.digest.as_str()) != Some(digest) {
        return Ok(false);
    }
    owed.in_flight = None;
    owed.alone |= alone;
    put(txn, &keys::queue_key(seq), &owed.encode()?).await?;
    Ok(true)
}

/// Record a fresh authority with change `seq` and make it owed again: staged,
/// with no submission counted against it and no error kept. Only the
/// change's own record is written. `false` when no such change is owed.
pub(super) async fn reauthorize<T>(txn: &T, seq: u64, authority: OwedAuthority) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let Some(mut owed) = change(txn, seq).await? else {
        return Ok(false);
    };
    owed.authority = authority;
    owed.state = OwedState::Staged;
    owed.attempts = 0;
    owed.last_error = None;
    put(txn, &keys::queue_key(seq), &owed.encode_admitted()?).await?;
    Ok(true)
}

/// The most notes of discarded changes a node keeps. A note is deleted when
/// its change's actor is told; past this bound the oldest goes first.
pub const MAX_DISCARD_NOTES: usize = 1_000;

/// Delete the record of change `seq` without the provider holding it, as
/// [`settle`] does, and keep a note of it and of `reason` for its actor. The
/// note holds the change and no credential. `false` when no such change is
/// owed.
pub(super) async fn discard<T>(txn: &T, seq: u64, reason: &str) -> Result<bool>
where
    T: Reader + Writer + ?Sized,
{
    let Some(owed) = change(txn, seq).await? else {
        return Ok(false);
    };
    if !settle(txn, seq).await? {
        return Ok(false);
    }
    let mut note = owed.discarded(reason.to_owned());
    let record = encode_fitting(&mut note)?;
    let options = IterOptions::new().with_prefix(keys::discard_prefix());
    let mut iter = txn.iterator(options).await.map_err(storage_error)?;
    let mut oldest = None;
    let mut kept = 0;
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        oldest.get_or_insert(entry.key);
        kept += 1;
    }
    drop(iter);
    if let (Some(oldest), true) = (oldest, kept >= MAX_DISCARD_NOTES) {
        remove(txn, &oldest).await?;
    }
    put(txn, &keys::discard_key(seq), &record).await?;
    Ok(true)
}

/// The note of the discarded change `seq`, if one is kept.
pub(super) async fn discarded<R>(reader: &R, seq: u64) -> Result<Option<OwedChange>>
where
    R: Reader + ?Sized,
{
    reader
        .get(&keys::discard_key(seq))
        .await
        .map_err(storage_error)?
        .map(|bytes| OwedChange::decode(&bytes))
        .transpose()
}

/// Every note of a discarded change, in sequence order. There are at most
/// [`MAX_DISCARD_NOTES`].
pub(super) async fn discards<R>(reader: &R) -> Result<Vec<OwedChange>>
where
    R: Reader + ?Sized,
{
    let options = IterOptions::new().with_prefix(keys::discard_prefix());
    let mut iter = reader.iterator(options).await.map_err(storage_error)?;
    let mut notes = Vec::new();
    while let Some(entry) = iter.next().await.map_err(storage_error)? {
        notes.push(OwedChange::decode(&entry.value)?);
    }
    Ok(notes)
}

/// Delete the note of the discarded change `seq`: its actor was told.
pub(super) async fn acknowledge<T>(txn: &T, seq: u64) -> Result<()>
where
    T: Writer + ?Sized,
{
    remove(txn, &keys::discard_key(seq)).await
}
