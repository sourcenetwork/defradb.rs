//! Block backup export and offline checks, the JSON import, and the store
//! dump: the one implementation HTTP, the CLI, FFI and the embedded node
//! call.

mod alias;
mod batch;
#[cfg(not(target_arch = "wasm32"))]
mod car_check;
#[cfg(not(target_arch = "wasm32"))]
mod car_export;
mod dump;
mod error;
mod export_gate;
mod host;
mod import;
#[cfg(not(target_arch = "wasm32"))]
mod links;

#[cfg(not(target_arch = "wasm32"))]
pub use car_check::{InspectedCollection, Inspection, Inspector, Verifier, VerifyFile};
#[cfg(not(target_arch = "wasm32"))]
pub use car_export::{export_backup, export_backup_as, BackupStream, ExportOptions};
pub use error::BackupError;
pub use export_gate::{ExportGate, ExportStep};
pub use host::{DbJob, ImportHost, RunnerHost};
pub use import::{import_database, import_database_as, ImportStats};

use serde_json::Value as JsonValue;

use schema::{CollectionVersion, FieldKind};

/// Classified field information from a collection schema.
pub struct FieldInfo {
    pub name: String,
    pub is_relation: bool,
    pub is_self_ref: bool,
    pub is_array: bool,
    pub is_primary: bool,
}

/// Classify fields from the typed schema, detecting scalar, relation,
/// and self-referencing fields.
pub fn classify_schema_fields(schema: &CollectionVersion) -> Vec<FieldInfo> {
    let collection_id = &schema.collection_id;
    let mut result = Vec::new();

    for field in &schema.fields {
        if field.name == "_docID" {
            continue;
        }

        match &field.kind {
            FieldKind::Scalar(_) | FieldKind::ScalarArray(_) if field.relation_name.is_none() => {
                result.push(FieldInfo {
                    name: field.name.clone(),
                    is_relation: false,
                    is_self_ref: false,
                    is_array: field.kind.is_array(),
                    is_primary: false,
                });
            }
            FieldKind::SelfRef { is_array, .. } => {
                result.push(FieldInfo {
                    name: field.name.clone(),
                    is_relation: true,
                    is_self_ref: true,
                    is_array: *is_array,
                    is_primary: field.is_primary,
                });
            }
            FieldKind::Relation {
                collection_id: target_id,
                is_array,
            } => {
                let is_self_ref = target_id == collection_id;
                result.push(FieldInfo {
                    name: field.name.clone(),
                    is_relation: true,
                    is_self_ref,
                    is_array: *is_array,
                    is_primary: field.is_primary,
                });
            }
            FieldKind::Named { is_array, .. } => {
                result.push(FieldInfo {
                    name: field.name.clone(),
                    is_relation: true,
                    is_self_ref: false,
                    is_array: *is_array,
                    is_primary: field.is_primary,
                });
            }
            _ => {}
        }
    }
    result
}

/// Convert a JSON value to GraphQL input syntax.
///
/// GraphQL uses bare identifiers for object keys (not quoted strings like JSON).
/// This converts: {"name": "Alice", "age": 30} to {name: "Alice", age: 30}
pub fn json_to_graphql_input(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Number(n) => n.to_string(),
        JsonValue::String(s) => {
            let escaped = s
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t");
            format!("\"{}\"", escaped)
        }
        JsonValue::Array(arr) => {
            let items: Vec<String> = arr.iter().map(json_to_graphql_input).collect();
            format!("[{}]", items.join(", "))
        }
        JsonValue::Object(obj) => {
            let fields: Vec<String> = obj
                .iter()
                .map(|(k, v)| format!("{}: {}", k, json_to_graphql_input(v)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
    }
}
