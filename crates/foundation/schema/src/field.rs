//! Field description for collection schemas

use crate::{CType, FieldKind, FunctionDescription, PieceSettings, Result, SchemaError};
use serde::{Deserialize, Serialize};

/// Default function for serde to return CType::None (matches Go's zero value).
fn default_ctype_none() -> CType {
    CType::None
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Describes a field within a collection schema.
///
/// This matches Go's CollectionFieldDescription struct.
/// Field names use serde rename to match Go's JSON format (PascalCase).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldDescription {
    /// Immutable field ID (stable across schema versions).
    /// Only fields persisted in the DAG will have a value.
    #[serde(rename = "FieldID", default)]
    pub id: String,

    /// Human-readable field name. Must contain a valid value.
    #[serde(rename = "Name", default)]
    pub name: String,

    /// The data type this field holds.
    #[serde(rename = "Kind", default)]
    pub kind: FieldKind,

    /// Which CRDT to use.
    /// Go uses "Typ" as the JSON key.
    /// Defaults to CType::None to match Go's zero value behavior when deserializing.
    #[serde(rename = "Typ", default = "default_ctype_none")]
    pub crdt_type: CType,

    /// Name of the relation (for relation fields).
    /// Go serializes this as null when None, so we include it always.
    #[serde(rename = "RelationName", default)]
    pub relation_name: Option<String>,

    /// For relations: which side holds the foreign key.
    #[serde(rename = "IsPrimary", default)]
    pub is_primary: bool,

    /// Default value for this field.
    /// Go serializes this as null when None, so we include it always.
    #[serde(rename = "DefaultValue", default)]
    pub default_value: Option<serde_json::Value>,

    /// Size constraint for array fields.
    /// Has no effect on non-array fields.
    /// Go uses int with 0 meaning no constraint.
    #[serde(rename = "Size", default)]
    pub size: usize,

    /// Whether the field is write-once after document creation.
    #[serde(rename = "Immutable", default, skip_serializing_if = "is_false")]
    pub immutable: bool,

    /// The policy relation this field's value is bound to, from
    /// `@policy(relation:)` on a single-object relation field.
    ///
    /// Carried by the relation's `_xID` field, which holds the related
    /// document's ID, as `@immutable` is. Omitted when absent, so a field
    /// without a binding serializes as it did before bindings existed.
    #[serde(
        rename = "PolicyRelation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub policy_relation: Option<String>,

    /// The registered Lens transform that computes this virtual field.
    #[serde(rename = "Function", default, skip_serializing_if = "Option::is_none")]
    pub function: Option<FunctionDescription>,
    /// How a `Blob` field's content is cut into pieces, from `@pieces`.
    ///
    /// In the field's identity because existing pieces were cut with it, so
    /// two versions must not disagree. Omitted when absent, so a field that
    /// is not a `Blob` serializes as it did before `@pieces` existed.
    #[serde(rename = "Pieces", default, skip_serializing_if = "Option::is_none")]
    pub pieces: Option<PieceSettings>,
}

impl FieldDescription {
    /// Create a new field description
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        kind: FieldKind,
        crdt_type: CType,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
            crdt_type,
            relation_name: None,
            is_primary: false,
            default_value: None,
            size: 0, // 0 means no constraint (matches Go)
            immutable: false,
            policy_relation: None,
            function: None,
            pieces: None,
        }
    }

    /// Set the CRDT type
    pub fn with_crdt_type(mut self, crdt_type: CType) -> Self {
        self.crdt_type = crdt_type;
        self
    }

    /// Set the relation name
    pub fn with_relation_name(mut self, name: impl Into<String>) -> Self {
        self.relation_name = Some(name.into());
        self
    }

    /// Mark this side as primary (holds the FK)
    pub fn as_primary(mut self) -> Self {
        self.is_primary = true;
        self
    }

    /// Set a default value
    pub fn with_default(mut self, value: serde_json::Value) -> Self {
        self.default_value = Some(value);
        self
    }

    /// Set size constraint for array fields (0 means no constraint)
    pub fn with_size(mut self, size: usize) -> Self {
        self.size = size;
        self
    }

    /// Mark the field as immutable after document creation.
    pub fn as_immutable(mut self) -> Self {
        self.immutable = true;
        self
    }

    /// Bind the field to the policy relation `relation`.
    pub fn with_policy_relation(mut self, relation: impl Into<String>) -> Self {
        self.policy_relation = Some(relation.into());
        self
    }

    /// Mark this field as computed by the Lens transform `transform`.
    pub fn with_function(mut self, transform: impl Into<String>) -> Self {
        self.function = Some(FunctionDescription::new(transform));
        self
    }

    /// Cut the field's `Blob` content into pieces with `settings`.
    pub fn with_pieces(mut self, settings: PieceSettings) -> Self {
        self.pieces = Some(settings);
        self
    }

    /// Returns true if this is a secondary (non-primary) relation field.
    ///
    /// Secondary relation fields are local-only and do not get saved in the blockstore.
    /// This matches Go DefraDB behavior where:
    /// ```go
    /// if new.RelationName.HasValue() && !new.IsPrimary {
    ///     // secondary fields are local-only
    ///     return nil, false, nil
    /// }
    /// ```
    pub fn is_secondary_relation(&self) -> bool {
        self.relation_name.is_some() && !self.is_primary
    }

    /// Validate this field description
    pub fn validate(&self) -> Result<()> {
        if self.name == defra_core::block::IMMUTABLE_LINK_NAME {
            return Err(SchemaError::ReservedFieldName(self.name.clone()));
        }

        if !self.crdt_type.is_compatible_with(&self.kind) {
            return Err(SchemaError::InvalidCrdtForKind {
                crdt_type: self.crdt_type.to_string().to_lowercase(),
                field_kind: self.kind.graphql_type_name().to_string(),
            });
        }

        if let Some(function) = &self.function {
            if function.transform.trim().is_empty() {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "the transform CID must not be empty".to_string(),
                });
            }
            if cid::Cid::try_from(function.transform.as_str()).is_err() {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "the transform must be a valid CID".to_string(),
                });
            }
            if !self.kind.is_scalar() && !matches!(self.kind, FieldKind::ScalarArray(_)) {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "only scalar and scalar-array fields can be computed".to_string(),
                });
            }
            if self.crdt_type != CType::LwwRegister {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "function fields do not have a stored CRDT value".to_string(),
                });
            }
            if self.default_value.is_some() {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "function fields cannot have a default value".to_string(),
                });
            }
            if self.immutable {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "function fields are never written".to_string(),
                });
            }
            if self.relation_name.is_some() {
                return Err(SchemaError::InvalidFunctionField {
                    field_name: self.name.clone(),
                    reason: "function fields cannot be relations".to_string(),
                });
            }
        }

        if self.immutable {
            if self.is_secondary_relation() {
                return Err(SchemaError::InvalidImmutableField {
                    field_name: self.name.clone(),
                    reason: "only the primary side of a relation can be immutable".to_string(),
                });
            }
            if self.crdt_type != CType::LwwRegister {
                return Err(SchemaError::InvalidImmutableField {
                    field_name: self.name.clone(),
                    reason: "only LWW register fields can be immutable".to_string(),
                });
            }
            if !self.kind.is_scalar() {
                return Err(SchemaError::InvalidImmutableField {
                    field_name: self.name.clone(),
                    reason: "only scalar fields can be immutable".to_string(),
                });
            }
        }

        if let Some(relation) = &self.policy_relation {
            let reason = if relation.trim().is_empty() {
                Some("the relation name must not be empty")
            } else if self.relation_name.is_none() || self.kind != FieldKind::doc_id() {
                Some("only a single-object relation field can be bound to a policy relation")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(SchemaError::InvalidPolicyRelation {
                    field_name: self.name.clone(),
                    reason: reason.to_string(),
                });
            }
        }

        // Float counter merge is not order-independent: IEEE-754 addition is not
        // associative, so replicas can converge to different values. The behavior
        // matches Go (parity), so this is a warning, not an error. See CounterField
        // in crates/building-blocks/crdt and `float_add_not_assoc` in proofs/lean.
        if self.crdt_type.is_counter() && self.kind.is_float() {
            tracing::warn!(
                field = %self.name,
                kind = %self.kind.graphql_type_name(),
                "float counter field is not convergence-safe across replicas \
                 (IEEE-754 addition is not associative); prefer an integer counter"
            );
        }

        // Matches Go's validateRelationNameSet.
        if self.kind.is_relation() && self.relation_name.is_none() {
            return Err(SchemaError::MissingRequiredField(format!(
                "relation name cannot be empty. Field: {}",
                self.name
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_field() {
        let field =
            FieldDescription::new("1", "name", FieldKind::string(), crate::CType::LwwRegister);
        assert_eq!(field.id, "1");
        assert_eq!(field.name, "name");
        assert_eq!(field.kind, FieldKind::string());
        assert_eq!(field.crdt_type, CType::LwwRegister);
        assert!(!field.is_primary);
        assert_eq!(field.size, 0); // 0 means no constraint
    }

    #[test]
    fn test_builder_pattern() {
        let field =
            FieldDescription::new("1", "count", FieldKind::int(), crate::CType::LwwRegister)
                .with_crdt_type(CType::PnCounter)
                .with_default(serde_json::json!(0));

        assert_eq!(field.crdt_type, CType::PnCounter);
        assert_eq!(field.default_value, Some(serde_json::json!(0)));
    }

    #[test]
    fn test_array_with_size() {
        let field = FieldDescription::new(
            "1",
            "tags",
            FieldKind::string_array(),
            crate::CType::LwwRegister,
        )
        .with_size(10);

        assert_eq!(field.size, 10);
        assert!(field.kind.is_array());
    }

    #[test]
    fn test_relation_field() {
        let field = FieldDescription::new(
            "1",
            "author",
            FieldKind::relation("users", false),
            crate::CType::LwwRegister,
        )
        .with_relation_name("author_posts")
        .as_primary();

        assert!(field.is_primary);
        assert_eq!(field.relation_name, Some("author_posts".into()));
    }

    #[test]
    fn test_validate_counter_on_string_fails() {
        let field =
            FieldDescription::new("1", "title", FieldKind::string(), crate::CType::LwwRegister)
                .with_crdt_type(CType::PnCounter);

        let result = field.validate();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, SchemaError::InvalidCrdtForKind { .. }));
    }

    #[test]
    fn test_validate_counter_on_int_succeeds() {
        let field =
            FieldDescription::new("1", "count", FieldKind::int(), crate::CType::LwwRegister)
                .with_crdt_type(CType::PnCounter);

        assert!(field.validate().is_ok());
    }

    #[test]
    fn test_validate_relation_without_name_fails() {
        let field = FieldDescription::new(
            "1",
            "author",
            FieldKind::relation("users", false),
            crate::CType::LwwRegister,
        );

        let result = field.validate();
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            SchemaError::MissingRequiredField(_)
        ));
    }

    #[test]
    fn test_serialization_roundtrip() {
        let field =
            FieldDescription::new("1", "name", FieldKind::string(), crate::CType::LwwRegister)
                .with_crdt_type(CType::LwwRegister)
                .with_default(serde_json::json!(""))
                .with_size(100);

        let json = serde_json::to_string(&field).unwrap();
        let parsed: FieldDescription = serde_json::from_str(&json).unwrap();
        assert_eq!(field, parsed);
    }

    #[test]
    fn test_immutable_link_name_is_a_reserved_field_name() {
        let field = FieldDescription::new(
            "1",
            "_immutable",
            FieldKind::string(),
            crate::CType::LwwRegister,
        );
        assert!(matches!(
            field.validate(),
            Err(SchemaError::ReservedFieldName(name)) if name == "_immutable"
        ));
    }

    #[test]
    fn test_immutable_scalar_lww_field_validates_and_serializes() {
        let field = FieldDescription::new(
            "1",
            "agent_did",
            FieldKind::string(),
            crate::CType::LwwRegister,
        )
        .as_immutable();

        field.validate().unwrap();
        let json = serde_json::to_string(&field).unwrap();
        assert!(
            json.contains(r#""Immutable":true"#),
            "immutable fields must persist the Rust extension metadata"
        );
        let parsed: FieldDescription = serde_json::from_str(&json).unwrap();
        assert!(parsed.immutable);
    }

    #[test]
    fn test_non_immutable_field_omits_rust_extension() {
        let field = FieldDescription::new(
            "1",
            "agent_did",
            FieldKind::string(),
            crate::CType::LwwRegister,
        );

        let json = serde_json::to_string(&field).unwrap();
        assert!(
            !json.contains("Immutable"),
            "false immutable metadata must be omitted for Go-compatible schema JSON"
        );
    }

    #[test]
    fn function_field_requires_a_valid_transform_cid() {
        let field = FieldDescription::new(
            "1",
            "displayName",
            FieldKind::string(),
            crate::CType::LwwRegister,
        )
        .with_function("not-a-cid");

        assert!(matches!(
            field.validate(),
            Err(SchemaError::InvalidFunctionField { field_name, reason })
                if field_name == "displayName" && reason == "the transform must be a valid CID"
        ));
    }

    #[test]
    fn function_field_accepts_a_scalar_lww_register() {
        let field = FieldDescription::new(
            "1",
            "displayName",
            FieldKind::string(),
            crate::CType::LwwRegister,
        )
        .with_function("bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga");

        field.validate().unwrap();
    }

    #[test]
    fn test_immutable_counter_field_fails_validation() {
        let field =
            FieldDescription::new("1", "score", FieldKind::int(), crate::CType::LwwRegister)
                .with_crdt_type(CType::PnCounter)
                .as_immutable();

        let result = field.validate();
        assert!(matches!(
            result,
            Err(SchemaError::InvalidImmutableField { .. })
        ));
    }

    #[test]
    fn test_immutable_array_field_fails_validation() {
        let field = FieldDescription::new(
            "1",
            "tags",
            FieldKind::string_array(),
            crate::CType::LwwRegister,
        )
        .as_immutable();

        let result = field.validate();
        assert!(matches!(
            result,
            Err(SchemaError::InvalidImmutableField { .. })
        ));
    }

    #[test]
    fn test_is_secondary_relation() {
        // Primary relation field - NOT secondary
        let primary = FieldDescription::new(
            "1",
            "author",
            FieldKind::relation("users", false),
            crate::CType::LwwRegister,
        )
        .with_relation_name("author_posts")
        .as_primary();
        assert!(!primary.is_secondary_relation());

        // Secondary relation field (has relation_name but not primary)
        let secondary = FieldDescription::new(
            "2",
            "posts",
            FieldKind::relation("posts", true),
            crate::CType::LwwRegister,
        )
        .with_relation_name("author_posts");
        assert!(secondary.is_secondary_relation());

        // Non-relation field - NOT secondary
        let scalar =
            FieldDescription::new("3", "name", FieldKind::string(), crate::CType::LwwRegister);
        assert!(!scalar.is_secondary_relation());

        // Relation field without relation_name - NOT secondary (invalid state, but test anyway)
        let no_name = FieldDescription::new(
            "4",
            "ref",
            FieldKind::relation("other", false),
            crate::CType::LwwRegister,
        );
        assert!(!no_name.is_secondary_relation());
    }
}
