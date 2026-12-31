//! Collection introspection via GraphQL schema queries

use serde_json::Value as JsonValue;

use super::CollectionListArgs;
use crate::commands::client::http_client::HttpClient;
use crate::commands::client::ClientContext;
use crate::error::{Error, Result};

/// Introspection query to list collections
const INTROSPECTION_QUERY: &str = r#"
{
  __schema {
    queryType {
      fields {
        name
      }
    }
  }
}
"#;

/// Check if a field is a DefraDB aggregate field that requires arguments.
fn is_aggregate_field(name: &str) -> bool {
    matches!(
        name,
        "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "GROUP" | "SIMILARITY" | "BM25"
    ) || (name.starts_with('_') && name != "_docID")
}

/// Check if a field name is a built-in GraphQL or DefraDB field.
fn is_builtin_field(name: &str) -> bool {
    if name.starts_with("__") {
        return true;
    }

    name.to_lowercase().ends_with("commits")
}

impl CollectionListArgs {
    /// Execute the collection list command
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let response = client
            .graphql(INTROSPECTION_QUERY, None, None, ctx.tx_id.clone())
            .await?;

        if response.has_errors() {
            return Err(Error::Server(response.error_message()));
        }

        let collections = extract_collections(&response.data)?;
        for name in collections {
            println!("{name}");
        }

        Ok(())
    }
}

/// Extract collection names from introspection response
fn extract_collections(data: &Option<JsonValue>) -> Result<Vec<String>> {
    let data = data
        .as_ref()
        .ok_or_else(|| Error::Server("No data in response".to_string()))?;

    let fields = data
        .get("__schema")
        .and_then(|s| s.get("queryType"))
        .and_then(|q| q.get("fields"))
        .and_then(|f| f.as_array())
        .ok_or_else(|| Error::Server("Invalid introspection response".to_string()))?;

    let mut collections: Vec<String> = fields
        .iter()
        .filter_map(|f| f.get("name").and_then(|n| n.as_str()))
        .filter(|name| !is_builtin_field(name))
        .map(|s| s.to_string())
        .collect();

    collections.sort();
    Ok(collections)
}

/// What a whole document of `collection` is read with. Relations are left out.
pub(crate) async fn get_collection_fields(
    ctx: &ClientContext,
    collection: &str,
) -> Result<Vec<String>> {
    let query = format!(
        r#"
{{
  __type(name: "{collection}") {{
    fields {{
      name
      type {{
        kind
        name
        ofType {{
          kind
          name
        }}
      }}
    }}
  }}
}}
"#
    );

    let client = HttpClient::new(&ctx.url, &ctx.edge)?
        .with_auth_token(ctx.auth_token.clone())
        .with_verbose(ctx.verbose);
    let response = client
        .graphql(&query, None, None, ctx.tx_id.clone())
        .await?;

    if response.has_errors() {
        return Err(Error::Server(response.error_message()));
    }

    let data = response
        .data
        .ok_or_else(|| Error::CollectionNotFound(collection.to_string()))?;

    let type_info = data
        .get("__type")
        .ok_or_else(|| Error::CollectionNotFound(collection.to_string()))?;

    if type_info.is_null() {
        return Err(Error::CollectionNotFound(collection.to_string()));
    }

    let fields = type_info
        .get("fields")
        .and_then(|f| f.as_array())
        .ok_or_else(|| Error::CollectionNotFound(collection.to_string()))?;

    let selection: Vec<String> = fields.iter().filter_map(selected_field).collect();

    if selection.is_empty() {
        eprintln!(
            "Warning: No queryable fields found for collection '{}'. Only _docID will be returned.",
            collection
        );
        eprintln!("Use 'defra client query' for full control over field selection.");
        Ok(vec!["_docID".to_string()])
    } else {
        Ok(selection)
    }
}

/// A Blob is an object, and reads only as its members.
fn selected_field(field: &JsonValue) -> Option<String> {
    let name = field.get("name")?.as_str()?;
    // Aggregates need arguments.
    if is_aggregate_field(name) {
        return None;
    }
    let declared = field.get("type")?;
    let named = match declared.get("kind")?.as_str()? {
        "NON_NULL" => declared.get("ofType")?,
        _ => declared,
    };
    match named.get("kind")?.as_str()? {
        "SCALAR" => Some(name.to_string()),
        "OBJECT" if named.get("name")?.as_str()? == "Blob" => {
            Some(format!("{name} {{ hash size bytes }}"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::client::validate_identifier;
    use serde_json::json;

    #[test]
    fn test_is_builtin_field_introspection() {
        assert!(is_builtin_field("__schema"));
        assert!(is_builtin_field("__type"));
        assert!(is_builtin_field("__typename"));
    }

    #[test]
    fn test_is_builtin_field_commits() {
        assert!(is_builtin_field("commits"));
        assert!(is_builtin_field("latestCommits"));
        assert!(is_builtin_field("allCommits"));
        assert!(is_builtin_field("userCommits"));
    }

    #[test]
    fn test_is_builtin_field_user_collections() {
        assert!(!is_builtin_field("Users"));
        assert!(!is_builtin_field("Posts"));
        assert!(!is_builtin_field("Comments"));
    }

    #[test]
    fn test_extract_collections() {
        let data = Some(json!({
            "__schema": {
                "queryType": {
                    "fields": [
                        {"name": "__schema"},
                        {"name": "__type"},
                        {"name": "Users"},
                        {"name": "Posts"},
                        {"name": "commits"}
                    ]
                }
            }
        }));

        let collections = extract_collections(&data).unwrap();
        assert_eq!(collections, vec!["Posts", "Users"]);
    }

    #[test]
    fn test_extract_collections_filters_new_commit_variants() {
        let data = Some(json!({
            "__schema": {
                "queryType": {
                    "fields": [
                        {"name": "Users"},
                        {"name": "latestCommits"},
                        {"name": "allCommits"},
                        {"name": "documentCommits"}
                    ]
                }
            }
        }));

        let collections = extract_collections(&data).unwrap();
        assert_eq!(collections, vec!["Users"]);
    }

    #[test]
    fn test_extract_collections_empty() {
        let data = Some(json!({
            "__schema": {
                "queryType": {
                    "fields": []
                }
            }
        }));

        let collections = extract_collections(&data).unwrap();
        assert!(collections.is_empty());
    }

    #[test]
    fn test_extract_collections_no_data() {
        let data = None;
        let result = extract_collections(&data);
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_collection_name() {
        assert!(validate_identifier("Users").is_ok());
        assert!(validate_identifier("User_Posts").is_ok());
        assert!(validate_identifier("").is_err());
        assert!(validate_identifier("123Users").is_err());
    }

    #[test]
    fn a_whole_document_selects_scalars_and_blob_members() {
        let scalar = json!({
            "name": "title",
            "type": { "kind": "SCALAR", "name": "String", "ofType": null }
        });
        let non_null_scalar = json!({
            "name": "title",
            "type": {
                "kind": "NON_NULL",
                "name": null,
                "ofType": { "kind": "SCALAR", "name": "String", "ofType": null }
            }
        });
        let blob = json!({
            "name": "audio",
            "type": { "kind": "OBJECT", "name": "Blob", "ofType": null }
        });
        let non_null_blob = json!({
            "name": "audio",
            "type": {
                "kind": "NON_NULL",
                "name": null,
                "ofType": { "kind": "OBJECT", "name": "Blob", "ofType": null }
            }
        });
        let relation = json!({
            "name": "author",
            "type": { "kind": "OBJECT", "name": "Author", "ofType": null }
        });
        let list = json!({
            "name": "tags",
            "type": {
                "kind": "LIST",
                "name": null,
                "ofType": { "kind": "SCALAR", "name": "String", "ofType": null }
            }
        });

        assert_eq!(selected_field(&scalar), Some("title".to_string()));
        assert_eq!(selected_field(&non_null_scalar), Some("title".to_string()));
        assert_eq!(
            selected_field(&blob),
            Some("audio { hash size bytes }".to_string())
        );
        assert_eq!(
            selected_field(&non_null_blob),
            Some("audio { hash size bytes }".to_string())
        );
        assert_eq!(selected_field(&relation), None);
        assert_eq!(selected_field(&list), None);
    }
}
