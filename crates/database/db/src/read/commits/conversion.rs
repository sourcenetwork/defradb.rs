//! Block-to-document conversion and nested link/head building.

use rapidhash::{HashMapExt, RapidHashMap};

use base64::Engine;
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, Signature};
use document::CommitRow;
use serde_json::{json, Value as JsonValue};

use crate::error::{Error, Result};
use crate::txn::DbTxn;

use super::CommitsFetcher;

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
    /// one is given.
    ///
    /// An Immutable block is one commit per field it carries, each with that
    /// field's value: readers of a field's commits see it as the LWW block it
    /// replaces.
    pub(super) async fn block_to_commit_docs(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
        doc_id: Option<&str>,
        field_filter: Option<&str>,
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
                self.block_to_commit_doc(txn, cid, block, doc_id, field_name, data)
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

    /// Convert a block to a commit document.
    ///
    /// Loads linked blocks and head blocks to populate the `height` field
    /// in nested link/head objects, matching Go DefraDB behavior.
    async fn block_to_commit_doc(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
        doc_id: Option<&str>,
        field_name: Option<String>,
        delta_data: Option<Vec<u8>>,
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

        // links
        let mut links: Vec<JsonValue> = Vec::new();
        if let Some(block_links) = &block.links {
            for link in block_links {
                match self.load_block(txn, &link.link).await {
                    Ok(linked_block) => {
                        let height = linked_block.delta.priority() as i64;
                        let fn_from_delta = self.get_field_name(&linked_block.delta);
                        let field_name = if link.name.is_empty() {
                            fn_from_delta.clone().unwrap_or_default()
                        } else {
                            link.name.clone()
                        };
                        let nested_links = self.build_simple_links(txn, &linked_block).await;
                        let nested_heads = self.build_simple_heads(txn, &linked_block).await;

                        let delta = self.encoded_delta(&linked_block.delta, Some(&field_name));
                        links.push(json!({
                            "cid": link.link.to_string(),
                            "fieldName": field_name,
                            "height": height,
                            "delta": delta,
                            "collectionVersionId": self.get_collection_version_id(&linked_block.delta),
                            "status": self.get_status(&linked_block.delta),
                            "docID": doc_id,
                            "links": nested_links,
                            "heads": nested_heads,
                        }));
                    }
                    Err(_) => {
                        links.push(json!({
                            "cid": link.link.to_string(),
                            "fieldName": link.name,
                            "height": JsonValue::Null,
                        }));
                    }
                };
            }
        }
        map.insert("links".to_string(), json!(links));

        // heads
        let mut heads: Vec<JsonValue> = Vec::new();
        if let Some(block_heads) = &block.heads {
            for head_cid in block_heads {
                match self.load_block(txn, head_cid).await {
                    Ok(head_block) => {
                        let height = head_block.delta.priority() as i64;
                        let field_name = self.get_field_name(&head_block.delta);
                        let nested_links = self.build_simple_links(txn, &head_block).await;
                        let nested_heads = self.build_simple_heads(txn, &head_block).await;

                        let delta = self.encoded_delta(&head_block.delta, field_name.as_deref());
                        heads.push(json!({
                            "cid": head_cid.to_string(),
                            "height": height,
                            "fieldName": field_name,
                            "delta": delta,
                            "collectionVersionId": self.get_collection_version_id(&head_block.delta),
                            "status": self.get_status(&head_block.delta),
                            "docID": doc_id,
                            "links": nested_links,
                            "heads": nested_heads,
                        }));
                    }
                    Err(_) => {
                        heads.push(json!({
                            "cid": head_cid.to_string(),
                            "height": JsonValue::Null,
                        }));
                    }
                };
            }
        }
        map.insert("heads".to_string(), json!(heads));

        // signature
        let sig_value = if let Some(sig_cid) = &block.signature {
            tracing::debug!(sig_cid = %sig_cid, "Loading signature block");
            match self.load_signature_block(txn, sig_cid).await {
                Ok(sig) => {
                    let sig_type = match sig.header.sig_type {
                        defra_core::block::SignatureType::ES256K => "ES256K",
                        defra_core::block::SignatureType::ES256 => "ES256",
                        defra_core::block::SignatureType::EdDSA => "EdDSA",
                        defra_core::block::SignatureType::BLSAugV1 => "BLS_AUG_V1",
                        defra_core::block::SignatureType::MlDsa65 => "ML-DSA-65",
                        defra_core::block::SignatureType::Ed25519MlDsa65 => "EdDSA-MLDSA65",
                    };
                    let sig_json = json!({
                        "type": sig_type,
                        "identity": String::from_utf8_lossy(&sig.header.identity).to_string(),
                        "value": base64::engine::general_purpose::STANDARD.encode(&sig.value),
                    });
                    tracing::debug!(sig_type, "Signature loaded successfully");
                    sig_json
                }
                Err(e) => {
                    tracing::debug!(sig_cid = %sig_cid, error = %e, "Failed to load signature block");
                    JsonValue::Null
                }
            }
        } else {
            tracing::debug!(cid = %cid, "Block has no signature CID");
            JsonValue::Null
        };
        map.insert("signature".to_string(), sig_value);

        Ok(CommitRow::from_map(map)?)
    }

    /// Build simple links array (without recursive nesting) for nested queries.
    /// Returns array of {cid, fieldName, height, status} for each link.
    pub(super) async fn build_simple_links(&self, txn: &DbTxn, block: &Block) -> Vec<JsonValue> {
        let mut links = Vec::new();
        if let Some(block_links) = &block.links {
            for link in block_links {
                let (height, field_name, status) = match self.load_block(txn, &link.link).await {
                    Ok(linked_block) => {
                        let h = linked_block.delta.priority() as i64;
                        let fn_from_delta = self.get_field_name(&linked_block.delta);
                        let fn_val = if link.name.is_empty() {
                            fn_from_delta.unwrap_or_default()
                        } else {
                            link.name.clone()
                        };
                        (json!(h), fn_val, self.get_status(&linked_block.delta))
                    }
                    Err(_) => (JsonValue::Null, link.name.clone(), None),
                };
                links.push(json!({
                    "cid": link.link.to_string(),
                    "fieldName": field_name,
                    "height": height,
                    "status": status,
                }));
            }
        }
        links
    }

    /// Build simple heads array (without recursive nesting) for nested queries.
    /// Returns array of {cid, fieldName, height, status} for each head.
    pub(super) async fn build_simple_heads(&self, txn: &DbTxn, block: &Block) -> Vec<JsonValue> {
        let mut heads = Vec::new();
        if let Some(block_heads) = &block.heads {
            for head_cid in block_heads {
                match self.load_block(txn, head_cid).await {
                    Ok(head_block) => {
                        let height = head_block.delta.priority() as i64;
                        let field_name = self.get_field_name(&head_block.delta);
                        heads.push(json!({
                            "cid": head_cid.to_string(),
                            "height": height,
                            "fieldName": field_name,
                            "status": self.get_status(&head_block.delta),
                        }));
                    }
                    Err(_) => {
                        heads.push(json!({
                            "cid": head_cid.to_string(),
                            "height": JsonValue::Null,
                        }));
                    }
                };
            }
        }
        heads
    }
}
