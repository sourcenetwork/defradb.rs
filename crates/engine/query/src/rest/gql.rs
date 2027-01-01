//! The GraphQL queries the REST reads run.
//!
//! Names (a collection's, a field's) are written into the query as they are,
//! so each is a GraphQL `Name` or the query is not built: a definition that
//! holds anything else is refused when it is read, never run.

use super::error::{RestError, RestResult};
use super::trait_def::CollectionDocIdsPagination;

/// How a query that reads a whole document names `field`. A Blob reads only as
/// its members.
pub fn whole_field(field: &schema::FieldDescription) -> std::borrow::Cow<'_, str> {
    if field.kind.is_blob() {
        format!("{} {{ hash size bytes }}", field.name).into()
    } else {
        field.name.as_str().into()
    }
}

fn name(name: &str) -> RestResult<&str> {
    match schema::is_name(name) {
        true => Ok(name),
        false => Err(RestError::invalid_input(schema::name_refusal(name))),
    }
}

pub(super) fn build_list_ids_query(
    collection: &str,
    pagination: Option<CollectionDocIdsPagination>,
) -> RestResult<String> {
    let collection = name(collection)?;
    Ok(match pagination {
        Some(pagination) => format!(
            r#"{{ {collection}(limit: {limit}, offset: {offset}) {{ _docID }} }}"#,
            limit = pagination.limit,
            offset = pagination.offset
        ),
        None => format!(r#"{{ {collection} {{ _docID }} }}"#),
    })
}

/// The ID and the `fields` of document `doc_id` of `collection`. The ID is
/// text a caller chose, so it is quoted, never pasted: it is a value of the
/// query and can be nothing more.
pub(super) fn build_document_query(
    collection: &str,
    doc_id: &str,
    fields: &[&schema::FieldDescription],
) -> RestResult<String> {
    let collection = name(collection)?;
    let mut selection = String::from("_docID");
    for field in fields {
        name(&field.name)?;
        selection.push(' ');
        selection.push_str(&whole_field(field));
    }
    Ok(format!(
        "{{ {collection}(docID: {}) {{ {selection} }} }}",
        crate::documents::quoted(doc_id)
    ))
}

/// One document's Blob field, now or at `version`. A document ID and a version
/// come from the client, so they are quoted.
pub(super) fn build_blob_query(
    collection: &str,
    doc_id: &str,
    field: &str,
    version: Option<&str>,
) -> RestResult<String> {
    let (collection, field) = (name(collection)?, name(field)?);
    let quoted = crate::documents::quoted;
    let version = version
        .map(|cid| format!(", cid: {}", quoted(cid)))
        .unwrap_or_default();
    Ok(format!(
        "{{ {collection}(docID: {}{version}) {{ _docID {field} {{ hash size }} }} }}",
        quoted(doc_id)
    ))
}

pub(super) fn build_count_query(collection: &str) -> RestResult<String> {
    let collection = name(collection)?;
    Ok(format!(r#"{{ total: COUNT({collection}: {{}}) }}"#))
}

#[cfg(test)]
mod tests {
    use schema::{CType, FieldDescription, FieldKind};

    use super::*;

    fn field(name: &str, kind: FieldKind) -> FieldDescription {
        FieldDescription::new("1", name, kind, CType::LwwRegister)
    }

    #[test]
    fn a_name_that_is_not_a_graphql_name_builds_no_query() {
        let hostile = r#"title } Other: Secrets(docID: "x") { _docID"#;
        assert!(build_list_ids_query(hostile, None).is_err());
        assert!(build_count_query(hostile).is_err());
        assert!(build_document_query(hostile, "bae-1", &[]).is_err());
        assert!(build_blob_query(hostile, "bae-1", "audio", None).is_err());
        assert!(build_blob_query("Notes", "bae-1", hostile, None).is_err());
        for kind in [FieldKind::string(), FieldKind::blob()] {
            let hostile = field(hostile, kind);
            assert!(build_document_query("Notes", "bae-1", &[&hostile]).is_err());
        }
    }

    #[test]
    fn a_blob_field_is_read_by_its_members() {
        let (title, audio) = (
            field("title", FieldKind::string()),
            field("audio", FieldKind::blob()),
        );
        assert_eq!(
            build_document_query("Notes", "bae-1", &[&title, &audio]).unwrap(),
            r#"{ Notes(docID: "bae-1") { _docID title audio { hash size bytes } } }"#
        );
    }

    #[test]
    fn the_document_id_is_a_quoted_value_of_the_query() {
        let query = build_document_query("Notes", r#"x") { _docID } y: Z(docID: ""#, &[]).unwrap();
        assert_eq!(
            query,
            r#"{ Notes(docID: "x\") { _docID } y: Z(docID: \"") { _docID } }"#
        );
    }
}
