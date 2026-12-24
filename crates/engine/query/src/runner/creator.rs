//! `_creator`: the DID of the key that signed a document's first composite
//! block (`defra.query.simple.creator`).
//!
//! The field is not stored. A select that names it runs without it, with
//! `_docID` added where it was not selected, and each returned document then
//! gets its creator from its own height-1 composite block, found through the
//! commit height index: no walk of the document's history, and nothing read
//! for a select that does not name the field.

use rapidhash::{HashMapExt as _, RapidHashMap};
use serde_json::{Map, Value as JsonValue};

use crate::error::Result;
use crate::fetcher::{CommitsQueryOptions, DocFetcher};
use crate::mapper::{Field, Requestable, Select};
use crate::txn::TransactionRegistry;

use super::QueryRunner;

/// The system field this module answers.
pub(crate) const CREATOR_FIELD: &str = "_creator";

const DOC_ID_FIELD: &str = "_docID";
const COMPOSITE_FIELD: &str = "_C";

/// Where a select asks for `_creator`: the output keys at this level, the key
/// the row's document ID is read from, and the same for every nested select.
#[derive(Debug, Default)]
pub(crate) struct CreatorShape {
    outputs: Vec<String>,
    doc_id_key: Option<String>,
    added_doc_id: bool,
    children: Vec<(String, CreatorShape)>,
}

impl CreatorShape {
    /// `select` without `_creator`, and where it was, when it names it at any
    /// level.
    pub(crate) fn of(select: &Select) -> Option<(Select, Self)> {
        let (stripped, shape) = strip(select);
        shape.asks().then_some((stripped, shape))
    }

    fn asks(&self) -> bool {
        !self.outputs.is_empty() || self.children.iter().any(|(_, child)| child.asks())
    }

    /// The document IDs whose creators `rows` (a row, a list of rows or
    /// `null`) needs.
    fn doc_ids(&self, rows: &JsonValue, into: &mut Vec<String>) {
        match rows {
            JsonValue::Array(rows) => rows.iter().for_each(|row| self.doc_ids(row, into)),
            JsonValue::Object(row) => {
                if let Some(id) = self.row_doc_id(row) {
                    into.push(id.to_owned());
                }
                for (key, child) in &self.children {
                    if let Some(nested) = row.get(key) {
                        child.doc_ids(nested, into);
                    }
                }
            }
            _ => {}
        }
    }

    /// Write each row's creator into `rows`, and take out the `_docID` this
    /// module added.
    fn fill(&self, rows: &mut JsonValue, creators: &RapidHashMap<String, JsonValue>) {
        match rows {
            JsonValue::Array(rows) => rows.iter_mut().for_each(|row| self.fill(row, creators)),
            JsonValue::Object(row) => {
                for (key, child) in &self.children {
                    if let Some(nested) = row.get_mut(key) {
                        child.fill(nested, creators);
                    }
                }
                if self.outputs.is_empty() {
                    return;
                }
                let creator = self
                    .row_doc_id(row)
                    .and_then(|id| creators.get(id))
                    .cloned()
                    .unwrap_or(JsonValue::Null);
                for output in &self.outputs {
                    row.insert(output.clone(), creator.clone());
                }
                if self.added_doc_id {
                    row.remove(DOC_ID_FIELD);
                }
            }
            _ => {}
        }
    }

    /// The document ID of a row at a level that selects `_creator`.
    fn row_doc_id<'r>(&self, row: &'r Map<String, JsonValue>) -> Option<&'r str> {
        if self.outputs.is_empty() {
            return None;
        }
        row.get(self.doc_id_key.as_deref()?)
            .and_then(JsonValue::as_str)
    }
}

fn strip(select: &Select) -> (Select, CreatorShape) {
    let mut shape = CreatorShape::default();
    let mut kept = Vec::with_capacity(select.fields.len() + 1);
    for requestable in &select.fields {
        match requestable {
            Requestable::Field(field) if field.name == CREATOR_FIELD => {
                shape.outputs.push(field.output_name().to_owned());
            }
            Requestable::Field(field) if field.name == DOC_ID_FIELD => {
                shape
                    .doc_id_key
                    .get_or_insert_with(|| field.output_name().to_owned());
                kept.push(requestable.clone());
            }
            Requestable::Select(nested) if nested.field.name != "_version" => {
                let (stripped, child) = strip(nested);
                if child.asks() {
                    shape
                        .children
                        .push((nested.field.output_name().to_owned(), child));
                }
                kept.push(Requestable::Select(Box::new(stripped)));
            }
            other => kept.push(other.clone()),
        }
    }
    if !shape.outputs.is_empty() && shape.doc_id_key.is_none() {
        kept.push(Requestable::Field(Field::new(DOC_ID_FIELD)));
        shape.doc_id_key = Some(DOC_ID_FIELD.to_owned());
        shape.added_doc_id = true;
    }
    let stripped = Select {
        fields: kept,
        ..select.clone()
    };
    (stripped, shape)
}

impl<F, R> QueryRunner<F, R>
where
    F: crate::fetcher::DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// Give every row of `result`, the answer to `select`, that `shape`
    /// names its creator.
    pub(crate) async fn fill_creators(
        &self,
        fetcher: &dyn DocFetcher,
        select: &Select,
        shape: &CreatorShape,
        result: &mut JsonValue,
    ) -> Result<()> {
        let rows = match result {
            JsonValue::Object(wrapper) if select.is_cursor => {
                match wrapper.get_mut(select.field.output_name()) {
                    Some(rows) => rows,
                    None => return Ok(()),
                }
            }
            rows => rows,
        };
        let mut ids = Vec::new();
        shape.doc_ids(rows, &mut ids);
        let mut creators = RapidHashMap::with_capacity(ids.len());
        for id in ids {
            if creators.contains_key(&id) {
                continue;
            }
            let creator = creator_of(fetcher, &id).await?;
            creators.insert(id, creator);
        }
        shape.fill(rows, &creators);
        Ok(())
    }
}

/// The output keys under which a mutation's selection asks for `_creator` on
/// the documents it returns. A related document's `_creator` is answered by
/// the query that resolves the relation.
pub(crate) fn mutation_outputs(fields: &[Requestable]) -> Vec<String> {
    fields
        .iter()
        .filter_map(|requestable| match requestable {
            Requestable::Field(field) if field.name == CREATOR_FIELD => {
                Some(field.output_name().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// The DID that signed the first composite block of `doc_id`, or `null`.
pub(crate) async fn creator_of(fetcher: &dyn DocFetcher, doc_id: &str) -> Result<JsonValue> {
    let options = CommitsQueryOptions {
        doc_id: Some(doc_id.to_owned()),
        height_start: Some(1),
        height_end: Some(2),
        field_name: Some(COMPOSITE_FIELD.to_owned()),
        ..Default::default()
    };
    for commit in fetcher.get_commits(&options).await? {
        let cid = commit
            .get("cid")
            .and_then(|value| crate::json_convert::normal_value_to_json(value).ok());
        let Some(JsonValue::String(cid)) = cid else {
            continue;
        };
        let Ok(cid) = cid::Cid::try_from(cid.as_str()) else {
            continue;
        };
        if document::DocID::new_v0(cid).to_string() != doc_id {
            continue;
        }
        let signature = commit
            .get("signature")
            .and_then(|value| crate::json_convert::normal_value_to_json(value).ok());
        return Ok(signature
            .as_ref()
            .and_then(signer_did)
            .map_or(JsonValue::Null, JsonValue::String));
    }
    Ok(JsonValue::Null)
}

/// The DID of the key a commit's `signature` names.
fn signer_did(signature: &JsonValue) -> Option<String> {
    let key_type = match signature.get("type")?.as_str()? {
        "ES256K" => crypto::KeyType::Secp256k1,
        "ES256" => crypto::KeyType::Secp256r1,
        "EdDSA" => crypto::KeyType::Ed25519,
        "BLS_AUG_V1" => crypto::KeyType::Bls12381,
        "ML-DSA-65" => crypto::KeyType::MlDsa65,
        _ => return None,
    };
    let identity = signature.get("identity")?.as_str()?;
    crypto::public_key_from_string(key_type, identity)
        .ok()?
        .did()
        .ok()
}
