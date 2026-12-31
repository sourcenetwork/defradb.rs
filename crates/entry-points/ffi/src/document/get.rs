use std::ffi::{c_char, c_int};

use acp::nac::NodePermission;

use super::run::DocumentCall;
use super::ERR_DOCUMENT_NOT_FOUND;
use crate::target::go_string;
use crate::types::{CollectionOptions, DefraResult};
use crate::{ffi_async, ffi_entry, try_ffi};

/// Answers with the document `doc_id` of the collection `opts` selects as a
/// JSON object of its fields and `_docID`; with `show_deleted` set, a
/// deleted document too.
///
/// # Safety
///
/// `doc_id` must be null or a valid null-terminated string; every non-null
/// string in `opts` must be one too.
pub unsafe fn defra_document_get(
    node_ptr: usize,
    doc_id: *const c_char,
    show_deleted: c_int,
    opts: CollectionOptions,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let call = try_ffi!(DocumentCall::begin(node_ptr, &opts, identity_ptr));
        let doc_id = go_string(doc_id);
        let show_deleted = show_deleted != 0;
        let target = call.target().clone();
        ffi_async!(target &target, {
            document::DocID::from_string(&doc_id).map_err(|e| e.to_string())?;
            let collection = call.collection().await?;
            call.check_collection_access(&collection.collection_id, NodePermission::DocumentRead)
                .await?;
            let fields: Vec<_> = collection
                .fields
                .iter()
                // Go's document holds no secondary relation ID, and
                // refuses one when the caller sets it back.
                .filter(|field| {
                    field.name != "_docID"
                        && field.kind.is_scalar()
                        && !field.is_secondary_relation()
                })
                .collect();
            if let Some(name) = std::iter::once(&collection.name)
                .chain(fields.iter().map(|field| &field.name))
                .find(|name| !schema::is_name(name))
            {
                return Err(schema::name_refusal(name));
            }
            let selection: Vec<_> = std::iter::once("_docID".into())
                .chain(fields.into_iter().map(query::rest::whole_field))
                .collect();
            let query = format!(
                "{{ {name}(docID: {doc_id}, showDeleted: {show_deleted}) {{ {fields} }} }}",
                name = collection.name,
                doc_id = serde_json::Value::from(doc_id.as_str()),
                fields = selection.join(" "),
            );
            let answered = call.respond(query).await;
            let doc = answered
                .data
                .as_ref()
                .and_then(|data| data.get(&collection.name)?.as_array()?.first());
            // Bytes over the cap are refused beside the document they are in.
            match (doc, answered.errors.first()) {
                (Some(doc), _) => Ok(doc.to_string()),
                (None, Some(error)) => Err(error.message.clone()),
                (None, None) => Err(ERR_DOCUMENT_NOT_FOUND.into()),
            }
        })
    }
}
