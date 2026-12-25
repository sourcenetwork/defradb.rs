//! What one noted document's entry becomes.

use document::Document;
use query::DocumentMapping;
use serde_json::Value;
use storage::keys::sync_query::sync_query_member_key;

use crate::block::builder::DocHeadsSnapshot;
use crate::index::manager::LiveDocs;
use crate::sync_query::error::{Error, Result};
use crate::sync_query::filter::{conditions, fields};
use crate::sync_query::leaf::leaf_value;

use super::{Edit, Views};

/// A query's filter, evaluated the way a query evaluates it on a document.
pub(super) struct Matcher {
    filter: query::Filter,
    mapping: DocumentMapping,
    /// The fields the filter names, by their place in the mapping.
    named: Vec<String>,
}

impl Matcher {
    /// The registered `filter`, which reads only the fields it names.
    pub(super) fn new(filter: &Value) -> Self {
        let mut mapping = DocumentMapping::new();
        mapping.add(
            query::document::DOC_ID_FIELD_INDEX,
            document::special::DOC_ID,
        );
        let mut named = vec![String::new()];
        for name in fields(filter) {
            if name != document::special::DOC_ID {
                mapping.add(named.len(), name.clone());
                named.push(name);
            }
        }
        Self {
            filter: query::Filter::from_conditions(conditions(filter)),
            mapping,
            named,
        }
    }

    /// Whether `document`, whose ID is `id`, matches. Only the fields the
    /// filter names are read, so a value the filter does not name cannot
    /// make the evaluation fail.
    fn matches(&self, id: String, document: &Document) -> Result<bool, String> {
        let mut values = Vec::with_capacity(self.named.len());
        values.push(Some(Value::String(id)));
        for name in &self.named[1..] {
            let value = document
                .get(name)
                .map(document::encoding::normal_value_to_json)
                .transpose()
                .map_err(|error| error.to_string())?;
            values.push(value);
        }
        self.filter
            .matches(&values, &self.mapping)
            .map_err(|error| error.to_string())
    }
}

/// What `doc`'s entry becomes: its leaf if it is live and matches, nothing
/// otherwise. A purged document's ID comes from the member index, since the
/// purge dropped its short-ID mapping.
pub(super) async fn resolve(
    views: &Views,
    live: &mut LiveDocs<'_>,
    matcher: &Matcher,
    collection: u32,
    query: u32,
    doc: u64,
) -> Result<Edit> {
    let member = views
        .datastore
        .get(&sync_query_member_key(collection, query, doc))
        .await?;
    let (id, key) = match crate::docid::map::get_doc_id(&views.systemstore, doc).await? {
        Some(id) => {
            let key = document::DocID::from_string(&id)
                .map_err(|error| Error::Document {
                    doc: id.clone(),
                    reason: error.to_string(),
                })?
                .to_bytes();
            (id, key)
        }
        None => {
            return Ok(match member {
                Some(key) => Edit::Drop {
                    doc,
                    key: key.to_vec(),
                },
                None => Edit::Keep { doc },
            })
        }
    };
    let document = live.get(doc).await.map_err(|error| Error::Document {
        doc: format!("with short id {doc}"),
        reason: error.to_string(),
    })?;
    let matched = match &document {
        Some(document) => matcher
            .matches(id, document)
            .map_err(|reason| Error::Document {
                doc: format!("with short id {doc}"),
                reason,
            })?,
        None => false,
    };
    if !matched {
        return Ok(match member {
            Some(_) => Edit::Drop { doc, key },
            None => Edit::Keep { doc },
        });
    }
    let heads = DocHeadsSnapshot::load(&views.headstore, doc).await?;
    Ok(Edit::Put {
        doc,
        key,
        value: leaf_value(&heads.field_heads("C")),
    })
}
