//! Function fields in a write's response.
//!
//! A create, update or upsert answers the function fields its response
//! selects, computed from the document the write stored. The write's result
//! holds only stored fields: a function field stores nothing, so the response
//! reads the written document again through a fetcher scoped to those fields.

use std::sync::Arc;

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::fetcher::DocFetcher;
use crate::function_fields::FunctionFields;
use crate::planner::Doc;

/// The function fields `mapping` selects, as `(response index, field name)`
/// pairs, in schema order.
pub(crate) fn selected_function_fields<'a>(
    mapping: &DocumentMapping,
    collection: &'a schema::CollectionVersion,
) -> Vec<(usize, &'a str)> {
    collection
        .fields
        .iter()
        .filter(|field| field.function.is_some())
        .flat_map(|field| {
            mapping
                .indexes_of_name(&field.name)
                .into_iter()
                .flatten()
                .map(move |&index| (index, field.name.as_str()))
        })
        .collect()
}

/// `document` with `names` computed on it, for a document a write already
/// authorized: a read on a `@policy` collection computes nothing before the
/// caller's access is decided, and a write decides it before it reads.
pub(crate) async fn computed_document(
    fetcher: &dyn DocFetcher,
    names: &FunctionFields,
    collection_name: &str,
    document: document::Document,
) -> Result<document::Document> {
    let scoped = fetcher.computing(names);
    scoped
        .as_deref()
        .unwrap_or(fetcher)
        .compute_function_fields(collection_name, document)
        .await
}

/// Fills the function fields a response selects into `response`, computed from
/// the stored document `doc_id` names. A response that selects no function
/// field, or a node without a fetcher, leaves the response as it is.
pub(crate) async fn fill_response_function_fields(
    fetcher: Option<&Arc<dyn DocFetcher>>,
    collection: Option<&Arc<schema::CollectionVersion>>,
    mapping: &DocumentMapping,
    collection_name: &str,
    doc_id: &str,
    response: &mut Doc,
) -> Result<()> {
    let (Some(fetcher), Some(collection)) = (fetcher, collection) else {
        return Ok(());
    };
    let selected = selected_function_fields(mapping, collection);
    if selected.is_empty() {
        return Ok(());
    }
    // A write's response is answered after the write was authorized, on the
    // document it wrote, so its fields are computed here even on a collection
    // whose reads wait for a permission check: the caller was let write it.
    // The document is read unscoped, stored fields only, then computed whole.
    let names = FunctionFields::named(selected.iter().map(|(_, name)| *name));
    let read = fetcher
        .get_by_ids(collection_name, &[doc_id.to_owned()])
        .await?;
    let stored = match read.docs().first() {
        Some(document) => Some(
            computed_document(fetcher.as_ref(), &names, collection_name, document.clone()).await?,
        ),
        None => None,
    };
    for (index, name) in selected {
        let value = stored
            .as_ref()
            .and_then(|stored| stored.get(name))
            .map(super::normal_value_to_json)
            .transpose()?
            .unwrap_or(serde_json::Value::Null);
        response.set(index, value);
    }
    Ok(())
}
