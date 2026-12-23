//! Block-to-document conversion, with the nested commits a query reads.

use rapidhash::{HashMapExt, RapidHashMap};

use base64::Engine;
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, Signature};
use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use document::CommitRow;
use serde_json::{json, Value as JsonValue};

use crate::error::{Error, Result};
use crate::txn::DbTxn;

use super::{CommitShape, CommitsFetcher};

impl CommitsFetcher {
    /// Load a block from blockstore by CID
    pub(super) async fn load_block(&self, txn: &DbTxn, cid: &Cid) -> Result<Block> {
        let blockstore = txn.blockstore()?;

        let key = cid.to_bytes();
        let data = blockstore
            .get(&key)
            .await
            .map_err(Error::from)?
            .ok_or_else(|| {
                Error::Serialization("cid either does not exist or belong to document".to_string())
            })?;

        let block = Block::from_dag_cbor(&data)
            .map_err(|e| Error::Serialization(format!("Failed to decode block: {}", e)))?;
        tracing::debug!(
            cid = %cid,
            data_len = data.len(),
            signature = ?block.signature,
            "Loaded block from blockstore"
        );
        Ok(block)
    }

    /// Load a signature block from blockstore by CID
    pub(super) async fn load_signature_block(&self, txn: &DbTxn, cid: &Cid) -> Result<Signature> {
        let blockstore = txn.blockstore()?;

        let key = cid.to_bytes();
        let data = blockstore
            .get(&key)
            .await
            .map_err(Error::from)?
            .ok_or_else(|| Error::Serialization("signature block not found".to_string()))?;

        Signature::from_dag_cbor(&data)
            .map_err(|e| Error::Serialization(format!("Failed to decode signature block: {}", e)))
    }

    /// A block's commit documents, keeping only those for `field_filter` when
    /// one is given, each carrying what `shape` reads below it. Every nested
    /// block and every signature block loaded spends one unit of `budget`.
    ///
    /// An Immutable block is one commit per field it carries, each with that
    /// field's value: readers of a field's commits see it as the LWW block it
    /// replaces.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn block_to_commit_docs(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
        doc_id: Option<&str>,
        field_filter: Option<&str>,
        shape: &CommitShape,
        budget: &mut workers::Budget,
    ) -> Result<Vec<CommitRow>> {
        let views = match &block.delta {
            CrdtDelta::Immutable(payload) => payload
                .fields
                .iter()
                .map(|(name, data)| (Some(name.clone()), Some(data.to_vec())))
                .collect(),
            delta => vec![(self.get_field_name(delta), self.get_delta_data(delta))],
        };
        let mut docs = Vec::new();
        for (field_name, data) in views {
            if field_filter.is_some_and(|filter| field_name.as_deref() != Some(filter)) {
                continue;
            }
            docs.push(
                self.block_to_commit_doc(txn, cid, block, doc_id, field_name, data, shape, budget)
                    .await?,
            );
        }
        Ok(docs)
    }

    /// A linked block's delta as a commit shows it, base64 encoded. An
    /// Immutable block carries several fields, so it shows the one named.
    fn encoded_delta(&self, delta: &CrdtDelta, field_name: Option<&str>) -> Option<String> {
        let data = match delta {
            CrdtDelta::Immutable(payload) => payload
                .fields
                .iter()
                .find(|(name, _)| Some(name.as_str()) == field_name)
                .map(|(_, data)| data.to_vec()),
            delta => self.get_delta_data(delta),
        }?;
        Some(base64::engine::general_purpose::STANDARD.encode(data))
    }

    /// Convert a block to a commit document, with the `links`, `heads` and
    /// `signature` that `shape` reads and nothing else below it.
    #[allow(clippy::too_many_arguments)]
    async fn block_to_commit_doc(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
        doc_id: Option<&str>,
        field_name: Option<String>,
        delta_data: Option<Vec<u8>>,
        shape: &CommitShape,
        budget: &mut workers::Budget,
    ) -> Result<CommitRow> {
        tracing::debug!(
            cid = %cid,
            signature = ?block.signature,
            encryption = ?block.encryption,
            "Converting block to commit document"
        );
        let mut map = RapidHashMap::new();

        map.insert("cid".to_string(), json!(cid.to_string()));
        map.insert("height".to_string(), json!(block.delta.priority() as i64));

        map.insert(
            "fieldName".to_string(),
            field_name.map(|s| json!(s)).unwrap_or(JsonValue::Null),
        );

        map.insert(
            "docID".to_string(),
            doc_id.map(|s| json!(s)).unwrap_or(JsonValue::Null),
        );

        if let Some(data) = delta_data {
            map.insert(
                "delta".to_string(),
                json!(base64::engine::general_purpose::STANDARD.encode(&data)),
            );
        } else {
            map.insert("delta".to_string(), JsonValue::Null);
        }

        let collection_version_id = self.get_collection_version_id(&block.delta);
        map.insert(
            "collectionVersionId".to_string(),
            collection_version_id
                .map(|s| json!(s))
                .unwrap_or(JsonValue::Null),
        );
        map.insert("status".to_string(), json!(self.get_status(&block.delta)));

        for (name, value) in self.below(txn, cid, block, doc_id, shape, budget).await {
            map.insert(name.to_string(), value);
        }

        Ok(CommitRow::from_map(map)?)
    }

    /// What `shape` reads below the commit `cid`: its `links` and `heads`,
    /// each commit in them carrying what the nested shape reads in turn, and
    /// its `signature`.
    async fn below(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
        doc_id: Option<&str>,
        shape: &CommitShape,
        budget: &mut workers::Budget,
    ) -> Vec<(&'static str, JsonValue)> {
        let mut fields = Vec::new();
        if let Some(links) = &shape.links {
            let edges = block
                .links
                .iter()
                .flatten()
                .map(|link| (link.link, Some(link.name.as_str())));
            fields.push((
                "links",
                self.nested_commits(txn, edges, doc_id, links, budget).await,
            ));
        }
        if let Some(heads) = &shape.heads {
            let edges = block.heads.iter().flatten().map(|head| (*head, None));
            fields.push((
                "heads",
                self.nested_commits(txn, edges, doc_id, heads, budget).await,
            ));
        }
        if shape.signature {
            if block.signature.is_some() {
                budget.spend(1).await;
            }
            fields.push(("signature", self.signature_json(txn, cid, block).await));
        }
        fields
    }

    /// A nested `links` or `heads` list: the commit each edge names, carrying
    /// what `shape` reads below it. A link names its field, falling back to
    /// its delta's when the name is empty; a head (no name) takes its delta's.
    /// A commit whose block does not load is listed by its CID alone. Each
    /// block loaded spends one unit of `budget`, so a wide or deep selection
    /// yields to the other tasks on its core.
    fn nested_commits<'a, I>(
        &'a self,
        txn: &'a DbTxn,
        edges: I,
        doc_id: Option<&'a str>,
        shape: &'a CommitShape,
        budget: &'a mut workers::Budget,
    ) -> MaybeBoxFuture<'a, JsonValue>
    where
        I: Iterator<Item = (Cid, Option<&'a str>)> + MaybeSend + 'a,
    {
        Box::pin(async move {
            let mut items = Vec::new();
            for (cid, name) in edges {
                budget.spend(1).await;
                let Ok(block) = self.load_block(txn, &cid).await else {
                    items.push(json!({
                        "cid": cid.to_string(),
                        "fieldName": name,
                        "height": JsonValue::Null,
                    }));
                    continue;
                };
                let field_name = match name {
                    Some(name) if !name.is_empty() => Some(name.to_string()),
                    Some(_) => Some(self.get_field_name(&block.delta).unwrap_or_default()),
                    None => self.get_field_name(&block.delta),
                };
                let mut item = serde_json::Map::new();
                item.insert("cid".to_string(), json!(cid.to_string()));
                item.insert("height".to_string(), json!(block.delta.priority() as i64));
                item.insert(
                    "delta".to_string(),
                    json!(self.encoded_delta(&block.delta, field_name.as_deref())),
                );
                item.insert("fieldName".to_string(), json!(field_name));
                item.insert(
                    "collectionVersionId".to_string(),
                    json!(self.get_collection_version_id(&block.delta)),
                );
                item.insert("status".to_string(), json!(self.get_status(&block.delta)));
                item.insert("docID".to_string(), json!(doc_id));
                for (name, value) in self.below(txn, &cid, &block, doc_id, shape, budget).await {
                    item.insert(name.to_string(), value);
                }
                items.push(JsonValue::Object(item));
            }
            JsonValue::Array(items)
        })
    }

    /// The commit `cid`'s signature as a commit shows it, or `null` when it
    /// has none or its signature block does not load.
    async fn signature_json(&self, txn: &DbTxn, cid: &Cid, block: &Block) -> JsonValue {
        let Some(sig_cid) = &block.signature else {
            tracing::debug!(cid = %cid, "Block has no signature CID");
            return JsonValue::Null;
        };
        tracing::debug!(sig_cid = %sig_cid, "Loading signature block");
        match self.load_signature_block(txn, sig_cid).await {
            Ok(sig) => {
                let sig_type = match sig.header.sig_type {
                    defra_core::block::SignatureType::ES256K => "ES256K",
                    defra_core::block::SignatureType::ES256 => "ES256",
                    defra_core::block::SignatureType::EdDSA => "EdDSA",
                    defra_core::block::SignatureType::BLSAugV1 => "BLS_AUG_V1",
                    defra_core::block::SignatureType::MlDsa65 => "ML-DSA-65",
                };
                tracing::debug!(sig_type, "Signature loaded successfully");
                json!({
                    "type": sig_type,
                    "identity": String::from_utf8_lossy(&sig.header.identity).to_string(),
                    "value": base64::engine::general_purpose::STANDARD.encode(&sig.value),
                })
            }
            Err(e) => {
                tracing::debug!(sig_cid = %sig_cid, error = %e, "Failed to load signature block");
                JsonValue::Null
            }
        }
    }
}
