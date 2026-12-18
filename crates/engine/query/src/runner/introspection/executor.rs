//! Pure-Rust GraphQL introspection query executor: parsing, validation, and field collection.

use graphql_parser::query::{
    Definition, Directive, Field, FragmentDefinition, OperationDefinition, Selection, Type,
    TypeCondition, Value as AstValue, VariableDefinition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};

use crate::error::{QueryError, Result};

use super::schema_builder::IntrospectionSchema;
use super::schema_model::{FieldDef, TypeDef, TypeRef};

/// Maximum nesting depth (selections + fragment expansions), matching `async-graphql`'s default.
pub(super) const MAX_INTROSPECTION_DEPTH: usize = 32;

pub(super) type GroupedFields<'exec, 'src> = Vec<(String, Vec<&'exec Field<'src, String>>)>;

/// Execute an introspection query against a built schema (matching `async_graphql::Request::new`).
pub(crate) fn execute_introspection_query(
    schema: &IntrospectionSchema,
    query: &str,
) -> Result<JsonValue> {
    let document = graphql_parser::parse_query::<String>(query)
        .map_err(|err| QueryError::introspection(err.to_string()))?;

    crate::query_parse::check_fragment_cycles(&document.definitions)?;

    let mut fragments: RapidHashMap<&str, &FragmentDefinition<'_, String>> = RapidHashMap::new();
    let mut operations: Vec<&OperationDefinition<'_, String>> = Vec::new();
    let mut op_names: RapidHashSet<&str> = RapidHashSet::new();
    for definition in &document.definitions {
        match definition {
            Definition::Fragment(fragment) => {
                if fragments.insert(fragment.name.as_str(), fragment).is_some() {
                    return Err(QueryError::introspection(format!(
                        "There can be only one fragment named \"{}\".",
                        fragment.name
                    )));
                }
            }
            Definition::Operation(operation) => {
                if let Some(name) = op_name(operation) {
                    if !op_names.insert(name) {
                        return Err(QueryError::introspection(format!(
                            "There can be only one operation named \"{name}\"."
                        )));
                    }
                }
                operations.push(operation);
            }
        }
    }

    let operation = match operations.as_slice() {
        [] => return Err(QueryError::introspection("No operation found in query.")),
        [single] => *single,
        _ => {
            return Err(QueryError::introspection(
                "Must provide operation name if query contains multiple operations.",
            ));
        }
    };

    let (root_type_name, is_query_root, var_defs, selections) = match operation {
        OperationDefinition::SelectionSet(set) => {
            (schema.query_type.as_str(), true, &[][..], &set.items)
        }
        OperationDefinition::Query(query_op) => (
            schema.query_type.as_str(),
            true,
            query_op.variable_definitions.as_slice(),
            &query_op.selection_set.items,
        ),
        OperationDefinition::Mutation(mutation_op) => {
            let root = schema.mutation_type.as_deref().ok_or_else(|| {
                QueryError::introspection("Schema is not configured for mutations.")
            })?;
            (
                root,
                false,
                mutation_op.variable_definitions.as_slice(),
                &mutation_op.selection_set.items,
            )
        }
        OperationDefinition::Subscription(sub_op) => {
            let root = schema.subscription_type.as_deref().ok_or_else(|| {
                QueryError::introspection("Schema is not configured for subscriptions.")
            })?;
            (
                root,
                false,
                sub_op.variable_definitions.as_slice(),
                &sub_op.selection_set.items,
            )
        }
    };

    validate_selection_depth(selections, &fragments)?;

    let resolved_vars = resolve_variables(var_defs)?;
    let ctx = ExecContext {
        schema,
        fragments: &fragments,
        variables: &resolved_vars,
    };

    let mut validated_fragments = RapidHashSet::new();
    let mut used_variables = RapidHashSet::new();
    ctx.validate_selections(
        selections,
        root_type_name,
        &mut validated_fragments,
        &mut used_variables,
    )?;

    for def in var_defs {
        if !used_variables.contains(def.name.as_str()) {
            return Err(QueryError::introspection(format!(
                "Variable \"${}\" is not used.",
                def.name
            )));
        }
    }
    for name in fragments.keys() {
        if !validated_fragments.contains(name) {
            return Err(QueryError::introspection(format!(
                "Fragment \"{name}\" is never used."
            )));
        }
    }

    ctx.execute_root(root_type_name, is_query_root, selections)
}

fn op_name<'doc>(op: &'doc OperationDefinition<'_, String>) -> Option<&'doc str> {
    match op {
        OperationDefinition::SelectionSet(_) => None,
        OperationDefinition::Query(q) => q.name.as_deref(),
        OperationDefinition::Mutation(m) => m.name.as_deref(),
        OperationDefinition::Subscription(s) => s.name.as_deref(),
    }
}

fn resolve_variables<'doc>(
    var_defs: &'doc [VariableDefinition<'_, String>],
) -> Result<RapidHashMap<&'doc str, Option<JsonValue>>> {
    let empty_vars = RapidHashMap::new();
    let mut resolved = RapidHashMap::with_capacity(var_defs.len());
    for def in var_defs {
        let name = def.name.as_str();
        if resolved.contains_key(name) {
            return Err(QueryError::introspection(format!(
                "There can be only one variable named \"${name}\"."
            )));
        }
        let is_non_null = matches!(def.var_type, Type::NonNullType(_));
        if let Some(default_value) = &def.default_value {
            let value = ast_value_to_json(default_value, &empty_vars)?;
            if value.is_null() && is_non_null {
                return Err(QueryError::introspection(format!(
                    "Variable \"${name}\" of non-null type cannot be null."
                )));
            }
            resolved.insert(name, Some(value));
        } else if is_non_null {
            return Err(QueryError::introspection(format!(
                "Variable \"${name}\" of required type was not provided."
            )));
        } else {
            resolved.insert(name, None);
        }
    }

    Ok(resolved)
}

fn ast_value_to_json(
    value: &AstValue<'_, String>,
    variables: &RapidHashMap<&str, Option<JsonValue>>,
) -> Result<JsonValue> {
    match value {
        AstValue::Variable(name) => match variables.get(name.as_str()) {
            Some(Some(val)) => Ok(val.clone()),
            Some(None) => Ok(JsonValue::Null),
            None => Err(QueryError::introspection(format!(
                "Variable \"${name}\" is not defined."
            ))),
        },
        AstValue::Int(n) => {
            let i = n
                .as_i64()
                .ok_or_else(|| QueryError::introspection("Integer value out of range."))?;
            Ok(JsonValue::Number(JsonNumber::from(i)))
        }
        AstValue::Float(f) => {
            let num = JsonNumber::from_f64(*f)
                .ok_or_else(|| QueryError::introspection("Float value must be finite."))?;
            Ok(JsonValue::Number(num))
        }
        AstValue::String(s) => Ok(JsonValue::String(s.clone())),
        AstValue::Boolean(b) => Ok(JsonValue::Bool(*b)),
        AstValue::Null => Ok(JsonValue::Null),
        AstValue::Enum(e) => Ok(JsonValue::String(e.clone())),
        AstValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(ast_value_to_json(item, variables)?);
            }
            Ok(JsonValue::Array(out))
        }
        AstValue::Object(entries) => {
            let mut map = JsonMap::with_capacity(entries.len());
            for (k, v) in entries {
                map.insert(k.clone(), ast_value_to_json(v, variables)?);
            }
            Ok(JsonValue::Object(map))
        }
    }
}

pub(super) struct ExecContext<'exec, 'src> {
    pub(super) schema: &'exec IntrospectionSchema,
    fragments: &'exec RapidHashMap<&'exec str, &'exec FragmentDefinition<'src, String>>,
    variables: &'exec RapidHashMap<&'exec str, Option<JsonValue>>,
}

impl<'exec, 'src> ExecContext<'exec, 'src> {
    fn validate_selections(
        &self,
        selections: &'exec [Selection<'src, String>],
        parent_type: &str,
        validated_fragments: &mut RapidHashSet<&'exec str>,
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        for selection in selections {
            match selection {
                Selection::Field(field) => {
                    self.validate_directives(&field.directives, used_variables)?;
                    let Some(def) = self.schema.lookup_field(parent_type, &field.name) else {
                        return Err(QueryError::introspection(format!(
                            "Unknown field \"{}\" on type \"{parent_type}\".",
                            field.name
                        )));
                    };
                    self.validate_field_args(field, def, used_variables)?;
                    let target_type_name = def.ty.concrete_typename();
                    let is_leaf = matches!(
                        self.schema.get_type(target_type_name),
                        Some(TypeDef::Scalar(_) | TypeDef::Enum(_))
                    );
                    if is_leaf {
                        if !field.selection_set.items.is_empty() {
                            return Err(QueryError::introspection(format!(
                                "Field \"{}\" must not have a selection since its type has no subfields.",
                                field.name
                            )));
                        }
                    } else {
                        if field.selection_set.items.is_empty() {
                            return Err(QueryError::introspection(format!(
                                "Field \"{}\" of composite type must have a selection of subfields.",
                                field.name
                            )));
                        }
                        self.validate_selections(
                            &field.selection_set.items,
                            target_type_name,
                            validated_fragments,
                            used_variables,
                        )?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    self.validate_directives(&fragment.directives, used_variables)?;
                    let next_parent = match &fragment.type_condition {
                        Some(TypeCondition::On(cond)) => {
                            if self.schema.get_type(cond).is_none() {
                                return Err(QueryError::introspection(format!(
                                    "Unknown type \"{cond}\"."
                                )));
                            }
                            if cond != parent_type {
                                return Err(QueryError::introspection(format!(
                                    "Fragment cannot be spread here as objects of type \"{parent_type}\" can never be of type \"{cond}\"."
                                )));
                            }
                            cond.as_str()
                        }
                        None => parent_type,
                    };
                    self.validate_selections(
                        &fragment.selection_set.items,
                        next_parent,
                        validated_fragments,
                        used_variables,
                    )?;
                }
                Selection::FragmentSpread(spread) => {
                    self.validate_directives(&spread.directives, used_variables)?;
                    let name = spread.fragment_name.as_str();
                    let Some(fragment) = self.fragments.get(name) else {
                        return Err(QueryError::introspection(format!(
                            "Unknown fragment \"{name}\"."
                        )));
                    };
                    let TypeCondition::On(cond) = &fragment.type_condition;
                    if self.schema.get_type(cond).is_none() {
                        return Err(QueryError::introspection(format!(
                            "Unknown type \"{cond}\"."
                        )));
                    }
                    if cond != parent_type {
                        return Err(QueryError::introspection(format!(
                            "Fragment \"{name}\" cannot be spread here as objects of type \"{parent_type}\" can never be of type \"{cond}\"."
                        )));
                    }
                    if validated_fragments.insert(name) {
                        self.validate_selections(
                            &fragment.selection_set.items,
                            cond,
                            validated_fragments,
                            used_variables,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_directives(
        &self,
        directives: &'exec [Directive<'src, String>],
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        for directive in directives {
            match directive.name.as_str() {
                "skip" | "include" => {
                    reject_unknown_directive_args(directive, &["if"])?;
                    if let Some((_, AstValue::Variable(var_name))) =
                        directive.arguments.iter().find(|(k, _)| k == "if")
                    {
                        used_variables.insert(var_name.as_str());
                    }
                    self.required_directive_bool(directive, "if")?;
                }
                other => {
                    return Err(QueryError::introspection(format!(
                        "Unknown directive \"@{other}\"."
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_field_args(
        &self,
        field: &'exec Field<'src, String>,
        def: &FieldDef,
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        let mut seen_args: RapidHashSet<&str> = RapidHashSet::new();
        for (arg_name, raw_value) in &field.arguments {
            if !seen_args.insert(arg_name.as_str()) {
                return Err(QueryError::introspection(format!(
                    "There can be only one argument named \"{arg_name}\"."
                )));
            }
            let Some(arg_def) = def.arg(arg_name) else {
                return Err(QueryError::introspection(format!(
                    "Unknown argument \"{arg_name}\" on field \"{}\".",
                    field.name
                )));
            };
            self.validate_arg_value(
                raw_value,
                &arg_def.ty,
                arg_name,
                arg_def.default_value.is_some(),
                used_variables,
            )?;
        }
        for arg_def in &def.args {
            if matches!(arg_def.ty, TypeRef::NonNull(_))
                && arg_def.default_value.is_none()
                && !seen_args.contains(arg_def.name.as_str())
            {
                return Err(QueryError::introspection(format!(
                    "Field \"{}\" argument \"{}\" of type \"{}\" is required.",
                    field.name,
                    arg_def.name,
                    arg_def.ty.to_graphql_string()
                )));
            }
        }
        Ok(())
    }

    fn validate_arg_value(
        &self,
        value: &'exec AstValue<'src, String>,
        expected: &TypeRef,
        arg_name: &str,
        has_default: bool,
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        if let AstValue::Variable(var_name) = value {
            used_variables.insert(var_name.as_str());
            let Some(resolved) = self.variables.get(var_name.as_str()) else {
                return Err(QueryError::introspection(format!(
                    "Variable \"${var_name}\" is not defined."
                )));
            };
            if matches!(expected, TypeRef::NonNull(_)) && !has_default {
                match resolved {
                    None | Some(JsonValue::Null) => {
                        return Err(QueryError::introspection(format!(
                            "Invalid value for argument \"{arg_name}\", expected type \"{}\".",
                            expected.to_graphql_string()
                        )));
                    }
                    Some(_) => {}
                }
            }
            return Ok(());
        }

        let inner_expected = match expected {
            TypeRef::NonNull(inner) => {
                if matches!(value, AstValue::Null) {
                    return Err(QueryError::introspection(format!(
                        "Invalid value for argument \"{arg_name}\", expected type \"{}\".",
                        expected.to_graphql_string()
                    )));
                }
                inner.as_ref()
            }
            other => {
                if matches!(value, AstValue::Null) {
                    return Ok(());
                }
                other
            }
        };

        match inner_expected {
            TypeRef::List(elem) => match value {
                AstValue::List(items) => {
                    for item in items {
                        self.validate_arg_value(item, elem, arg_name, false, used_variables)?;
                    }
                    Ok(())
                }
                single => self.validate_arg_value(single, elem, arg_name, false, used_variables),
            },
            TypeRef::NonNull(_) => {
                self.validate_arg_value(value, inner_expected, arg_name, false, used_variables)
            }
            TypeRef::Named(type_name) => match self.schema.get_type(type_name) {
                Some(TypeDef::Scalar(_)) => {
                    let valid = match type_name.as_str() {
                        TypeRef::STRING => matches!(value, AstValue::String(_)),
                        TypeRef::INT => matches!(value, AstValue::Int(_)),
                        TypeRef::FLOAT | "Float32" | "Float64" => {
                            matches!(value, AstValue::Int(_) | AstValue::Float(_))
                        }
                        TypeRef::BOOLEAN => matches!(value, AstValue::Boolean(_)),
                        TypeRef::ID => matches!(value, AstValue::String(_) | AstValue::Int(_)),
                        _ => true,
                    };
                    if !valid {
                        return Err(QueryError::introspection(format!(
                            "Invalid value for argument \"{arg_name}\", expected type \"{type_name}\"."
                        )));
                    }
                    Ok(())
                }
                Some(TypeDef::Enum(enum_def)) => {
                    let valid = matches!(
                        value,
                        AstValue::Enum(ev) if enum_def.values.iter().any(|v| v.name == *ev)
                    );
                    if !valid {
                        return Err(QueryError::introspection(format!(
                            "Invalid value for argument \"{arg_name}\", expected type \"{type_name}\"."
                        )));
                    }
                    Ok(())
                }
                Some(TypeDef::InputObject(input_obj)) => {
                    let AstValue::Object(entries) = value else {
                        return Err(QueryError::introspection(format!(
                            "Invalid value for argument \"{arg_name}\", expected type \"{type_name}\"."
                        )));
                    };
                    for (field_name, field_value) in entries {
                        let Some(field_def) = input_obj.input_field(field_name) else {
                            return Err(QueryError::introspection(format!(
                                "Invalid value for argument \"{arg_name}\", unknown field \"{field_name}\" of type \"{type_name}\"."
                            )));
                        };
                        self.validate_arg_value(
                            field_value,
                            &field_def.ty,
                            arg_name,
                            field_def.default_value.is_some(),
                            used_variables,
                        )?;
                    }
                    for field_def in &input_obj.input_fields {
                        if matches!(field_def.ty, TypeRef::NonNull(_))
                            && field_def.default_value.is_none()
                            && !entries.contains_key(&field_def.name)
                        {
                            return Err(QueryError::introspection(format!(
                                "Invalid value for argument \"{arg_name}\", missing required field \"{}\" of type \"{type_name}\".",
                                field_def.name
                            )));
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            },
        }
    }

    pub(super) fn collect_fields(
        &self,
        selections: &'exec [Selection<'src, String>],
        depth: usize,
    ) -> Result<GroupedFields<'exec, 'src>> {
        let refs: Vec<&'exec Selection<'src, String>> = selections.iter().collect();
        self.collect_fields_refs(&refs, depth)
    }

    pub(super) fn collect_fields_refs(
        &self,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
    ) -> Result<GroupedFields<'exec, 'src>> {
        check_depth(depth)?;
        let mut visited_fragments = RapidHashSet::new();
        let mut grouped: GroupedFields<'exec, 'src> = Vec::new();
        let mut key_to_idx: RapidHashMap<String, usize> = RapidHashMap::new();
        self.collect_into(
            selections,
            depth,
            &mut visited_fragments,
            &mut grouped,
            &mut key_to_idx,
        )?;
        Ok(grouped)
    }

    fn collect_into(
        &self,
        selections: &[&'exec Selection<'src, String>],
        depth: usize,
        visited_fragments: &mut RapidHashSet<&'exec str>,
        grouped: &mut GroupedFields<'exec, 'src>,
        key_to_idx: &mut RapidHashMap<String, usize>,
    ) -> Result<()> {
        check_depth(depth)?;
        for selection in selections {
            match selection {
                Selection::Field(field) => {
                    if !self.should_include(&field.directives)? {
                        continue;
                    }
                    let response_key = field.alias.as_ref().unwrap_or(&field.name);
                    if let Some(&idx) = key_to_idx.get(response_key) {
                        let existing = grouped[idx].1[0];
                        if existing.name != field.name {
                            return Err(QueryError::introspection(format!(
                                "Fields \"{response_key}\" conflict because \"{}\" and \"{}\" are different fields.",
                                existing.name, field.name
                            )));
                        }
                        if !arguments_equal(&existing.arguments, &field.arguments) {
                            return Err(QueryError::introspection(format!(
                                "Fields \"{response_key}\" conflict because they have differing arguments."
                            )));
                        }
                        grouped[idx].1.push(field);
                    } else {
                        let idx = grouped.len();
                        key_to_idx.insert(response_key.clone(), idx);
                        grouped.push((response_key.clone(), vec![field]));
                    }
                }
                Selection::InlineFragment(fragment) => {
                    if !self.should_include(&fragment.directives)? {
                        continue;
                    }
                    let sub: Vec<&'exec Selection<'src, String>> =
                        fragment.selection_set.items.iter().collect();
                    self.collect_into(&sub, depth + 1, visited_fragments, grouped, key_to_idx)?;
                }
                Selection::FragmentSpread(spread) => {
                    if !self.should_include(&spread.directives)? {
                        continue;
                    }
                    let name = spread.fragment_name.as_str();
                    if !visited_fragments.insert(name) {
                        continue;
                    }
                    let Some(fragment) = self.fragments.get(name) else {
                        return Err(QueryError::introspection(format!(
                            "Unknown fragment \"{name}\"."
                        )));
                    };
                    let sub: Vec<&'exec Selection<'src, String>> =
                        fragment.selection_set.items.iter().collect();
                    self.collect_into(&sub, depth + 1, visited_fragments, grouped, key_to_idx)?;
                }
            }
        }
        Ok(())
    }

    fn should_include(&self, directives: &[Directive<'src, String>]) -> Result<bool> {
        for directive in directives {
            match directive.name.as_str() {
                "skip" => {
                    if self.required_directive_bool(directive, "if")? {
                        return Ok(false);
                    }
                }
                "include" => {
                    if !self.required_directive_bool(directive, "if")? {
                        return Ok(false);
                    }
                }
                other => {
                    return Err(QueryError::introspection(format!(
                        "Unknown directive \"@{other}\"."
                    )));
                }
            }
        }
        Ok(true)
    }

    fn required_directive_bool(
        &self,
        directive: &Directive<'src, String>,
        arg_name: &str,
    ) -> Result<bool> {
        let Some((_, raw)) = directive.arguments.iter().find(|(k, _)| k == arg_name) else {
            return Err(QueryError::introspection(format!(
                "Directive \"@{}\" argument \"{arg_name}\" of type \"Boolean!\" is required.",
                directive.name
            )));
        };
        match raw {
            AstValue::Boolean(b) => Ok(*b),
            AstValue::Variable(name) => match self.variables.get(name.as_str()) {
                Some(Some(JsonValue::Bool(b))) => Ok(*b),
                Some(_) => Err(QueryError::introspection(format!(
                    "Directive \"@{}\" argument \"{arg_name}\" must be a Boolean.",
                    directive.name
                ))),
                None => Err(QueryError::introspection(format!(
                    "Variable \"${name}\" is not defined."
                ))),
            },
            _ => Err(QueryError::introspection(format!(
                "Directive \"@{}\" argument \"{arg_name}\" must be a Boolean.",
                directive.name
            ))),
        }
    }

    pub(super) fn required_string_arg(
        &self,
        field: &Field<'src, String>,
        arg_name: &str,
    ) -> Result<String> {
        let Some((_, raw)) = field.arguments.iter().find(|(k, _)| k == arg_name) else {
            return Err(QueryError::introspection(format!(
                "Field \"{}\" argument \"{arg_name}\" of type \"String!\" is required.",
                field.name
            )));
        };
        match raw {
            AstValue::String(s) => Ok(s.clone()),
            AstValue::Variable(name) => match self.variables.get(name.as_str()) {
                Some(Some(JsonValue::String(s))) => Ok(s.clone()),
                Some(_) => Err(QueryError::introspection(format!(
                    "Field \"{}\" argument \"{arg_name}\" must be a String.",
                    field.name
                ))),
                None => Err(QueryError::introspection(format!(
                    "Variable \"${name}\" is not defined."
                ))),
            },
            _ => Err(QueryError::introspection(format!(
                "Field \"{}\" argument \"{arg_name}\" must be a String.",
                field.name
            ))),
        }
    }

    pub(super) fn optional_bool_arg(
        &self,
        field: &Field<'src, String>,
        arg_name: &str,
    ) -> Result<bool> {
        let Some((_, raw)) = field.arguments.iter().find(|(k, _)| k == arg_name) else {
            return Ok(false);
        };
        match raw {
            AstValue::Boolean(b) => Ok(*b),
            AstValue::Variable(name) => match self.variables.get(name.as_str()) {
                Some(Some(JsonValue::Bool(b))) => Ok(*b),
                Some(None) => Ok(false),
                Some(_) => Err(QueryError::introspection(format!(
                    "Field \"{}\" argument \"{arg_name}\" must be a Boolean.",
                    field.name
                ))),
                None => Err(QueryError::introspection(format!(
                    "Variable \"${name}\" is not defined."
                ))),
            },
            _ => Err(QueryError::introspection(format!(
                "Field \"{}\" argument \"{arg_name}\" must be a Boolean.",
                field.name
            ))),
        }
    }
}

pub(super) fn check_depth(depth: usize) -> Result<()> {
    if depth > MAX_INTROSPECTION_DEPTH {
        return Err(QueryError::introspection("Query is nested too deep."));
    }
    Ok(())
}

/// Memoized O(V + E) depth validation across selection sets and fragment spreads.
///
/// Computes each fragment's maximum remaining depth once so shared acyclic
/// fragment DAGs (e.g., a 30-level diamond) stay linear while still rejecting
/// any path whose depth exceeds `MAX_INTROSPECTION_DEPTH`.
fn validate_selection_depth<'doc>(
    selections: &[Selection<'doc, String>],
    fragments: &RapidHashMap<&'doc str, &'doc FragmentDefinition<'doc, String>>,
) -> Result<()> {
    let mut cache: RapidHashMap<&'doc str, usize> = RapidHashMap::new();
    let mut visiting: RapidHashSet<&'doc str> = RapidHashSet::new();
    let max_depth = selection_set_max_depth(selections, fragments, &mut cache, &mut visiting)?;
    check_depth(max_depth)
}

fn selection_set_max_depth<'doc>(
    selections: &[Selection<'doc, String>],
    fragments: &RapidHashMap<&'doc str, &'doc FragmentDefinition<'doc, String>>,
    cache: &mut RapidHashMap<&'doc str, usize>,
    visiting: &mut RapidHashSet<&'doc str>,
) -> Result<usize> {
    let mut max_depth = 0usize;
    for selection in selections {
        let branch = match selection {
            Selection::Field(field) => {
                if field.selection_set.items.is_empty() {
                    0
                } else {
                    1 + selection_set_max_depth(
                        &field.selection_set.items,
                        fragments,
                        cache,
                        visiting,
                    )?
                }
            }
            Selection::InlineFragment(fragment) => {
                1 + selection_set_max_depth(
                    &fragment.selection_set.items,
                    fragments,
                    cache,
                    visiting,
                )?
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.fragment_name.as_str();
                if let Some(&fragment) = fragments.get(name) {
                    1 + fragment_max_depth(fragment, fragments, cache, visiting)?
                } else {
                    0
                }
            }
        };
        check_depth(branch)?;
        if branch > max_depth {
            max_depth = branch;
        }
    }
    Ok(max_depth)
}

fn fragment_max_depth<'doc>(
    fragment: &'doc FragmentDefinition<'doc, String>,
    fragments: &RapidHashMap<&'doc str, &'doc FragmentDefinition<'doc, String>>,
    cache: &mut RapidHashMap<&'doc str, usize>,
    visiting: &mut RapidHashSet<&'doc str>,
) -> Result<usize> {
    let name = fragment.name.as_str();
    if let Some(&cached) = cache.get(name) {
        return Ok(cached);
    }
    if !visiting.insert(name) {
        return Err(QueryError::introspection(format!(
            "Cannot spread fragment \"{name}\" within itself."
        )));
    }
    let depth = selection_set_max_depth(&fragment.selection_set.items, fragments, cache, visiting)?;
    visiting.remove(name);
    cache.insert(name, depth);
    Ok(depth)
}

fn arguments_equal(
    left: &[(String, AstValue<'_, String>)],
    right: &[(String, AstValue<'_, String>)],
) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().all(|(name, value)| {
        right
            .iter()
            .find(|(other_name, _)| other_name == name)
            .is_some_and(|(_, other_value)| ast_values_equal(value, other_value))
    })
}

fn ast_values_equal(left: &AstValue<'_, String>, right: &AstValue<'_, String>) -> bool {
    match (left, right) {
        (AstValue::Variable(a), AstValue::Variable(b)) => a == b,
        (AstValue::Int(a), AstValue::Int(b)) => a.as_i64() == b.as_i64(),
        (AstValue::Float(a), AstValue::Float(b)) => a.to_bits() == b.to_bits(),
        (AstValue::String(a), AstValue::String(b)) => a == b,
        (AstValue::Boolean(a), AstValue::Boolean(b)) => a == b,
        (AstValue::Null, AstValue::Null) => true,
        (AstValue::Enum(a), AstValue::Enum(b)) => a == b,
        (AstValue::List(a), AstValue::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| ast_values_equal(x, y))
        }
        (AstValue::Object(a), AstValue::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|ov| ast_values_equal(v, ov)))
        }
        _ => false,
    }
}

fn reject_unknown_directive_args(
    directive: &Directive<'_, String>,
    allowed: &[&str],
) -> Result<()> {
    let mut seen: RapidHashSet<&str> = RapidHashSet::new();
    for (arg_name, _) in &directive.arguments {
        if !seen.insert(arg_name.as_str()) {
            return Err(QueryError::introspection(format!(
                "There can be only one argument named \"{arg_name}\"."
            )));
        }
        if !allowed.iter().any(|name| name == arg_name) {
            return Err(QueryError::introspection(format!(
                "Unknown argument \"{arg_name}\" on directive \"@{}\".",
                directive.name
            )));
        }
    }
    Ok(())
}
