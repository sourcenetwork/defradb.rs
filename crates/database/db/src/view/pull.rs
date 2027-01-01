//! The database's side of a view pull (`defra.view.sync.pull`): the reads a
//! responder answers from, and the requester's local tree, comparisons and
//! admission. Each call is one snapshot read or one transaction; the walk,
//! the messages and every wait on a peer stay at the network edge, which
//! calls these on a database worker.

use std::sync::Arc;

use cid::Cid;
use defra_core::view_block::{GroupHeader, GroupShape};
use prolly::{Hash, MemStore, Tree};
use schema::CollectionVersion;
use views::grouping::{view_scope, ViewScope};
use views::role::{view_role, ViewRole};
use views::sync::{Admitted, OtherBlock, PullAnswer, PullTarget, ReceivedVersion};

use crate::database::DB;
use crate::error::{Error, Result};

/// The view a pull names, as this node holds it.
#[derive(Clone, Debug)]
pub struct PulledView {
    /// The view's short ID, which its keys are under.
    pub view: u32,
    /// The view's collection ID, which peers name it by.
    pub collection_id: String,
    /// The definition the node serves, if it serves one.
    pub serving: Option<String>,
    /// The definition the node is building, if it builds one.
    pub building: Option<String>,
    /// The kind and key form every group of the active definition has.
    pub shape: GroupShape,
    /// This node maintains the view, and so takes none of its versions from
    /// other nodes yet (`defra.view.sync.admission.maintained_refusal`).
    pub maintained_here: bool,
}

/// The local side of one answer: where it goes, and the tree it is compared
/// with, from a snapshot of the compared generation.
pub struct LocalTree {
    /// Where the answer goes.
    pub target: PullTarget,
    /// The compared generation's tree, without its nodes when its root is the
    /// peer's.
    pub tree: Tree,
    /// Its nodes.
    pub nodes: MemStore,
}

/// What one page of a pull reads: an entry per node and per block asked for,
/// in order, `None` for one that is not served.
#[derive(Clone, Debug, Default)]
pub struct ViewPullPage {
    /// The encodings of the tree nodes.
    pub nodes: Vec<Option<Vec<u8>>>,
    /// The bytes of the view blocks; fewer than were asked for once they
    /// reach the page's limit.
    pub blocks: Vec<Option<Vec<u8>>>,
}

impl DB {
    /// The view named `name`, if `name` names a view this node holds, with
    /// the definitions its generation record names, from a snapshot read.
    pub async fn view_to_pull(&self, name: &str) -> Result<Option<PulledView>> {
        let Some(collection) = self.get_collection(name)? else {
            return Ok(None);
        };
        let version = collection.schema().clone();
        if version.query.is_none() {
            return Ok(None);
        }
        let shape = self.group_shape(&version).await?;
        let txn = self.new_txn(true).await?;
        let read = async {
            let headstore = txn.headstore()?;
            let record = views::generation::read_record(&headstore, version.root_id).await?;
            let role_now = if record.serving.is_none() && record.building.is_none() {
                view_role(&version, &self.held_collections(&txn).await?)?
            } else {
                ViewRole::Maintains
            };
            Ok::<_, Error>((record, role_now))
        }
        .await;
        let _ = txn.discard();
        let (record, role_now) = read?;
        let maintained_here = views::sync::maintained_here(&record, role_now);
        Ok(Some(PulledView {
            view: version.root_id,
            collection_id: version.collection_id.clone(),
            serving: record.serving.map(|generation| generation.version_id),
            building: record.building.map(|generation| generation.version_id),
            shape,
            maintained_here,
        }))
    }

    /// The answer to a peer's pull of the view whose collection ID is
    /// `collection_id`, with the view's short ID, from snapshot reads: `None`
    /// when this node holds no such view or serves no definition of it, and
    /// when the view is not eligible here in the generation it serves, so it
    /// answers that it serves none (`defra.view.sync.eligibility.ineligible`,
    /// `defra.view.sync.eligibility.scope_refusal`).
    pub async fn view_pull_answer(&self, collection_id: &str) -> Result<Option<(u32, PullAnswer)>> {
        let Some(collection) = self.find_collection_by_id(collection_id)? else {
            return Ok(None);
        };
        if collection.schema().query.is_none() {
            return Ok(None);
        }
        let view = collection.schema().root_id;
        let txn = self.new_txn(true).await?;
        let result = async {
            let Some(answer) = views::sync::pull_answer(&txn.headstore()?, view).await? else {
                return Ok(None);
            };
            let refusal = self
                .view_send_refusal_in(&txn, collection_id, &answer.definition.to_string())
                .await?;
            if let Some(refusal) = refusal {
                tracing::debug!(collection_id, %refusal, "a pull of an ineligible view is answered with no definition");
                return Ok(None);
            }
            Ok(Some((view, answer)))
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// The kind and key form every group of the active definition of the view
    /// whose collection ID is `collection_id` has; `None` when this node holds
    /// no such view.
    pub async fn view_group_shape(&self, collection_id: &str) -> Result<Option<GroupShape>> {
        let Some(collection) = self.find_collection_by_id(collection_id)? else {
            return Ok(None);
        };
        let version = collection.schema().clone();
        if version.query.is_none() {
            return Ok(None);
        }
        self.group_shape(&version).await.map(Some)
    }

    /// What one page of a pull of `definition` of the view `collection_id`
    /// sends: the encodings of the kept view-level tree nodes `hashes` names,
    /// and the bytes of each of `cids` that is a view block of the
    /// definition. Each kind is read up to `limit` bytes and one more, and up
    /// to the first that is not here, so either may be shorter than asked
    /// (`defra.view.sync.pull.request_cost`).
    /// `None` when the view is no longer eligible here in that generation, by
    /// the snapshot the page is read from, so a policy that commits while a
    /// pull runs sends none of the pages after it
    /// (`defra.view.sync.eligibility.becomes_ineligible`,
    /// `proofs/tla/ViewSendCheck.tla`).
    pub async fn view_pull_page(
        &self,
        collection_id: &str,
        definition: Cid,
        hashes: Vec<Hash>,
        cids: Vec<Cid>,
        limit: usize,
    ) -> Result<Option<ViewPullPage>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            let refusal = self
                .view_send_refusal_in(&txn, collection_id, &definition.to_string())
                .await?;
            if let Some(refusal) = refusal {
                tracing::debug!(collection_id, %refusal, "an open pull of a view that became ineligible is ended");
                return Ok(None);
            }
            let headstore = txn.headstore()?;
            let mut nodes = Vec::with_capacity(hashes.len());
            let mut read = 0;
            for hash in &hashes {
                if read >= limit {
                    break;
                }
                let node = views::tree::read_node(&headstore, hash).await?;
                let Some(bytes) = &node else {
                    break;
                };
                read += bytes.len();
                nodes.push(node);
            }
            let blocks = if cids.is_empty() {
                Vec::new()
            } else {
                let blockstore = headstore.sibling(storage::namespace::Namespace::Blockstore);
                views::sync::served_blocks(&blockstore, &definition, &cids, limit, OtherBlock::Ends).await?
            };
            Ok(Some(ViewPullPage { nodes, blocks }))
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// The bytes of each of `cids` that is a view block of `definition`, in
    /// order; `None` for any other block. Stops once it has read `limit`
    /// bytes, so the answer may be shorter than `cids`
    /// ([`views::sync::served_blocks`]).
    pub async fn view_blocks(
        &self,
        definition: Cid,
        cids: Vec<Cid>,
        limit: usize,
    ) -> Result<Vec<Option<Vec<u8>>>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            let headstore = txn.headstore()?;
            let blockstore = headstore.sibling(storage::namespace::Namespace::Blockstore);
            Ok(views::sync::served_blocks(
                &blockstore,
                &definition,
                &cids,
                limit,
                OtherBlock::Skipped,
            )
            .await?)
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// Where an answer for `definition` of the view `view` goes on this node,
    /// and the tree the peer's, whose root is `remote`, is compared with; `None` when the node neither serves
    /// nor builds that definition, or the view is not eligible in that
    /// definition's generation (`DB::view_take_refusal_in`), so the answer
    /// pulls nothing.
    pub async fn view_pull_local(
        &self,
        view: u32,
        definition: String,
        remote: Option<prolly::Hash>,
    ) -> Result<Option<LocalTree>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            if let Some(refusal) = self.view_take_refusal_in(&txn, view, &definition).await? {
                tracing::debug!(view, %refusal, "a pull into an ineligible generation takes nothing");
                return Ok(None);
            }
            let headstore = txn.headstore()?;
            let Some(target) = views::sync::pull_target(&headstore, view, &definition).await?
            else {
                return Ok(None);
            };
            let datastore = txn.datastore()?;
            let (nodes, tree) =
                views::tree::compared_tree(&headstore, &datastore, view, target.compare, remote)
                    .await?;
            Ok(Some(LocalTree {
                target,
                tree,
                nodes,
            }))
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// The headers this node lacks to compare `versions` with their groups'
    /// heads, given those fetched so far.
    pub async fn view_missing_ancestors(
        &self,
        view: u32,
        definition: String,
        versions: Arc<Vec<(Cid, GroupHeader)>>,
        fetched: Arc<Vec<(Cid, GroupHeader)>>,
    ) -> Result<Vec<Cid>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            Ok(views::sync::missing_ancestors(
                &txn.headstore()?,
                view,
                &definition,
                &versions,
                &fetched,
            )
            .await?)
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// Admits `versions` of `definition` of the view `view` in one
    /// transaction, with `ancestors` the headers fetched to compare them. The
    /// view's eligibility is read in it (`DB::view_take_refusal_in`), so a
    /// policy or a scope that commits while the pull runs admits none of the
    /// versions after it: [`Admitted::NoGeneration`]
    /// (`defra.view.sync.eligibility.becomes_ineligible`,
    /// `proofs/tla/ViewPageCheck.tla`).
    pub async fn admit_view_versions(
        self: &Arc<Self>,
        view: u32,
        definition: String,
        versions: Arc<Vec<ReceivedVersion>>,
        ancestors: Arc<Vec<(Cid, Vec<u8>)>>,
    ) -> Result<Vec<Admitted>> {
        let definition = Arc::new(definition);
        let db = Arc::clone(self);
        self.transact_db_with_txn(move |txn| {
            let db = db.clone();
            let (definition, versions, ancestors) =
                (definition.clone(), versions.clone(), ancestors.clone());
            Box::pin(async move {
                if let Some(refusal) = db.view_take_refusal_in(txn, view, &definition).await? {
                    tracing::debug!(view, %refusal, "a page of an ineligible view is not admitted");
                    return Ok(vec![Admitted::NoGeneration; versions.len()]);
                }
                Ok::<_, Error>(
                    Box::pin(views::sync::admit_versions(
                        &txn.headstore()?,
                        &txn.datastore()?,
                        view,
                        &definition,
                        &versions,
                        &ancestors,
                    ))
                    .await?,
                )
            })
        })
        .await
    }

    /// The group shape of `version`'s definition, from its query and lens.
    pub(super) async fn group_shape(&self, version: &CollectionVersion) -> Result<GroupShape> {
        Ok(
            match view_scope(version, self.lens_store().as_ref()).await? {
                ViewScope::Source => GroupShape::Source,
                ViewScope::Root => GroupShape::Root,
                ViewScope::Host => GroupShape::Host,
                ViewScope::HostTuple { hosts } => GroupShape::HostTuple { hosts },
                ViewScope::GroupBy => GroupShape::GroupBy,
                ViewScope::LensFn => GroupShape::LensFn,
                ViewScope::All => {
                    GroupShape::Collection(Cid::try_from(version.collection_id.as_str()).map_err(
                        |_| views::Error::ViewDefinitionCid(version.collection_id.clone()),
                    )?)
                }
            },
        )
    }
}
