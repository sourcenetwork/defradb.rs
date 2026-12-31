//! The GraphQL queries the REST reads run.
//!
//! Names (a collection's, a field's) are written into the query as they are,
//! so each is a GraphQL `Name` or the query is not built: a definition that
//! holds anything else is refused when it is read, never run.

use super::error::{RestError, RestResult};
use super::trait_def::CollectionDocIdsPagination;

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

/// The `fields` of document `doc_id` of `collection`. The ID is text a caller
/// chose, so it is quoted, never pasted: it is a value of the query and can
/// be nothing more.
pub(super) fn build_document_query(
    collection: &str,
    doc_id: &str,
    fields: &[&str],
) -> RestResult<String> {
    let collection = name(collection)?;
    let selection = fields
        .iter()
        .map(|field| name(field))
        .collect::<RestResult<Vec<_>>>()?
        .join(" ");
    Ok(format!(
        "{{ {collection}(docID: {}) {{ {selection} }} }}",
        crate::documents::quoted(doc_id)
    ))
}

pub(super) fn build_count_query(collection: &str) -> RestResult<String> {
    let collection = name(collection)?;
    Ok(format!(r#"{{ total: COUNT({collection}: {{}}) }}"#))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_not_a_graphql_name_builds_no_query() {
        let hostile = r#"title } Other: Secrets(docID: "x") { _docID"#;
        assert!(build_list_ids_query(hostile, None).is_err());
        assert!(build_count_query(hostile).is_err());
        assert!(build_document_query(hostile, "bae-1", &["_docID"]).is_err());
        assert!(build_document_query("Notes", "bae-1", &["_docID", hostile]).is_err());
    }

    #[test]
    fn the_document_id_is_a_quoted_value_of_the_query() {
        let query =
            build_document_query("Notes", r#"x") { _docID } y: Z(docID: ""#, &["_docID"]).unwrap();
        assert_eq!(
            query,
            r#"{ Notes(docID: "x\") { _docID } y: Z(docID: \"") { _docID } }"#
        );
    }
}
