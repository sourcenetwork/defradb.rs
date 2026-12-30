//! Documents merged a batch at a time (`proofs/tla/BackupRestoreBatch.tla`).
//!
//! A document whose record ends is pending until its batch merges: once
//! [`BATCH_DOCUMENTS`] are pending, a pending head arrives late, or the file
//! stops. Its blocks are stored as they fill store writes, unmerged and
//! pending, and what is left of them before the batch merges; then every head of the batch merges
//! in file order, each through the merge handler with its own checks; then
//! what each head applied is marked merged, never before its merge
//! committed.
//!
//! The heads of documents this backup creates, one head each, merge up to
//! [`MERGES`] in one transaction, one after another as the file holds them:
//! one commit, one log sync, for all of them, and one more for their merged
//! marks. A head that cannot merge there (a refusal, a history too long for
//! one transaction) fails that transaction, and its heads merge again one
//! by one, each in its own, as a document the node held, a collection and a
//! document with several heads always do. A head the shared transaction
//! defers is merged again alone after the batch's runs finish, so a later
//! document in the batch can commit before an earlier one that deferred. A
//! failure stops the import with the error of the first document in file
//! order that failed, a document whose genesis head lookup failed at
//! assembly or whose ordinary head was awaited and never held by the trailer
//! included (`Restore::merge_pending_at_trailer` weighs the awaited heads
//! against the trailer batch's failures).

use blockstore::Blockstore;
use cid::Cid;
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler, MergeOutcome};

use super::{applied, field_head, record, Owner, Restore, Span, AWAITED};
use crate::backup::BackupError;
use crate::merge::MergeError;

/// Documents pending at most before their batch merges.
pub(super) const BATCH_DOCUMENTS: usize = 1024;
/// Heads merged in one transaction at most.
const MERGES: usize = 256;
/// Bytes of a batch's held heads at most, between merges: a document record
/// may name very many heads, so the batch is bounded by what those heads
/// weigh as well as by how many documents it holds. A span that fills it is
/// drained inside itself, in file order (`defra.backup.car.import`).
pub(super) const BATCH_BYTES: usize = 16 << 20;
/// What one held head costs beyond its block bytes: its CID, the owner it
/// carries and the merge that holds it. Counted as `PUT_BYTES` counts
/// `HELD_BLOCK`, so a record of many tiny heads is bounded too.
const HELD_HEAD: usize = 128;
/// Heads a batch's records name at most, held or awaited, before the batch
/// merges, except that one record's heads are counted whole: a file of
/// records each naming very many heads cannot grow a batch of two or more
/// records past this (`defra.backup.car.import`).
pub(super) const BATCH_HEADS: usize = 1 << 16;
/// Passes over a batch's deferred heads at most: each pass merges them again
/// alone, and a head still deferring after these cannot settle in this
/// import.
const DEFER_PASSES: usize = 3;

/// Whether a merge deferred: its verdict is retryable, so it settles once
/// what it waited for has committed.
fn is_deferred(result: &Result<MergeOutcome, MergeError>) -> bool {
    matches!(
        result,
        Ok(MergeOutcome::Skipped {
            terminal: false,
            ..
        })
    )
}

/// A failure and the place in the file of the document it belongs to: the
/// earliest failure in file order answers when several fail
/// (`defra.backup.car.import`, the first failure in file order).
struct Failure {
    place: u64,
    error: crate::Error,
}

/// Keeps `candidate` as the failure when its document comes earlier in the
/// file than the failure held already; a later failure never hides it. On
/// the same document the failure first met stays.
fn keep(failure: &mut Option<Failure>, candidate: Failure) {
    if failure
        .as_ref()
        .is_none_or(|held| candidate.place < held.place)
    {
        *failure = Some(candidate);
    }
}

/// A head a shared transaction deferred: what the retry needs to merge it
/// alone, without the payload the batch held. A governed collection without a
/// validator defers every head, so holding payloads across passes would keep
/// every batch's bytes alive at once (`defra.backup.car.import`).
#[derive(Clone)]
pub(super) struct DeferredHead {
    cid: Cid,
    doc_id: String,
    collection_id: String,
    creator: String,
    created: bool,
    /// The place in the file of the document whose head deferred.
    place: u64,
}

impl DeferredHead {
    fn of(merge_of: &BatchMerge) -> Self {
        Self {
            cid: merge_of.block.cid,
            doc_id: merge_of.block.doc_id.clone(),
            collection_id: merge_of.block.collection_id.clone(),
            creator: merge_of.block.creator.clone(),
            created: merge_of.created,
            place: merge_of.place,
        }
    }
}

/// One head of a merging batch.
#[derive(Clone)]
pub(super) struct BatchMerge {
    block: MergeBlock,
    created: bool,
    /// The head may merge in one transaction with its neighbours.
    shared: bool,
    /// The place in the file of the document whose head this is.
    place: u64,
}

impl Restore {
    /// The held bytes a batch ends at: [`BATCH_BYTES`], or a test's smaller
    /// bound.
    fn batch_bytes(&self) -> usize {
        #[cfg(test)]
        return self.batch_bytes;
        #[cfg(not(test))]
        BATCH_BYTES
    }

    /// Ends the document or collection whose blocks were arriving, if one
    /// was: it is pending until its batch merges.
    pub(super) async fn end_span(&mut self) -> crate::Result<()> {
        let Some(mut span) = self.span.take() else {
            return Ok(());
        };
        // A batch ends at 1024 documents, or before the spans already held
        // plus this one exceed 65536 heads (`defra.backup.car.import`): the
        // head bound counts this span's own heads before it joins, so spans
        // that are each under the bound cannot together take a batch over it.
        // The count is checked only here, between records: one record naming
        // more than 65536 heads joins an empty batch whole; `heads` drains it
        // inside its span only once its held heads reach the byte bound, and
        // it merges whole otherwise.
        if self.pending.len() >= BATCH_DOCUMENTS
            || (!self.pending.is_empty()
                && self.pending_head_count.saturating_add(span.heads.len()) > BATCH_HEADS)
        {
            if self.trailer.is_some() {
                self.merge_pending_at_trailer().await?;
            } else {
                self.merge_pending().await?;
            }
        }
        self.pending_head_count += span.heads.len();
        self.pending_heads.extend(span.heads.iter().copied());
        span.place = self.next_place;
        self.next_place += 1;
        self.pending.push(span);
        Ok(())
    }

    /// Stores what is held, merges the pending documents' heads, marks merged
    /// what they applied and stores the marks of what they created.
    ///
    /// A mark is written only after the merge it stands for, but before
    /// anything that reads it does: a relationship's store, or the next
    /// document's write, must see that this backup created the document.
    pub(super) async fn merge_pending(&mut self) -> crate::Result<()> {
        self.merge_pending_inner()
            .await?
            .map_or(Ok(()), |failure| Err(failure.error))
    }

    /// Drains the pending batch at the trailer, weighing every failure
    /// against a head the file never held: once the trailer arrives, an
    /// awaited head cannot arrive later, and the earliest document in file
    /// order answers (`defra.backup.car.import`).
    pub(super) async fn merge_pending_at_trailer(&mut self) -> crate::Result<()> {
        let mut failed = self.merge_pending_inner().await?;
        if let Some(missing) = self.awaited_failure() {
            keep(&mut failed, missing);
        }
        failed.map_or(Ok(()), |failure| Err(failure.error))
    }

    /// [`Self::merge_pending`]'s work, answering the earliest failure in file
    /// order for the caller to weigh when it still has a head to consider.
    async fn merge_pending_inner(&mut self) -> crate::Result<Option<Failure>> {
        self.flush().await?;
        self.pending_heads.clear();
        self.pending_head_count = 0;
        let pending = std::mem::take(&mut self.pending);
        let mut merges = Vec::new();
        let mut held = 0usize;
        let mut failed = None;
        for span in pending {
            let place = span.place;
            if let Err(failure) = self.heads(place, span, &mut merges, &mut held).await {
                keep(&mut failed, failure);
                break;
            }
        }
        // The spans before the one that failed are merged, not dropped: their
        // records ended before the failure, and a file cut short keeps what
        // its whole records held. Their own failure answers first when they
        // fail too (`defra.backup.car.import`, the first failure in file
        // order).
        if let Err(failure) = self.merge_runs(merges).await {
            keep(&mut failed, failure);
        }
        // A head a shared transaction deferred waits on a document that
        // committed with it: now that the runs before it are done, it sees
        // it. The deferrals are merged whatever the runs answered, as the
        // model's `Retry` runs before `Finish`: a deferral among a batch
        // that also refused is retried, not dropped. A failure earlier in
        // file order still answers first.
        if let Err(failure) = self.merge_deferred().await {
            keep(&mut failed, failure);
        }
        self.merges.settled().await;
        // The marks of what these documents created, now that their heads
        // merged and before a relationship on any of them is stored. A batch
        // with a refused head writes them too: the heads that merged are the
        // backup's, and a run that retries the file must find them marked as
        // created, not create them again.
        // The cleanup write's failure answers only when no document failed:
        // the first failure's own error is what the caller is owed, and the
        // documents whose heads merged stay merged either way.
        if let Err(error) = self.flush().await {
            keep(
                &mut failed,
                Failure {
                    place: u64::MAX,
                    error,
                },
            );
        }
        workers::yield_now().await;
        Ok(failed)
    }

    /// The head the file never held whose document comes earliest in it.
    fn awaited_failure(&self) -> Option<Failure> {
        self.awaited
            .iter()
            .map(|(cid, owner)| Failure {
                place: owner.place,
                error: BackupError::MissingHead(*cid).into(),
            })
            .min_by_key(|failure| failure.place)
    }

    /// Merges `merges` in file order: each run of created single-head
    /// documents in one transaction, the rest head by head. A run that fails
    /// stops the runs after it: a head that merged stays merged, and its
    /// failure answers (`defra.backup.car.import`, the first failure in file
    /// order; a deferred head's failure is weighed against it later).
    ///
    /// The documents this run creates that await their owner are recorded
    /// so first, in a write of their own, so none of them is ever committed
    /// public (`defra.backup.car.import.access_control`): a write that fails
    /// merges nothing.
    async fn merge_runs(&mut self, merges: Vec<BatchMerge>) -> std::result::Result<(), Failure> {
        if !self.awaiting.is_empty() {
            let place = merges.first().map_or(u64::MAX, |merge_of| merge_of.place);
            self.flush()
                .await
                .map_err(|error| Failure { place, error })?;
        }
        let mut merges = merges.into_iter().peekable();
        while let Some(first) = merges.next() {
            let mut run = vec![first];
            while run[0].shared
                && run.len() < MERGES
                && merges.peek().is_some_and(|next| next.shared)
            {
                run.extend(merges.next());
            }
            self.merge_run(&run).await?;
        }
        Ok(())
    }

    /// Merges `run` in one transaction when its heads may share one, and
    /// head by head otherwise, when that transaction fails, or when a head
    /// it judged defers; marks merged what the heads that merged applied and
    /// answers the first failure.
    ///
    /// A shared transaction judges a head without seeing the documents that
    /// merged before it in the same transaction: the validator reads through
    /// its own snapshot, so a head that depends on one of them defers. Its
    /// verdict is retryable, not final, and merging it alone settles what the
    /// batch could not. A deferred head is retried only after every run of
    /// the batch, so a later document of the run that committed can be
    /// applied before an earlier one that deferred.
    async fn merge_run(&mut self, run: &[BatchMerge]) -> std::result::Result<(), Failure> {
        let first_place = run[0].place;
        if run.len() > 1 {
            let blocks: Vec<MergeBlock> =
                run.iter().map(|merge_of| merge_of.block.clone()).collect();
            let results = match self.handler.try_restore_batch(&blocks).await {
                Ok(results) => results,
                // The transaction failed, so nothing of it committed: the
                // heads merge one by one below. A refusal to import is not
                // that: it stops the import, and every head after it would be
                // refused the same way.
                Err(MergeError::ImportRefused(permission)) => {
                    return Err(Failure {
                        place: first_place,
                        error: crate::Error::NotAuthorized { permission },
                    })
                }
                // The same check failing otherwise is not a refusal: it is
                // the node's own failure and stops the import as itself. It
                // is also not this transaction's failure, so retrying the
                // heads one by one would meet it again.
                Err(MergeError::ImportCheckFailed(error)) => {
                    return Err(Failure {
                        place: first_place,
                        error,
                    })
                }
                Err(_) => {
                    for merge_of in run {
                        self.merge_one(merge_of).await?;
                    }
                    return Ok(());
                }
            };
            let mut merged = Vec::with_capacity(blocks.len());
            let mut failed = None;
            for (merge_of, result) in run.iter().zip(results) {
                if is_deferred(&result) {
                    self.deferred.push(DeferredHead::of(merge_of));
                    continue;
                }
                match applied(&merge_of.block.cid, &merge_of.block.collection_id, result) {
                    Ok(()) => merged.push(merge_of.block.cid),
                    Err(error) => keep(
                        &mut failed,
                        Failure {
                            place: merge_of.place,
                            error,
                        },
                    ),
                }
            }
            let merged_heads = merged.clone();
            self.settle(merged, true).await.map_err(|error| Failure {
                place: first_place,
                error,
            })?;
            // The documents whose heads merged are the ones this backup
            // created: their mark is published now, before a relationship on
            // any of them is stored (`defra.backup.car.import`).
            for merge_of in run.iter() {
                if merge_of.created && merged_heads.contains(&merge_of.block.cid) {
                    self.publish_created(&merge_of.block.doc_id)
                        .map_err(|error| Failure {
                            place: merge_of.place,
                            error,
                        })?;
                }
            }
            return failed.map_or(Ok(()), Err);
        }
        for merge_of in run {
            self.merge_one(merge_of).await?;
        }
        Ok(())
    }

    /// Merges one head of this batch alone, in its own transaction. A head
    /// whose verdict is retryable defers here too rather than failing the
    /// import: merged alone it may still not judge, and it settles when the
    /// batch's documents are visible to it.
    async fn merge_one(&mut self, merge_of: &BatchMerge) -> std::result::Result<(), Failure> {
        let block = &merge_of.block;
        let owner = Owner {
            doc_id: block.doc_id.clone(),
            collection_id: block.collection_id.clone(),
            created: merge_of.created,
            held: None,
            place: merge_of.place,
        };
        if field_head(&block.block_data) {
            // A field's head is applied by its composite, which publishes the
            // document's created mark when it merges.
            return Ok(());
        }
        let metadata = BlockMetadata::restore(&owner.doc_id, &owner.collection_id, &self.creator);
        let outcome = self
            .handler
            .handle_block(&block.cid, &block.block_data, metadata)
            .await;
        if is_deferred(&outcome) {
            self.deferred.push(DeferredHead::of(merge_of));
            return Ok(());
        }
        let fail = |error: crate::Error| Failure {
            place: merge_of.place,
            error,
        };
        applied(&block.cid, &block.collection_id, outcome).map_err(fail)?;
        self.settle(vec![block.cid], !owner.doc_id.is_empty())
            .await
            .map_err(fail)?;
        if owner.created {
            self.publish_created(&owner.doc_id).map_err(fail)?;
        }
        Ok(())
    }

    /// Publishes the created mark of `doc_id`, if this run staged it: the
    /// mark is written with the next store write, and only for a document
    /// whose head merged (`defra.backup.car.import`).
    pub(super) fn publish_created(&mut self, doc_id: &str) -> crate::Result<()> {
        if !self.creating.remove(doc_id) {
            return Ok(());
        }
        let header = self
            .header
            .ok_or(BackupError::Archive(car::Error::NotABackup))?;
        self.marks.push(record::doc_mark(&header, doc_id));
        Ok(())
    }

    /// Merges the heads the batch deferred, one by one, now that its
    /// documents committed: a head that depended on one of them settles
    /// here, where it sees it. Called once the runs before it are done, so a
    /// failure earlier in file order still answers first.
    ///
    /// A head that defers again is tried again, in a further pass: the
    /// commits it waits for may be one this pass made. A head that still
    /// cannot judge after [`DEFER_PASSES`] passes cannot settle in this
    /// import, and the import fails with its verdict. Every deferred head is
    /// retried even when one fails, and the failure earliest in file order
    /// answers.
    async fn merge_deferred(&mut self) -> std::result::Result<(), Failure> {
        let mut failed = None;
        let mut waiting = std::mem::take(&mut self.deferred);
        for _ in 0..DEFER_PASSES {
            if waiting.is_empty() {
                break;
            }
            for head in std::mem::take(&mut waiting) {
                if let Err(failure) = self.merge_deferred_one(head).await {
                    keep(&mut failed, failure);
                }
            }
            waiting = std::mem::take(&mut self.deferred);
        }
        self.deferred = waiting;
        let leftover = self
            .deferred
            .iter()
            .min_by_key(|head| head.place)
            .map(|head| (head.cid, head.place));
        if let Some((cid, place)) = leftover {
            keep(
                &mut failed,
                Failure {
                    place,
                    error: BackupError::NotMerged(Box::new((
                        cid,
                        "the merge deferred again with the batch's documents visible".to_owned(),
                    )))
                    .into(),
                },
            );
        }
        failed.map_or(Ok(()), Err)
    }

    /// Merges one deferred head alone, reloading its block: the deferred
    /// heads keep their identity and not their payload, so the batch's byte
    /// bound holds for the memory it really holds (`defra.backup.car.import`).
    /// The import stored the block before it was judged, so it is there.
    async fn merge_deferred_one(&mut self, head: DeferredHead) -> std::result::Result<(), Failure> {
        let place = head.place;
        let fail = |error: crate::Error| Failure { place, error };
        let Some(bytes) = self
            .blockstore
            .get(&head.cid)
            .await
            .map_err(|error| fail(BackupError::from(error).into()))?
        else {
            return Err(fail(BackupError::MissingHead(head.cid).into()));
        };
        if field_head(&bytes) {
            return Ok(());
        }
        let metadata = BlockMetadata::restore(&head.doc_id, &head.collection_id, &head.creator);
        let outcome = self.handler.handle_block(&head.cid, &bytes, metadata).await;
        if is_deferred(&outcome) {
            self.deferred.push(head);
            return Ok(());
        }
        applied(&head.cid, &head.collection_id, outcome).map_err(fail)?;
        self.settle(vec![head.cid], !head.doc_id.is_empty())
            .await
            .map_err(fail)?;
        if head.created {
            self.publish_created(&head.doc_id).map_err(fail)?;
        }
        Ok(())
    }

    /// The heads of `span`, held for its batch's merges; a head the file has
    /// not held yet is awaited. A field's head is applied by the composite
    /// that links it, never on its own.
    ///
    /// `held_bytes` is the bytes of the batch's heads: a document record may
    /// name very many heads, so the batch ends once it holds [`BATCH_BYTES`],
    /// however few documents it counts
    /// (`defra.backup.car.import`).
    async fn heads(
        &mut self,
        place: u64,
        mut span: Span,
        merges: &mut Vec<BatchMerge>,
        held_bytes: &mut usize,
    ) -> std::result::Result<(), Failure> {
        let fail = |error: crate::Error| Failure { place, error };
        let mut held_genesis = None;
        let doc_id = match &span.genesis {
            Some(genesis) => {
                let doc_id = self.doc_id(genesis).await.map_err(fail)?;
                // The genesis mark just flushed may have been left for another
                // caller: this import cannot then claim the document or mark
                // its DocID, and merges it as a document the node already
                // holds.
                let header = self
                    .header
                    .ok_or(BackupError::Archive(car::Error::NotABackup))
                    .map_err(|error| fail(error.into()))?;
                if span.created
                    && !record::has_genesis_mark(&self.database, &header, genesis, &self.caller)
                        .await
                        .map_err(fail)?
                {
                    span.created = false;
                }
                // A document this import does not create may be one another
                // caller's import of the file or its chain did, cut off before
                // it marked the DocID: a relationship on it is forged, not one
                // on a document the node held
                // (`defra.backup.car.import.access_control`).
                if !span.created {
                    for marked_by in std::iter::once(&header).chain(&self.chain_headers) {
                        let mark = record::genesis_mark(marked_by, genesis);
                        if record::held_by_other(&self.database, &mark, &self.caller)
                            .await
                            .map_err(fail)?
                        {
                            self.foreign.insert(doc_id.clone());
                            break;
                        }
                    }
                }
                // One the node held, one another caller's run claimed, or
                // one an earlier run or file of the chain created: whether
                // the node still holds it is decided again in each merge of
                // it, so a purge that commits before then has the merge
                // create it (`defra.backup.car.import.populated`), closed
                // until its owner lands
                // (`defra.backup.car.import.access_control`). One this run
                // creates awaits its owner from the write before its merge.
                if !(span.created && span.fresh) {
                    let awaiting = self
                        .awaiting_owner(&doc_id, &span.collection_id, *genesis)
                        .map_err(fail)?;
                    self.merges.held(doc_id.clone(), *genesis, awaiting).await;
                    held_genesis = Some(*genesis);
                }
                doc_id
            }
            None => String::new(),
        };
        // Stage the document's created mark only once a head that can
        // publish it is queued or awaited: a record with no such head creates
        // nothing and leaves no entry behind. A document whose genesis the
        // node had not merged awaits its owner however its created mark
        // went: another caller's run that claimed it may never commit it,
        // and this run's merge then would.
        let staging = (span.created || span.fresh) && span.genesis.is_some();
        let mut staged = false;
        // Whether this head may share a transaction with the one before it:
        // the first head of a document does, the rest follow it, since two
        // heads of one document are judged and applied one after the other.
        let mut first_of_span = true;
        for head in std::mem::take(&mut span.heads) {
            let held = self
                .blockstore
                .get(&head)
                .await
                .map_err(|error| fail(BackupError::from(error).into()))?;
            let Some(bytes) = held else {
                if self.awaited.len() >= AWAITED {
                    return Err(fail(BackupError::TooManyAwaited(AWAITED).into()));
                }
                if self.awaited.contains_key(&head) {
                    continue;
                }
                if staging && !staged {
                    self.stage_created(
                        &doc_id,
                        &span.collection_id,
                        span.genesis,
                        span.created,
                        span.fresh,
                    )
                    .map_err(fail)?;
                    staged = true;
                }
                self.awaited.insert(
                    head,
                    Owner {
                        doc_id: doc_id.clone(),
                        collection_id: span.collection_id.clone(),
                        created: span.created,
                        held: held_genesis,
                        place,
                    },
                );
                continue;
            };
            if field_head(&bytes) {
                continue;
            }
            if staging && !staged {
                self.stage_created(
                    &doc_id,
                    &span.collection_id,
                    span.genesis,
                    span.created,
                    span.fresh,
                )
                .map_err(fail)?;
                staged = true;
            }
            // The byte bound is met before this head joins the batch, so no
            // batch of two or more heads grows past it: a head that would take
            // it over first merges the batch before it. The head count is not
            // bounded here: `end_span` bounds it between records, so one
            // record naming more than 65536 heads is split, if at all, only by
            // this byte bound.
            let held = bytes.len() + HELD_HEAD;
            if !merges.is_empty() && *held_bytes + held > self.batch_bytes() {
                #[cfg(test)]
                {
                    self.peak_held = self.peak_held.max(*held_bytes);
                    self.peak_merges = self.peak_merges.max(merges.len());
                }
                let drained = std::mem::take(merges);
                *held_bytes = 0;
                self.merge_runs(drained).await?;
            }
            *held_bytes += held;
            merges.push(BatchMerge {
                block: MergeBlock {
                    cid: head,
                    block_data: bytes,
                    doc_id: doc_id.clone(),
                    collection_id: span.collection_id.clone(),
                    creator: self.creator.clone(),
                    sender_peer: None,
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    verified_creator: None,
                },
                created: span.created,
                // Only a created document's single head shares: its merge
                // writes a document no other writer holds yet, so a shared
                // transaction of many such heads seldom conflicts. A held
                // document's merge rewrites state the node's own writes and
                // peers' merges touch while the import runs, and one conflict
                // undoes the whole shared transaction and merges every head
                // of it again alone. Both run the same handler with the same
                // checks, so this is speed, not what merges: a restore into a
                // node that holds none of the backup is the bulk case
                // sharing serves (`proofs/tla/BackupRestoreBatch.tla`).
                shared: span.created && span.genesis.is_some() && first_of_span,
                place,
            });
            first_of_span = false;
            // A record whose heads fill the batch by their bytes merges them
            // there, in file order, rather than holding them past the bound.
            // Taking all of them, not this span's, keeps the earlier
            // documents ahead of this one, as the file holds them. This is
            // also where a head that fills a batch alone is drained, since no
            // head can be split across two batches.
            #[cfg(test)]
            {
                self.peak_held = self.peak_held.max(*held_bytes);
            }
            if *held_bytes >= self.batch_bytes() {
                #[cfg(test)]
                {
                    self.peak_merges = self.peak_merges.max(merges.len());
                }
                let drained = std::mem::take(merges);
                *held_bytes = 0;
                self.merge_runs(drained).await?;
            }
        }
        Ok(())
    }

    /// Stages `doc_id`, whose first block is `genesis`, as a document this
    /// run merges a head of: when the run `created` it, its created mark is
    /// published once one of its heads merges; when the node had not merged
    /// its genesis as the record arrived (`fresh`) and its collection has a
    /// policy, it awaits its owner from before any head of it merges, unless
    /// the write that records that reads its genesis merged by then
    /// ([`super::super::awaited::write`]).
    fn stage_created(
        &mut self,
        doc_id: &str,
        collection_id: &str,
        genesis: Option<Cid>,
        created: bool,
        fresh: bool,
    ) -> crate::Result<()> {
        if created {
            self.creating.insert(doc_id.to_owned());
        }
        if let (true, Some(genesis)) = (fresh, genesis) {
            let awaiting = self.awaiting_owner(doc_id, collection_id, genesis)?;
            self.awaiting.extend(awaiting);
        }
        Ok(())
    }

    /// What records that the document `doc_id` awaits its owner, when local
    /// document access control judges it: its collection has a policy.
    pub(super) fn awaiting_owner(
        &self,
        doc_id: &str,
        collection_id: &str,
        genesis: Cid,
    ) -> crate::Result<Option<super::super::awaited::Awaiting>> {
        if !self.local_acp {
            return Ok(None);
        }
        let policy = self
            .database
            .find_collection_by_id(collection_id)?
            .and_then(|collection| collection.schema().policy.clone());
        Ok(policy.map(|policy| super::super::awaited::Awaiting {
            policy_id: policy.id,
            resource: policy.resource_name,
            object_id: doc_id.to_owned(),
            genesis: Some(genesis),
        }))
    }

    /// The ID of the document whose genesis is `genesis`. Whether this backup
    /// created it is staged when one of its heads is queued or awaited and
    /// published only once that head merges (`publish_created`): a head that
    /// does not merge creates nothing, and a mark saying otherwise is what a
    /// relationship restore reads as its evidence (`defra.backup.car.import`).
    async fn doc_id(&mut self, genesis: &Cid) -> crate::Result<String> {
        let Some(bytes) = self
            .blockstore
            .get(genesis)
            .await
            .map_err(BackupError::from)?
        else {
            return Err(BackupError::MissingHead(*genesis).into());
        };
        let block =
            Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(*genesis))?;
        self.handler
            .resolve_composite_doc_id(genesis, &block, 0)
            .await
    }
}
