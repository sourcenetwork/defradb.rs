//! The only part that knows GraphQL: queries in with variables, entries out.

use crypto::generate_nonce;
use defra_node::{QueryRequest, QueryResponse, ScopedNode, TxnNode};
use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::strays::Place;
use crate::tree::{Content, Entry};

const SELECTION: &str = "_docID name parent folder content { hash size }";

/// A scope a request runs in: the caller's, or one of its transactions.
pub(crate) trait Runs {
    async fn run(&self, request: QueryRequest) -> QueryResponse;
}

impl Runs for ScopedNode<'_> {
    async fn run(&self, request: QueryRequest) -> QueryResponse {
        self.execute_request(request).await
    }
}

impl Runs for TxnNode<'_> {
    async fn run(&self, request: QueryRequest) -> QueryResponse {
        self.execute_request(request).await
    }
}

/// Up to `limit` entries of the folder `parent` that come after the name `after`, by name and ID.
pub(crate) async fn page<N>(
    node: &N,
    collection: &str,
    parent: &str,
    after: Option<&str>,
    limit: usize,
) -> Result<Vec<Entry>>
where
    N: Runs,
{
    let (query, variables) = match after {
        Some(after) => (
            format!(
                "query($parent: String!, $after: String!, $limit: Int!) {{ {collection}(filter: {{parent: {{_eq: $parent}}, name: {{_gt: $after}}}}, order: [{{name: ASC}}, {{_docID: ASC}}], limit: $limit) {{ {SELECTION} }} }}"
            ),
            json!({ "parent": parent, "after": after, "limit": limit }),
        ),
        None => (
            format!(
                "query($parent: String!, $limit: Int!) {{ {collection}(filter: {{parent: {{_eq: $parent}}}}, order: [{{name: ASC}}, {{_docID: ASC}}], limit: $limit) {{ {SELECTION} }} }}"
            ),
            json!({ "parent": parent, "limit": limit }),
        ),
    };
    let request = QueryRequest::new(query).with_variables(variables);
    rows(node.run(request).await, collection)
}

/// The entries of the folder `parent` that are stored as `name`, by ID.
pub(crate) async fn named<N>(
    node: &N,
    collection: &str,
    parent: &str,
    name: &str,
) -> Result<Vec<Entry>>
where
    N: Runs,
{
    let query = format!(
        "query($parent: String!, $name: String!) {{ {collection}(filter: {{parent: {{_eq: $parent}}, name: {{_eq: $name}}}}, order: {{_docID: ASC}}) {{ {SELECTION} }} }}"
    );
    let variables = json!({ "parent": parent, "name": name });
    let request = QueryRequest::new(query).with_variables(variables);
    rows(node.run(request).await, collection)
}

/// Makes an entry and answers it.
pub(crate) async fn add<N>(
    node: &N,
    collection: &str,
    mut input: Map<String, Value>,
) -> Result<Entry>
where
    N: Runs,
{
    // The ID comes from the first content, and a name moved or removed must be free again.
    let nonce = generate_nonce().map_err(|error| Error::Node(error.to_string()))?;
    input.insert("nonce".to_string(), json!(hex::encode(nonce)));
    let query = format!(
        "mutation($input: [{collection}MutationInputArg!]!) {{ add_{collection}(input: $input) {{ {SELECTION} }} }}"
    );
    let request = QueryRequest::new(query).with_variables(json!({ "input": [input] }));
    let field = format!("add_{collection}");
    rows(node.run(request).await, &field)?
        .into_iter()
        .next()
        .ok_or_else(|| Error::Node("the write answered no document".into()))
}

/// Changes the fields in `input` of the entry `id` and answers it.
pub(crate) async fn update<N>(
    node: &N,
    collection: &str,
    id: &str,
    input: Value,
) -> Result<Option<Entry>>
where
    N: Runs,
{
    let query = format!(
        "mutation($ids: [ID!]!, $input: {collection}MutationInputArg!) {{ update_{collection}(docID: $ids, input: $input) {{ {SELECTION} }} }}"
    );
    let variables = json!({ "ids": [id], "input": input });
    let request = QueryRequest::new(query).with_variables(variables);
    let field = format!("update_{collection}");
    Ok(rows(node.run(request).await, &field)?.into_iter().next())
}

/// The entry with this ID.
pub(crate) async fn by_id<N>(node: &N, collection: &str, id: &str) -> Result<Option<Entry>>
where
    N: Runs,
{
    let query = format!("query($ids: [ID!]!) {{ {collection}(docID: $ids) {{ {SELECTION} }} }}");
    let variables = json!({ "ids": [id] });
    let request = QueryRequest::new(query).with_variables(variables);
    Ok(rows(node.run(request).await, collection)?
        .into_iter()
        .next())
}

/// The entries in any of the folders `parents`.
pub(crate) async fn below<N>(node: &N, collection: &str, parents: &[String]) -> Result<Vec<Entry>>
where
    N: Runs,
{
    let query = format!(
        "query($parents: [String!]!) {{ {collection}(filter: {{parent: {{_in: $parents}}}}) {{ {SELECTION} }} }}"
    );
    let variables = json!({ "parents": parents });
    let request = QueryRequest::new(query).with_variables(variables);
    rows(node.run(request).await, collection)
}

/// Where every entry the caller may read says it is.
pub(crate) async fn places<N>(node: &N, collection: &str) -> Result<Vec<Place>>
where
    N: Runs,
{
    let query = format!("query {{ {collection} {{ _docID name parent folder }} }}");
    let request = QueryRequest::new(query);
    Ok(rows(node.run(request).await, collection)?
        .into_iter()
        .map(|entry| Place {
            id: entry.id,
            parent: entry.parent,
            folder: entry.folder,
        })
        .collect())
}

/// Deletes the entry with this ID.
pub(crate) async fn delete<N>(node: &N, collection: &str, id: &str) -> Result<bool>
where
    N: Runs,
{
    let query =
        format!("mutation($ids: [ID!]!) {{ delete_{collection}(docID: $ids) {{ _docID }} }}");
    let variables = json!({ "ids": [id] });
    let request = QueryRequest::new(query).with_variables(variables);
    let response = node.run(request).await;
    if let Some(error) = response.errors.first() {
        return Err(Error::Node(error.message.clone()));
    }
    let field = format!("delete_{collection}");
    let answered = response
        .data
        .as_ref()
        .and_then(|data| data.get(&field))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .any(|row| row.get("_docID").and_then(Value::as_str).is_some())
        })
        .unwrap_or(false);
    Ok(answered)
}

fn rows(response: QueryResponse, field: &str) -> Result<Vec<Entry>> {
    if let Some(error) = response.errors.first() {
        return Err(Error::Node(error.message.clone()));
    }
    let entries = response
        .data
        .as_ref()
        .and_then(|data| data.get(field))
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(entry).collect())
        .unwrap_or_default();
    Ok(entries)
}

fn entry(row: &Value) -> Option<Entry> {
    let id = row.get("_docID")?.as_str()?.to_owned();
    let name = row.get("name")?.as_str()?.to_owned();
    let parent = row
        .get("parent")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let folder = row.get("folder").and_then(Value::as_bool).unwrap_or(false);
    let content = row.get("content").and_then(content_of);
    Some(Entry {
        id,
        shown: name.clone(),
        name,
        parent,
        folder,
        content,
    })
}

fn content_of(value: &Value) -> Option<Content> {
    let hash = value.get("hash")?.as_str()?.to_owned();
    let size = value.get("size")?.as_u64()?;
    Some(Content { hash, size })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> Value {
        json!({
            "_docID": "bae-1",
            "name": "talk.wav",
            "parent": "bae-0",
            "folder": false,
            "content": { "hash": "a1b2", "size": 42 }
        })
    }

    fn folder() -> Value {
        json!({
            "_docID": "bae-2",
            "name": "music",
            "parent": "",
            "folder": true,
            "content": null
        })
    }

    #[test]
    fn the_first_error_is_the_answer() {
        let mut response = QueryResponse::error("boom");
        response.data = Some(json!({ "Note": [file()] }));
        assert!(matches!(rows(response, "Note"), Err(Error::Node(message)) if message == "boom"));
    }

    #[test]
    fn a_row_without_a_name_is_skipped() {
        let response = QueryResponse::success(json!({ "Note": [
            file(),
            { "_docID": "bae-3", "parent": "" }
        ] }));
        let entries = rows(response, "Note").unwrap();
        assert_eq!(
            entries,
            vec![Entry {
                id: "bae-1".to_string(),
                name: "talk.wav".to_string(),
                shown: "talk.wav".to_string(),
                parent: "bae-0".to_string(),
                folder: false,
                content: Some(Content {
                    hash: "a1b2".to_string(),
                    size: 42,
                }),
            }]
        );
    }

    #[test]
    fn a_file_and_a_folder_read_as_they_were_stored() {
        let response = QueryResponse::success(json!({ "Note": [file(), folder()] }));
        let entries = rows(response, "Note").unwrap();
        assert_eq!(
            entries,
            vec![
                Entry {
                    id: "bae-1".to_string(),
                    name: "talk.wav".to_string(),
                    shown: "talk.wav".to_string(),
                    parent: "bae-0".to_string(),
                    folder: false,
                    content: Some(Content {
                        hash: "a1b2".to_string(),
                        size: 42,
                    }),
                },
                Entry {
                    id: "bae-2".to_string(),
                    name: "music".to_string(),
                    shown: "music".to_string(),
                    parent: String::new(),
                    folder: true,
                    content: None,
                },
            ]
        );
    }

    #[test]
    fn a_missing_field_answers_no_rows() {
        let response = QueryResponse::success(json!({}));
        assert_eq!(rows(response, "Note").unwrap(), Vec::new());
    }
}
