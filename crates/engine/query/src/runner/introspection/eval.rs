//! Introspection object evaluators (`__Schema`, `__Type`, `__Field`, `__InputValue`, `__EnumValue`, `__Directive`).

use graphql_parser::query::{Field, Selection};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::error::{QueryError, Result};

use super::executor::ExecContext;
use super::schema_model::{DirectiveDef, EnumValueDef, FieldDef, InputValueDef, TypeDef, TypeRef};

impl<'exec, 'src> ExecContext<'exec, 'src> {
    pub(super) fn execute_root(
        &self,
        root_type_name: &str,
        is_query_root: bool,
        selections: &'exec [Selection<'src, String>],
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields(selections, 0)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field = fields[0];
            let field_name = field.name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String(root_type_name.to_string()),
                "__schema" if is_query_root => {
                    let sub = merge_selections(&fields);
                    self.eval_schema(&sub, 1)?
                }
                "__type" if is_query_root => {
                    let sub = merge_selections(&fields);
                    let name = self.required_string_arg(field, "name")?;
                    if self.schema.is_visible_type(&name) {
                        let type_ref = TypeRef::Named(name);
                        self.eval_type(&type_ref, &sub, 1)?
                    } else {
                        JsonValue::Null
                    }
                }
                _ if is_query_root => {
                    let Some(def) = self.schema.lookup_field(root_type_name, field_name) else {
                        return Err(QueryError::introspection(format!(
                            "Unknown field \"{field_name}\" on type \"{root_type_name}\"."
                        )));
                    };
                    if def.ty.is_list() {
                        JsonValue::Array(Vec::new())
                    } else if matches!(def.ty, TypeRef::NonNull(_))
                        && !matches!(
                            self.schema.get_type(def.ty.concrete_typename()),
                            Some(TypeDef::Scalar(_))
                        )
                    {
                        return Err(QueryError::introspection(format!(
                            "Field \"{field_name}\" on type \"{root_type_name}\" cannot be resolved by introspection."
                        )));
                    } else {
                        JsonValue::Null
                    }
                }
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Field \"{field_name}\" on type \"{root_type_name}\" cannot be executed by introspection."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_schema(
        &self,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field_name = fields[0].name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__Schema".to_string()),
                "description" => JsonValue::String(self.schema.description.to_string()),
                "queryType" => {
                    let sub = merge_selections(&fields);
                    let type_ref = TypeRef::Named(self.schema.query_type.clone());
                    self.eval_type(&type_ref, &sub, depth + 1)?
                }
                "mutationType" => {
                    let sub = merge_selections(&fields);
                    match &self.schema.mutation_type {
                        Some(name) => {
                            let type_ref = TypeRef::Named(name.clone());
                            self.eval_type(&type_ref, &sub, depth + 1)?
                        }
                        None => JsonValue::Null,
                    }
                }
                "subscriptionType" => {
                    let sub = merge_selections(&fields);
                    match &self.schema.subscription_type {
                        Some(name) => {
                            let type_ref = TypeRef::Named(name.clone());
                            self.eval_type(&type_ref, &sub, depth + 1)?
                        }
                        None => JsonValue::Null,
                    }
                }
                "types" => {
                    let sub = merge_selections(&fields);
                    let mut out = Vec::with_capacity(self.schema.visible_types.len());
                    for name in &self.schema.visible_types {
                        let type_ref = TypeRef::Named(name.clone());
                        out.push(self.eval_type(&type_ref, &sub, depth + 1)?);
                    }
                    JsonValue::Array(out)
                }
                "directives" => {
                    let sub = merge_selections(&fields);
                    let mut out = Vec::with_capacity(self.schema.listed_directives.len());
                    for directive in self.schema.listed_directives.values() {
                        out.push(self.eval_directive(directive, &sub, depth + 1)?);
                    }
                    JsonValue::Array(out)
                }
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__Schema\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_type(
        &self,
        type_ref: &TypeRef,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        let named_def = match type_ref {
            TypeRef::Named(name) => self.schema.get_type(name),
            TypeRef::List(_) | TypeRef::NonNull(_) => None,
        };

        for (response_key, fields) in grouped {
            let field = fields[0];
            let field_name = field.name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__Type".to_string()),
                "kind" => {
                    let kind = match type_ref {
                        TypeRef::NonNull(_) => "NON_NULL",
                        TypeRef::List(_) => "LIST",
                        TypeRef::Named(_) => named_def.map_or("SCALAR", |def| def.kind().as_str()),
                    };
                    JsonValue::String(kind.to_string())
                }
                "name" => match type_ref {
                    TypeRef::Named(name) => JsonValue::String(name.clone()),
                    TypeRef::List(_) | TypeRef::NonNull(_) => JsonValue::Null,
                },
                "description" => opt_str_json(named_def.and_then(TypeDef::description)),
                "specifiedByURL" => match named_def {
                    Some(TypeDef::Scalar(scalar)) => {
                        opt_str_json(scalar.specified_by_url.as_deref())
                    }
                    _ => JsonValue::Null,
                },
                "isOneOf" => match named_def {
                    Some(TypeDef::InputObject(_)) => JsonValue::Bool(false),
                    _ => JsonValue::Null,
                },
                "fields" => {
                    let sub = merge_selections(&fields);
                    let include_deprecated = self.optional_bool_arg(field, "includeDeprecated")?;
                    match named_def {
                        Some(TypeDef::Object(o)) => {
                            self.eval_field_list(&o.fields, include_deprecated, &sub, depth + 1)?
                        }
                        _ => JsonValue::Null,
                    }
                }
                "interfaces" => match named_def {
                    Some(TypeDef::Object(_)) => JsonValue::Array(Vec::new()),
                    _ => JsonValue::Null,
                },
                "possibleTypes" => JsonValue::Null,
                "enumValues" => {
                    let sub = merge_selections(&fields);
                    let include_deprecated = self.optional_bool_arg(field, "includeDeprecated")?;
                    match named_def {
                        Some(TypeDef::Enum(e)) => {
                            let mut out = Vec::new();
                            for val in &e.values {
                                if include_deprecated || !val.is_deprecated {
                                    out.push(self.eval_enum_value(val, &sub, depth + 1)?);
                                }
                            }
                            JsonValue::Array(out)
                        }
                        _ => JsonValue::Null,
                    }
                }
                "inputFields" => {
                    let sub = merge_selections(&fields);
                    let include_deprecated = self.optional_bool_arg(field, "includeDeprecated")?;
                    match named_def {
                        Some(TypeDef::InputObject(io)) => self.eval_input_value_list(
                            &io.input_fields,
                            include_deprecated,
                            &sub,
                            depth + 1,
                        )?,
                        _ => JsonValue::Null,
                    }
                }
                "ofType" => {
                    let sub = merge_selections(&fields);
                    match type_ref {
                        TypeRef::List(inner) | TypeRef::NonNull(inner) => {
                            self.eval_type(inner, &sub, depth + 1)?
                        }
                        TypeRef::Named(_) => JsonValue::Null,
                    }
                }
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__Type\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_field_list(
        &self,
        fields: &[FieldDef],
        include_deprecated: bool,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let mut out = Vec::new();
        for field in fields {
            if include_deprecated || !field.is_deprecated {
                out.push(self.eval_field(field, selections, depth)?);
            }
        }
        Ok(JsonValue::Array(out))
    }

    fn eval_input_value_list(
        &self,
        values: &[InputValueDef],
        include_deprecated: bool,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let mut out = Vec::new();
        for iv in values {
            if include_deprecated || !iv.is_deprecated {
                out.push(self.eval_input_value(iv, selections, depth)?);
            }
        }
        Ok(JsonValue::Array(out))
    }

    fn eval_field(
        &self,
        field_def: &FieldDef,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field = fields[0];
            let field_name = field.name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__Field".to_string()),
                "name" => JsonValue::String(field_def.name.clone()),
                "description" => opt_str_json(field_def.description.as_deref()),
                "args" => {
                    let sub = merge_selections(&fields);
                    let include_deprecated = self.optional_bool_arg(field, "includeDeprecated")?;
                    self.eval_input_value_list(
                        &field_def.args,
                        include_deprecated,
                        &sub,
                        depth + 1,
                    )?
                }
                "type" => {
                    let sub = merge_selections(&fields);
                    self.eval_type(&field_def.ty, &sub, depth + 1)?
                }
                "isDeprecated" => JsonValue::Bool(field_def.is_deprecated),
                "deprecationReason" => opt_str_json(field_def.deprecation_reason.as_deref()),
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__Field\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_input_value(
        &self,
        iv: &InputValueDef,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field_name = fields[0].name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__InputValue".to_string()),
                "name" => JsonValue::String(iv.name.clone()),
                "description" => opt_str_json(iv.description.as_deref()),
                "type" => {
                    let sub = merge_selections(&fields);
                    self.eval_type(&iv.ty, &sub, depth + 1)?
                }
                "defaultValue" => opt_str_json(iv.default_value.as_deref()),
                "isDeprecated" => JsonValue::Bool(iv.is_deprecated),
                "deprecationReason" => opt_str_json(iv.deprecation_reason.as_deref()),
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__InputValue\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_enum_value(
        &self,
        ev: &EnumValueDef,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field_name = fields[0].name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__EnumValue".to_string()),
                "name" => JsonValue::String(ev.name.clone()),
                "description" => opt_str_json(ev.description.as_deref()),
                "isDeprecated" => JsonValue::Bool(ev.is_deprecated),
                "deprecationReason" => opt_str_json(ev.deprecation_reason.as_deref()),
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__EnumValue\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }

    fn eval_directive(
        &self,
        dir: &DirectiveDef,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<JsonValue> {
        let grouped = self.collect_fields_refs(selections, depth)?;
        let mut obj = JsonMap::with_capacity(grouped.len());

        for (response_key, fields) in grouped {
            let field = fields[0];
            let field_name = field.name.as_str();
            let value = match field_name {
                "__typename" => JsonValue::String("__Directive".to_string()),
                "name" => JsonValue::String(dir.name.clone()),
                "description" => opt_str_json(dir.description.as_deref()),
                "isRepeatable" => JsonValue::Bool(dir.is_repeatable),
                "locations" => JsonValue::Array(
                    dir.locations
                        .iter()
                        .map(|loc| JsonValue::String(loc.as_str().to_string()))
                        .collect(),
                ),
                "args" => {
                    let sub = merge_selections(&fields);
                    let include_deprecated = self.optional_bool_arg(field, "includeDeprecated")?;
                    self.eval_input_value_list(&dir.args, include_deprecated, &sub, depth + 1)?
                }
                _ => {
                    return Err(QueryError::introspection(format!(
                        "Unknown field \"{field_name}\" on type \"__Directive\"."
                    )));
                }
            };
            obj.insert(response_key, value);
        }

        Ok(JsonValue::Object(obj))
    }
}

fn opt_str_json(value: Option<&str>) -> JsonValue {
    match value {
        Some(s) => JsonValue::String(s.to_string()),
        None => JsonValue::Null,
    }
}

fn merge_selections<'exec, 'src>(
    fields: &[&'exec Field<'src, String>],
) -> Vec<&'exec Selection<'src, String>> {
    fields
        .iter()
        .flat_map(|f| f.selection_set.items.iter())
        .collect()
}
