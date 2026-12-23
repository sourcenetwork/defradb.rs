//! Judging documents again after the log changes, as owed work.
//!
//! The transaction that stores a revocation or a bump notes, for every
//! document of the policy the node holds blocks of, that it must be judged
//! again: a blind append to its collection's log. One that stores a grant or
//! a create notes it for the documents whose standing that operation can
//! change. A page of that log is
//! judged later, each document in turn: its verdicts rewritten and, when the
//! blocks that count changed, its state rebuilt. Until then the node serves
//! the document's previous state. Each collection with a policy is a target.

use std::sync::Arc;

use datastore::{BasicTxn, NamespaceView};
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::RapidHashSet;
use storage::corekv::Store;
use storage::keys::document_judgement_log;

use super::error::{DocumentError, Result};
use super::judge::{documents, judge_document};
use super::rebuild::{rebuild, Rebuilt, Views};
use super::release::{release_on_commit, Release};
use crate::access::relationships::Stores;
use crate::collection::loader::load_collection_from_systemstore;
use crate::database::DB;
use crate::owed::{
    drain_all, first_page, owe, waiting, Asks, Drive, Driven, Kind, Page, PageSize, Planned,
    Requests, Target, Worked,
};

/// The name document judgement targets carry.
pub const KIND: &str = "document_judgement";

fn target(collection_short_id: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id,
        id: 0,
    }
}

/// Note, in the transaction of `systemstore`, that every document of
/// `policy_id` must be judged again, asking for a drain once it commits.
pub(crate) async fn owe_judgements(
    systemstore: &NamespaceView,
    policy_id: &str,
    requests: Option<&Requests>,
) -> Result<()> {
    let stores = Stores::of(systemstore);
    let owed = documents(&stores, policy_id).await?;
    let datastore = systemstore.sibling(storage::namespace::Namespace::Datastore);
    let asks = requests.map(|requests| {
        Asks::new(
            requests.clone(),
            owed.iter().map(|(collection, _)| target(*collection)),
        )
    });
    for (collection, doc) in owed {
        owe(
            &datastore,
            &document_judgement_log(collection),
            target(collection),
            doc,
            asks.as_ref(),
        )
        .await
        .map_err(crate::Error::from)?;
    }
    Ok(())
}

/// Note that the document `doc_id` of `policy_id` must be judged again, when
/// the node holds blocks of it: its create arrived, which a first block
/// waits for.
pub(crate) async fn owe_judgement(
    systemstore: &NamespaceView,
    policy_id: &str,
    doc_id: &str,
    requests: Option<&Requests>,
) -> Result<()> {
    let Some(home) = systemstore
        .get_parts(&super::keys::home(policy_id, doc_id), &[])
        .await
        .map_err(crate::Error::from)?
    else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&home).into_owned();
    let Some((collection, doc)) = text
        .split_once(':')
        .and_then(|(c, d)| Some((c.parse::<u32>().ok()?, d.parse::<u64>().ok()?)))
    else {
        return Ok(());
    };
    let datastore = systemstore.sibling(storage::namespace::Namespace::Datastore);
    let asks = requests.map(|requests| Asks::new(requests.clone(), [target(collection)]));
    owe(
        &datastore,
        &document_judgement_log(collection),
        target(collection),
        doc,
        asks.as_ref(),
    )
    .await
    .map_err(crate::Error::from)?;
    Ok(())
}

/// Ask the drain to visit every collection with a policy now.
pub(crate) fn ask_all<S>(db: &DB<S>)
where
    S: Store,
{
    let Ok(names) = db.list_collections() else {
        return;
    };
    for name in names {
        if let Ok(Some(collection)) = db.get_collection(&name) {
            if collection.schema().policy.is_some() {
                db.owed
                    .requests
                    .request(target(collection.resolved_root_id()));
            }
        }
    }
}

pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(DocumentJudgement)))
}

pub(crate) struct DocumentJudgement;

pub(crate) struct Plan {
    name: String,
    short_id: u32,
    positions: Vec<u64>,
    docs: Vec<u64>,
    skip: RapidHashSet<u64>,
    requests: Requests,
    /// The searchable-encryption key, to regenerate a rebuilt document's
    /// artifacts.
    se_key: Option<zeroize::Zeroizing<Vec<u8>>>,
    /// Where a document whose state a verdict changed is announced, as an
    /// ordinary update, once the judgement commits.
    bus: Option<std::sync::Arc<dyn events::Bus>>,
    /// Where a judgement that releases what waits on a document reports it.
    release: Option<Release>,
    /// The documents whose offer to the replicators did not go out: judged,
    /// and owed again.
    unoffered: RapidHashSet<u64>,
}

impl<S> Kind<S> for DocumentJudgement
where
    S: Store + 'static,
{
    type Plan = Plan;
    type Error = DocumentError;

    fn name(&self) -> &'static str {
        KIND
    }

    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        let mut targets = Vec::new();
        for name in db.list_collections()? {
            let Some(collection) = db.get_collection(&name)? else {
                continue;
            };
            if collection.schema().policy.is_some() {
                targets.push((name, target(collection.resolved_root_id())));
            }
        }
        Ok(targets)
    }

    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Plan, DocumentError>> {
        let snapshot = db.new_txn(true).await?;
        let entries = async {
            let datastore = snapshot.datastore()?;
            first_page(
                &datastore,
                &document_judgement_log(target.collection_short_id),
                page.size.entries(),
            )
            .await
            .map_err(|e| crate::Error::Other(e.to_string()))
        }
        .await;
        let _ = snapshot.discard();
        let entries = entries?;
        if entries.is_empty() {
            return Ok(Planned::Nothing);
        }
        let mut positions: Vec<u64> = entries.iter().map(|(at, _)| *at).collect();
        positions.sort_unstable();
        let mut docs: Vec<u64> = entries.into_iter().map(|(_, doc)| doc).collect();
        docs.sort_unstable();
        docs.dedup();
        Ok(Planned::Apply(Plan {
            name: label.to_owned(),
            short_id: target.collection_short_id,
            positions,
            docs,
            skip: page.skip.clone(),
            requests: db.owed.requests.clone(),
            se_key: db.se_key().map(|key| zeroize::Zeroizing::new(key.to_vec())),
            bus: db.event_bus().cloned(),
            release: db.local_commit_release().cloned(),
            unoffered: RapidHashSet::default(),
        }))
    }

    /// Offers each document of the page again to its replicators, before the
    /// judgement that owes it counts as done (`defra.acp.exchange.reoffer`).
    async fn prepare(&self, db: &DB<S>, mut plan: Plan) -> Result<Plan> {
        let docs: Vec<u64> = plan
            .docs
            .iter()
            .copied()
            .filter(|doc| !plan.skip.contains(doc))
            .collect();
        plan.unoffered = super::offer::offer_again(db, &plan.name, &docs)
            .await
            .into_iter()
            .collect();
        Ok(plan)
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        plan: &'t Plan,
    ) -> MaybeBoxFuture<'t, Result<Worked<DocumentError>>> {
        Box::pin(async move { apply(txn, plan).await })
    }

    fn failed(&self, _label: &str, _target: Target, source: DocumentError) -> DocumentError {
        source
    }
}

async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<DocumentError>> {
    let datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let log = document_judgement_log(plan.short_id);
    let mut worked = Worked::default();
    let collection = load_collection_from_systemstore(&systemstore, &plan.name).await?;
    let policy = collection
        .as_ref()
        .and_then(|collection| collection.schema().policy.clone());
    let mut carry = Vec::new();
    let mut budget = workers::Budget::new(16);
    if let (Some(collection), Some(policy)) = (collection, policy) {
        let stores = Stores::of(&systemstore);
        for &doc in &plan.docs {
            budget.spend(1).await;
            if plan.skip.contains(&doc) {
                carry.push(doc);
                continue;
            }
            let Some(doc_id) = crate::docid::map::get_doc_id(&systemstore, doc).await? else {
                worked.moved.push(doc);
                continue;
            };
            let judged = judge_document(&stores, &policy.id, &doc_id).await?;
            super::apart::align(&stores, &policy.id, &doc_id, doc, &judged).await?;
            release_on_commit(&systemstore, plan.release.as_ref(), &judged, &doc_id).await?;
            if judged.changed() || super::rebuild::waiting(&systemstore, &doc_id).await? {
                let outcome = rebuild(
                    &Views::of(&systemstore),
                    Some(&plan.requests),
                    &collection,
                    &doc_id,
                    doc,
                    &judged.before,
                    &judged.after,
                    judged.judgement.exists,
                    plan.se_key.as_deref().map(Vec::as_slice),
                )
                .await?;
                // Owed again until the key is local; the sweep retries it.
                if let Rebuilt::KeyWait(_) = outcome {
                    carry.push(doc);
                    continue;
                }
                announce(
                    txn,
                    plan,
                    collection.collection_id(),
                    &doc_id,
                    &judged.after,
                )
                .await?;
            }
            if plan.unoffered.contains(&doc) {
                carry.push(doc);
                continue;
            }
            worked.moved.push(doc);
        }
    } else {
        worked.moved.extend(plan.docs.iter().copied());
    }
    worked.carried = !carry.is_empty();
    for doc in carry {
        datastore
            .append(&log, &doc.to_be_bytes(), None)
            .await
            .map_err(crate::Error::from)?;
    }
    for run in runs(&plan.positions) {
        datastore
            .truncate_log(&log, run)
            .await
            .map_err(crate::Error::from)?;
    }
    worked.progressed = !worked.moved.is_empty();
    worked.full = plan.positions.len() >= PageSize::default().entries();
    Ok(worked)
}

/// Publish, once the judgement commits, an ordinary update of `doc_id`
/// naming the newest block that counts, as a new block would be announced.
async fn announce(
    txn: &BasicTxn,
    plan: &Plan,
    collection_id: &str,
    doc_id: &str,
    valid: &std::collections::BTreeSet<cid::Cid>,
) -> Result<()> {
    let (Some(bus), Some(head)) = (plan.bus.clone(), valid.iter().next_back().copied()) else {
        return Ok(());
    };
    let Some(block) = txn
        .blockstore()
        .get(&head.to_bytes())
        .await
        .map_err(crate::Error::from)?
    else {
        return Ok(());
    };
    let update = events::Update::new(
        doc_id.to_owned(),
        head,
        collection_id.to_owned(),
        block.to_vec(),
        false,
        false,
    );
    txn.on_commit_shared(storage::corekv::OnCommit::Ordered(Box::new(move || {
        bus.publish(events::Message::update(update))
    })))
    .map_err(crate::Error::from)?;
    Ok(())
}

fn runs(positions: &[u64]) -> Vec<std::ops::RangeInclusive<u64>> {
    let mut runs: Vec<std::ops::RangeInclusive<u64>> = Vec::new();
    for &position in positions {
        match runs.last_mut() {
            Some(run) if *run.end() + 1 == position => *run = *run.start()..=position,
            _ => runs.push(position..=position),
        }
    }
    runs
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Judge again every document owed a judgement, until nothing is owed
    /// but what fails.
    pub async fn drain_document_judgements(&self) -> Result<()> {
        drain_all(self, Arc::new(DocumentJudgement)).await
    }

    /// How many documents of the collection named `collection` are owed a
    /// judgement now.
    pub async fn documents_owed_judgement(&self, collection: &str) -> Result<usize> {
        let Some(collection) = self.get_collection(collection)? else {
            return Ok(0);
        };
        let snapshot = self.new_txn(true).await?;
        let owed = async {
            let datastore = snapshot.datastore()?;
            waiting(
                &datastore,
                &document_judgement_log(collection.resolved_root_id()),
            )
            .await
            .map_err(|e| crate::Error::Other(e.to_string()))
        }
        .await;
        let _ = snapshot.discard();
        Ok(owed?.len())
    }
}
