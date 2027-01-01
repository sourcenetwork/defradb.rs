//! Schema validation methods
//!
//! Contains SdlParser validation methods:
//! - `validate_types()` - Validates parsed type definitions

use crate::error::{QueryError, Result};
use rapidhash::RapidHashSet;

use super::parser::SdlParser;

impl<'a> SdlParser<'a> {
    pub(super) fn validate_types(&self) -> Result<()> {
        let type_names: RapidHashSet<_> = self.type_defs.keys().cloned().collect();
        let all_type_names: RapidHashSet<String> = type_names
            .iter()
            .cloned()
            .chain(self.known_collections.keys().cloned())
            .collect();

        for type_def in self.type_defs.values() {
            for field in &type_def.fields {
                // Default value validation
                if let Some(ref _default_val) = field.directives.default_value {
                    let base_type = &field.field_type.base_type;

                    // @default not allowed on relation fields
                    if all_type_names.contains(base_type) {
                        return Err(QueryError::parse(format!(
                            "default value is not allowed for this field type. Name: {}, Type: {}",
                            field.name, base_type
                        )));
                    }

                    // @default not allowed on list fields
                    if field.field_type.is_list {
                        return Err(QueryError::parse(format!(
                            "default value is not allowed for this field type. Name: {}, Type: List",
                            field.name
                        )));
                    }
                }
            }
        }

        // Check each cross-type pair from the lexically earlier type. Each
        // name still gets its own check, without tracking visited types.
        for type_def in self.type_defs.values() {
            for field in &type_def.fields {
                let target = &field.field_type.base_type;
                if field.field_type.is_list || target <= &type_def.name {
                    continue;
                }
                let Some(other) = self.type_defs.get(target) else {
                    continue;
                };
                let Some(counterpart) = other.fields.iter().find(|candidate| {
                    !candidate.field_type.is_list
                        && candidate.field_type.base_type == type_def.name
                        && candidate.directives.relation_name == field.directives.relation_name
                }) else {
                    continue;
                };

                match (
                    field.directives.is_primary,
                    counterpart.directives.is_primary,
                ) {
                    (true, true) => {
                        return Err(QueryError::parse(
                            "relation can only have a single field set as primary",
                        ));
                    }
                    (false, false) => {
                        let name = self.relation_name_for_field(&type_def.name, field);
                        return Err(QueryError::parse(format!(
                            "relation missing field. Object: {target}, RelationName: {name}\n\
                             relation missing field. Object: {}, RelationName: {name}",
                            type_def.name
                        )));
                    }
                    _ => {}
                }
            }
        }

        Ok(())
    }
}
