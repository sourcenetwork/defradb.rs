//! A link between two nodes of one page with no transport: what a node
//! would send a peer, exported as the bytes the network carries, and taken
//! in on another node through the entry points its P2P receive path uses.

use cid::Cid;
use db::merge::carry::{CarriedBlock, CarriedDag};
use defra_core::merge::MergeOutcome;
use query::QueryExecutor;
use serde::{Deserialize, Serialize};
use serde_json::json;
use wasm_bindgen::prelude::*;

use super::acp_ops::db_error;
use super::DefraClient;
use crate::bindings::{from_js, to_js_object};
use crate::error::{Result, WasmError};

/// One block, as its CID names it.
#[derive(Serialize, Deserialize)]
struct CarriedBlockJs {
    cid: String,
    #[serde(with = "serde_bytes")]
    data: Vec<u8>,
}

/// A collection version's definition and the blocks it links to.
#[derive(Serialize, Deserialize)]
struct CarriedVersionJs {
    root: String,
    blocks: Vec<CarriedBlockJs>,
}

/// A document's heads and the blocks they link to.
#[derive(Serialize, Deserialize)]
struct CarriedDocumentJs {
    #[serde(rename = "docID")]
    doc_id: String,
    #[serde(rename = "collectionID")]
    collection_id: String,
    creator: String,
    heads: Vec<String>,
    blocks: Vec<CarriedBlockJs>,
}

#[wasm_bindgen]
impl DefraClient {
    /// The heads of the node's log of `policyId`.
    #[wasm_bindgen(js_name = policyLogHeads)]
    pub async fn policy_log_heads(&self, policy_id: &str) -> Result<Vec<String>> {
        let heads = self
            .ensure_open()?
            .policy_log_heads(policy_id)
            .await
            .map_err(db_error)?;
        Ok(heads.iter().map(ToString::to_string).collect())
    }

    /// What the node sends, in a policy exchange, a peer whose log has
    /// `knownHeads`: the encoded bundle, or `undefined` when the node holds
    /// no revision of the policy.
    #[wasm_bindgen(js_name = exportPolicyBundle)]
    pub async fn export_policy_bundle(
        &self,
        policy_id: &str,
        known_heads: Option<Vec<String>>,
    ) -> Result<Option<Vec<u8>>> {
        let db = self.ensure_open()?;
        let known = cids(known_heads.unwrap_or_default())?;
        let Some(bundle) = db
            .policy_bundle(policy_id, &known)
            .await
            .map_err(db_error)?
        else {
            return Ok(None);
        };
        Ok(Some(bundle.encode().map_err(db_error)?))
    }

    /// Take in a bundle another node exported, as from a peer.
    #[wasm_bindgen(js_name = importPolicyBundle)]
    pub async fn import_policy_bundle(&self, bundle: Vec<u8>) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let bundle = db::access::exchange::PolicyBundle::decode(&bundle).map_err(db_error)?;
        db.check_exchanged_policy(&bundle.policy_id)
            .map_err(db_error)?;
        let received = self
            .merge()?
            .take_in_policy_bundle(bundle)
            .await
            .map_err(db_error)?;
        self.persist_impl().await?;
        let names = |cids: &[Cid]| cids.iter().map(ToString::to_string).collect::<Vec<_>>();
        to_js_object(&json!({
            "PolicyArrived": received.policy_arrived,
            "RevisionsStored": names(&received.revisions_stored),
            "VersionsStored": names(&received.versions_stored),
            "Waiting": names(&received.waiting),
            "OperationsStored": names(&received.operations_stored),
            "Created": received.created,
            "Rejected": received
                .rejected
                .iter()
                .map(|(cid, reason)| json!({ "CID": cid, "Reason": reason }))
                .collect::<Vec<_>>(),
        }))
    }

    /// The collection version `versionId` and the blocks it links to:
    /// `{root, blocks: [{cid, data}]}`.
    #[wasm_bindgen(js_name = exportCollectionVersion)]
    pub async fn export_collection_version(&self, version_id: &str) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let root = cid(version_id)?;
        let dag = db.definition_dag(root).await.map_err(link_error)?;
        to_js_object(&CarriedVersionJs {
            root: root.to_string(),
            blocks: blocks_js(dag.blocks),
        })
    }

    /// Take in a collection version another node exported, as one synced
    /// from a peer. Make it active with `setActiveCollectionVersion`.
    #[wasm_bindgen(js_name = importCollectionVersion)]
    pub async fn import_collection_version(&self, carried: JsValue) -> Result<()> {
        self.ensure_open()?;
        let carried: CarriedVersionJs = from_js(carried)?;
        let dag = CarriedDag {
            roots: vec![cid(&carried.root)?],
            blocks: blocks(carried.blocks)?,
        };
        self.merge()?
            .receive_definition_dag(&dag)
            .await
            .map_err(link_error)?;
        self.persist_impl().await
    }

    /// `[{docID, heads}]` for every document of `collection` the node holds.
    #[wasm_bindgen(js_name = documentHeads)]
    pub async fn document_heads(&self, collection: &str) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let mut doc_ids = db.held_document_ids(collection).await.map_err(db_error)?;
        doc_ids.extend(self.created_in(collection).await?);
        doc_ids.sort();
        doc_ids.dedup();
        let mut documents = Vec::new();
        for doc_id in doc_ids {
            let heads = db::merge::load_document_head_blocks(db, &doc_id)
                .await
                .map_err(db_error)?;
            if heads.is_empty() {
                continue;
            }
            let heads: Vec<String> = heads.iter().map(|(cid, _)| cid.to_string()).collect();
            documents.push(json!({ "docID": doc_id, "heads": heads }));
        }
        to_js_object(&documents)
    }

    /// What block sync would fetch of `docId` for the peer whose DID is
    /// `peer`: `{docID, collectionID, creator, heads, blocks}`. Refused when
    /// this node would not serve the document to that peer.
    #[wasm_bindgen(js_name = exportDocument)]
    pub async fn export_document(
        &self,
        collection: &str,
        doc_id: &str,
        peer: &str,
    ) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let collection = db
            .get_collection(collection)
            .map_err(db_error)?
            .ok_or_else(|| {
                WasmError::InvalidArgument(format!("collection '{collection}' not found"))
            })?;
        let policy = db
            .effective_policy_for_version(collection.schema())
            .map_err(db_error)?;
        let mut creator = String::new();
        if let Some(policy) = policy.as_ref() {
            if !self
                .may_serve(policy, collection.schema(), doc_id, peer)
                .await
            {
                return Err(WasmError::Refused(format!(
                    "document {doc_id} is not served to {peer}: it does not hold share on it here"
                )));
            }
            creator = self
                .document_acp
                .get_doc_owner(&policy.id, &policy.resource_name, doc_id)
                .await
                .ok()
                .flatten()
                .map(|did| did.to_string())
                .unwrap_or_default();
        }
        let dag = db.document_dag(doc_id).await.map_err(link_error)?;
        to_js_object(&CarriedDocumentJs {
            doc_id: doc_id.to_owned(),
            collection_id: collection.collection_id().to_owned(),
            creator,
            heads: dag.roots.iter().map(ToString::to_string).collect(),
            blocks: blocks_js(dag.blocks),
        })
    }

    /// Take in a document another node exported, as a replicator's push
    /// from `fromPeer`: `[{cid, outcome, reason?}]` per composite.
    #[wasm_bindgen(js_name = importDocument)]
    pub async fn import_document(
        &self,
        carried: JsValue,
        from_peer: Option<String>,
    ) -> Result<JsValue> {
        self.ensure_open()?;
        let carried: CarriedDocumentJs = from_js(carried)?;
        let dag = CarriedDag {
            roots: cids(carried.heads)?,
            blocks: blocks(carried.blocks)?,
        };
        let merges = self
            .merge()?
            .receive_document_dag(
                &dag,
                &carried.doc_id,
                &carried.collection_id,
                &carried.creator,
                from_peer.as_deref(),
            )
            .await
            .map_err(link_error)?;
        self.persist_impl().await?;
        let outcomes: Vec<_> = merges
            .iter()
            .map(|merge| {
                let (outcome, reason) = match &merge.outcome {
                    MergeOutcome::Merged => ("merged", None),
                    MergeOutcome::Skipped { reason, .. } => ("skipped", Some(reason.as_str())),
                    MergeOutcome::Rejected { reason, .. } => ("rejected", Some(reason.as_str())),
                    _ => ("skipped", None),
                };
                json!({ "cid": merge.cid.to_string(), "outcome": outcome, "reason": reason })
            })
            .collect();
        to_js_object(&outcomes)
    }
}

impl DefraClient {
    pub(super) fn merge(&self) -> Result<&std::sync::Arc<super::node::Merge>> {
        self.merge.as_ref().ok_or(WasmError::NotInitialized)
    }

    /// The documents of `collection` whose create the node holds in its
    /// policy's log, counted or not.
    async fn created_in(&self, collection: &str) -> Result<Vec<String>> {
        let db = self.ensure_open()?;
        let Some(collection) = db.get_collection(collection).map_err(db_error)? else {
            return Ok(Vec::new());
        };
        let Some(policy) = collection.schema().policy.as_ref() else {
            return Ok(Vec::new());
        };
        let operations = self
            .runner()?
            .relationship_operations_as(&self.acting_context(), &policy.id)
            .await
            .map_err(|source| WasmError::AcpOperation(Box::new(source)))?;
        Ok(operations
            .iter()
            .filter_map(|operation| operation.action.get("Create"))
            .filter(|create| create["Collection"] == collection.collection_id())
            .filter_map(|create| create["Object"].as_str().map(str::to_owned))
            .collect())
    }

    /// Whether this node serves `doc_id` to `peer`, as its block read gate
    /// decides for a peer that asks for the document's blocks: whether the
    /// peer holds `share` on it in the policy's log.
    async fn may_serve(
        &self,
        policy: &schema::PolicyDescription,
        collection: &schema::CollectionVersion,
        doc_id: &str,
        peer: &str,
    ) -> bool {
        let Ok(peer) = identity::Did::new(peer) else {
            return false;
        };
        if let Ok(db) = self.ensure_open() {
            if db.relationships_logged() {
                return db
                    .may_share(&policy.id, doc_id, Some(peer.as_str()))
                    .await
                    .unwrap_or(false);
            }
        }
        let peer = acp::Identity::Authenticated(peer);
        let checker = acp::read_access::DirectChecker {
            acp: self.document_acp.as_ref(),
            identity: &peer,
        };
        acp::read_access::check_doc_read_access(
            &checker,
            &policy.id,
            &policy.resource_name,
            &collection.collection_id,
            collection.is_branchable,
            doc_id,
        )
        .await
        .unwrap_or(false)
    }
}

fn link_error(source: db::merge::carry::CarryError) -> WasmError {
    WasmError::Link(Box::new(source))
}

fn cid(value: &str) -> Result<Cid> {
    Cid::try_from(value).map_err(|error| WasmError::InvalidArgument(format!("{value}: {error}")))
}

fn cids(values: Vec<String>) -> Result<Vec<Cid>> {
    values.iter().map(|value| cid(value)).collect()
}

fn blocks(carried: Vec<CarriedBlockJs>) -> Result<Vec<CarriedBlock>> {
    carried
        .into_iter()
        .map(|block| {
            Ok(CarriedBlock {
                cid: cid(&block.cid)?,
                data: block.data,
            })
        })
        .collect()
}

fn blocks_js(blocks: Vec<CarriedBlock>) -> Vec<CarriedBlockJs> {
    blocks
        .into_iter()
        .map(|block| CarriedBlockJs {
            cid: block.cid.to_string(),
            data: block.data,
        })
        .collect()
}
