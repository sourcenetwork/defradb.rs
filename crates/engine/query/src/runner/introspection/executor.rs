//! Pure-Rust GraphQL introspection query executor: parsing, validation, and field collection.

use std::rc::Rc;

use graphql_parser::query::{
    Definition, Directive, Field, FragmentDefinition, OperationDefinition, Selection, SelectionSet,
    Type, TypeCondition, Value as AstValue, VariableDefinition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};

use crate::error::{QueryError, Result};

use super::schema_builder::IntrospectionSchema;
use super::schema_model::{DirectiveDef, DirectiveLocation, FieldDef, TypeDef, TypeRef};

/// Maximum nesting depth (selections + fragment expansions), matching `async-graphql`'s default.
pub(super) const MAX_INTROSPECTION_DEPTH: usize = 32;

pub(super) type GroupedFields<'exec, 'src> = Vec<(String, Vec<&'exec Field<'src, String>>)>;

/// Execute an introspection query against a built schema (matching `async_graphql::Request::new`).
pub(crate) fn execute_introspection_query(
    schema: &IntrospectionSchema,
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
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

    let selected = if let Some(name) = operation_name {
        operations
            .iter()
            .copied()
            .find(|op| op_name(op) == Some(name))
            .ok_or_else(|| {
                QueryError::introspection(format!("Unknown operation named \"{name}\"."))
            })?
    } else {
        match operations.as_slice() {
            [] => return Err(QueryError::introspection("No operation found in query.")),
            [single] => *single,
            _ => {
                return Err(QueryError::introspection(
                    "Must provide operation name if query contains multiple operations.",
                ));
            }
        }
    };

    if operations.len() > 1 && operations.iter().any(|op| op_name(op).is_none()) {
        return Err(QueryError::introspection(
            "Anonymous operation must be named when document contains multiple operations.",
        ));
    }
    let mut used_fragments = RapidHashSet::new();
    let mut result = None;
    for operation in operations {
        let is_selected = std::ptr::eq(operation, selected);
        let (root_type_name, is_query_root, op_location, op_directives, var_defs, selection_set) =
            match operation {
                OperationDefinition::SelectionSet(set) => (
                    schema.query_type.as_str(),
                    true,
                    DirectiveLocation::Query,
                    &[][..],
                    &[][..],
                    set,
                ),
                OperationDefinition::Query(query_op) => (
                    schema.query_type.as_str(),
                    true,
                    DirectiveLocation::Query,
                    query_op.directives.as_slice(),
                    query_op.variable_definitions.as_slice(),
                    &query_op.selection_set,
                ),
                OperationDefinition::Mutation(mutation_op) => {
                    let root = schema.mutation_type.as_deref().ok_or_else(|| {
                        QueryError::introspection("Schema is not configured for mutations.")
                    })?;
                    (
                        root,
                        false,
                        DirectiveLocation::Mutation,
                        mutation_op.directives.as_slice(),
                        mutation_op.variable_definitions.as_slice(),
                        &mutation_op.selection_set,
                    )
                }
                OperationDefinition::Subscription(sub_op) => {
                    let root = schema.subscription_type.as_deref().ok_or_else(|| {
                        QueryError::introspection("Schema is not configured for subscriptions.")
                    })?;
                    (
                        root,
                        false,
                        DirectiveLocation::Subscription,
                        sub_op.directives.as_slice(),
                        sub_op.variable_definitions.as_slice(),
                        &sub_op.selection_set,
                    )
                }
            };
        let selections = &selection_set.items;

        validate_selection_depth(selections, &fragments)?;

        let operation_name = op_name(operation);
        let mut resolved_vars = resolve_variables(schema, var_defs)?;
        if let Some(variables) = variables.filter(|_| is_selected) {
            for def in var_defs {
                let name = def.name.as_str();
                if let Some(value) = variables.get(name) {
                    let resolved = resolved_vars.get_mut(name).expect("resolved declaration");
                    resolved.value = Some(value.clone());
                }
            }
        }
        let ctx = ExecContext {
            schema,
            fragments: &fragments,
            variables: &resolved_vars,
            operation_name,
        };

        let mut validated_fragments = RapidHashSet::new();
        let mut used_variables = RapidHashSet::new();
        ctx.validate_directives(op_directives, op_location, &mut used_variables)?;
        for definition in &document.definitions {
            if let Definition::Fragment(fragment) = definition {
                ctx.validate_directives(
                    &fragment.directives,
                    DirectiveLocation::FragmentDefinition,
                    &mut used_variables,
                )?;
            }
        }
        ctx.validate_selections(
            selections,
            root_type_name,
            &mut validated_fragments,
            &mut used_variables,
        )?;
        let mut conflict_validator = ConflictValidator::new(schema, &fragments);
        let root_id = conflict_validator.intern_selection_set(selection_set)?;
        conflict_validator.check_selection_set(root_id, root_type_name)?;

        for def in var_defs {
            if !used_variables.contains(def.name.as_str()) {
                return match operation_name {
                    Some(name) => Err(QueryError::introspection(format!(
                        "Variable \"${}\" is not used by operation \"{name}\".",
                        def.name
                    ))),
                    None => Err(QueryError::introspection(format!(
                        "Variable \"${}\" is not used.",
                        def.name
                    ))),
                };
            }
        }
        used_fragments.extend(validated_fragments.into_iter().map(str::to_owned));
        if !is_selected {
            continue;
        }
        result = Some((
            root_type_name,
            is_query_root,
            selections,
            var_defs,
            resolved_vars,
            operation_name,
        ));
    }
    for definition in &document.definitions {
        if let Definition::Fragment(fragment) = definition {
            if !used_fragments.contains(fragment.name.as_str()) {
                return Err(QueryError::introspection(format!(
                    "Fragment \"{}\" is never used.",
                    fragment.name
                )));
            }
        }
    }

    let (root_type_name, is_query_root, selections, var_defs, resolved_vars, operation_name) =
        result.ok_or_else(|| QueryError::introspection("No operation found in query."))?;
    for def in var_defs {
        let resolved = &resolved_vars[def.name.as_str()];
        if let Some(value) = variables.and_then(|values| values.get(&def.name)) {
            if !accepts_variable(schema, &resolved.ty, value) {
                return Err(QueryError::introspection(format!(
                    r#"Variable "${}" has an invalid value for type "{}"."#,
                    def.name,
                    resolved.ty.to_graphql_string()
                )));
            }
        }
        if resolved.value.is_none() && matches!(resolved.ty, TypeRef::NonNull(_)) {
            return Err(QueryError::introspection(format!(
                "Variable \"${}\" of required type was not provided.",
                def.name
            )));
        }
    }

    let ctx = ExecContext {
        schema,
        fragments: &fragments,
        variables: &resolved_vars,
        operation_name,
    };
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

struct ResolvedVar {
    ty: TypeRef,
    has_default: bool,
    value: Option<JsonValue>,
}

fn ast_type_to_type_ref(ty: &Type<'_, String>) -> TypeRef {
    match ty {
        Type::NamedType(name) => TypeRef::Named(name.clone()),
        Type::ListType(inner) => TypeRef::List(Box::new(ast_type_to_type_ref(inner))),
        Type::NonNullType(inner) => TypeRef::NonNull(Box::new(ast_type_to_type_ref(inner))),
    }
}

fn type_ref_compatible(
    var_type: &TypeRef,
    var_has_default: bool,
    expected: &TypeRef,
    arg_has_default: bool,
) -> bool {
    let effective_expected = match expected {
        TypeRef::NonNull(inner) if arg_has_default => inner.as_ref(),
        other => other,
    };
    let effective_var = if var_has_default && !matches!(var_type, TypeRef::NonNull(_)) {
        TypeRef::NonNull(Box::new(var_type.clone()))
    } else {
        var_type.clone()
    };
    type_ref_is_subtype(&effective_var, effective_expected)
}

fn type_ref_is_subtype(actual: &TypeRef, expected: &TypeRef) -> bool {
    match (actual, expected) {
        (TypeRef::NonNull(a), TypeRef::NonNull(e)) => type_ref_is_subtype(a, e),
        (TypeRef::NonNull(a), e) => type_ref_is_subtype(a, e),
        (_, TypeRef::NonNull(_)) => false,
        (TypeRef::List(a), TypeRef::List(e)) => type_ref_is_subtype(a, e),
        (TypeRef::Named(a), TypeRef::Named(e)) => a == e,
        _ => false,
    }
}

fn accepts_variable(schema: &IntrospectionSchema, ty: &TypeRef, value: &JsonValue) -> bool {
    match ty {
        TypeRef::NonNull(inner) => !value.is_null() && accepts_variable(schema, inner, value),
        _ if value.is_null() => true,
        TypeRef::List(inner) => match value {
            JsonValue::Array(items) => items
                .iter()
                .all(|item| accepts_variable(schema, inner, item)),
            _ => accepts_variable(schema, inner, value),
        },
        TypeRef::Named(name) => match schema.get_type(name) {
            Some(TypeDef::Scalar(_)) => match name.as_str() {
                TypeRef::BOOLEAN => value.is_boolean(),
                TypeRef::STRING => value.is_string(),
                TypeRef::INT => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
                TypeRef::FLOAT | "Float32" | "Float64" => value.is_number(),
                TypeRef::ID => value.is_string() || value.is_i64() || value.is_u64(),
                _ => true,
            },
            Some(TypeDef::Enum(def)) => value.as_str().is_some_and(|s| def.contains_value(s)),
            Some(TypeDef::InputObject(def)) => value.as_object().is_some_and(|entries| {
                entries.iter().all(|(key, v)| {
                    def.input_field(key)
                        .is_some_and(|field| accepts_variable(schema, &field.ty, v))
                }) && def.input_fields.iter().all(|field| {
                    !matches!(field.ty, TypeRef::NonNull(_))
                        || field.default_value.is_some()
                        || entries.contains_key(&field.name)
                })
            }),
            _ => false,
        },
    }
}

fn resolve_variables<'doc>(
    schema: &IntrospectionSchema,
    var_defs: &'doc [VariableDefinition<'_, String>],
) -> Result<RapidHashMap<&'doc str, ResolvedVar>> {
    let mut resolved = RapidHashMap::with_capacity(var_defs.len());
    for def in var_defs {
        let name = def.name.as_str();
        if resolved.contains_key(name) {
            return Err(QueryError::introspection(format!(
                "There can be only one variable named \"${name}\"."
            )));
        }
        let expected_type = ast_type_to_type_ref(&def.var_type);
        let concrete = expected_type.concrete_typename();
        let Some(type_def) = schema.get_type(concrete) else {
            return Err(QueryError::introspection(format!(
                "Unknown type \"{concrete}\""
            )));
        };
        if !type_def.is_input_type() {
            return Err(QueryError::introspection(format!(
                "Variable \"{name}\" cannot be of non-input type \"{}\"",
                expected_type.to_graphql_string()
            )));
        }
        if let Some(default_value) = &def.default_value {
            let mut validator = ValueValidator {
                schema,
                variables: None,
                used_variables: None,
                operation_name: None,
                context: ValueContext::DefaultValue,
            };
            validator.validate(default_value, &expected_type, name, false)?;
            let value = ast_value_to_json(default_value)?;
            resolved.insert(
                name,
                ResolvedVar {
                    ty: expected_type,
                    has_default: true,
                    value: Some(value),
                },
            );
        } else {
            resolved.insert(
                name,
                ResolvedVar {
                    ty: expected_type,
                    has_default: false,
                    value: None,
                },
            );
        }
    }

    Ok(resolved)
}

fn ast_value_to_json(value: &AstValue<'_, String>) -> Result<JsonValue> {
    match value {
        AstValue::Variable(name) => Err(QueryError::introspection(format!(
            "Variable \"${name}\" is not defined."
        ))),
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
                out.push(ast_value_to_json(item)?);
            }
            Ok(JsonValue::Array(out))
        }
        AstValue::Object(entries) => {
            let mut map = JsonMap::with_capacity(entries.len());
            for (k, v) in entries {
                map.insert(k.clone(), ast_value_to_json(v)?);
            }
            Ok(JsonValue::Object(map))
        }
    }
}

#[derive(Clone, Copy)]
enum ValueContext {
    Argument,
    DefaultValue,
}

impl ValueContext {
    fn invalid_value(self, path: &str, expected: &str) -> QueryError {
        match self {
            Self::Argument => QueryError::introspection(format!(
                "Invalid value for argument \"{path}\", expected type \"{expected}\"."
            )),
            Self::DefaultValue => QueryError::introspection(format!(
                "Invalid default value for argument: \"{path}\", expected type \"{expected}\""
            )),
        }
    }

    fn unknown_field(self, path: &str, field_name: &str, type_name: &str) -> QueryError {
        match self {
            Self::Argument => QueryError::introspection(format!(
                "Invalid value for argument \"{path}\", unknown field \"{field_name}\" of type \"{type_name}\"."
            )),
            Self::DefaultValue => QueryError::introspection(format!(
                "Invalid default value for argument: \"{path}\", unknown field \"{field_name}\" of type \"{type_name}\"."
            )),
        }
    }

    fn missing_field(self, path: &str, field_name: &str, type_name: &str) -> QueryError {
        match self {
            Self::Argument => QueryError::introspection(format!(
                "Invalid value for argument \"{path}\", missing required field \"{field_name}\" of type \"{type_name}\"."
            )),
            Self::DefaultValue => QueryError::introspection(format!(
                "Invalid default value for argument: \"{path}\", missing required field \"{field_name}\" of type \"{type_name}\"."
            )),
        }
    }
}

struct ValueValidator<'exec, 'used> {
    schema: &'exec IntrospectionSchema,
    variables: Option<&'exec RapidHashMap<&'exec str, ResolvedVar>>,
    used_variables: Option<&'used mut RapidHashSet<&'exec str>>,
    operation_name: Option<&'exec str>,
    context: ValueContext,
}

impl<'exec> ValueValidator<'exec, '_> {
    fn undefined_variable_error(&self, var_name: &str) -> QueryError {
        match self.operation_name {
            Some(op) => QueryError::introspection(format!(
                "Variable \"${var_name}\" is not defined by operation \"{op}\"."
            )),
            None => QueryError::introspection(format!("Variable \"${var_name}\" is not defined.")),
        }
    }

    fn validate<'src>(
        &mut self,
        value: &'exec AstValue<'src, String>,
        expected: &TypeRef,
        arg_path: &str,
        has_default: bool,
    ) -> Result<()> {
        if let AstValue::Variable(var_name) = value {
            let Some(variables) = self.variables else {
                return Err(self
                    .context
                    .invalid_value(arg_path, &expected.to_graphql_string()));
            };
            if let Some(used) = self.used_variables.as_deref_mut() {
                used.insert(var_name.as_str());
            }
            let Some(resolved) = variables.get(var_name.as_str()) else {
                return Err(self.undefined_variable_error(var_name));
            };
            if !type_ref_compatible(&resolved.ty, resolved.has_default, expected, has_default) {
                return Err(QueryError::introspection(format!(
                    "Variable \"${var_name}\" of type \"{}\" used in position expecting type \"{}\".",
                    resolved.ty.to_graphql_string(),
                    expected.to_graphql_string()
                )));
            }
            if matches!(expected, TypeRef::NonNull(_))
                && matches!(resolved.value, Some(JsonValue::Null))
            {
                return Err(self
                    .context
                    .invalid_value(arg_path, &expected.to_graphql_string()));
            }
            return Ok(());
        }

        let inner_expected = match expected {
            TypeRef::NonNull(inner) => {
                if matches!(value, AstValue::Null) {
                    return Err(self
                        .context
                        .invalid_value(arg_path, &expected.to_graphql_string()));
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
                        self.validate(item, elem, arg_path, false)?;
                    }
                    Ok(())
                }
                single => self.validate(single, elem, arg_path, false),
            },
            TypeRef::NonNull(_) => self.validate(value, inner_expected, arg_path, false),
            TypeRef::Named(type_name) => match self.schema.get_type(type_name) {
                Some(TypeDef::Scalar(_)) => match type_name.as_str() {
                    TypeRef::STRING => {
                        if !matches!(value, AstValue::String(_)) {
                            return Err(self.context.invalid_value(arg_path, type_name));
                        }
                        Ok(())
                    }
                    TypeRef::INT => {
                        if !matches!(value, AstValue::Int(_)) {
                            return Err(self.context.invalid_value(arg_path, type_name));
                        }
                        Ok(())
                    }
                    TypeRef::FLOAT | "Float32" | "Float64" => {
                        if !matches!(value, AstValue::Int(_) | AstValue::Float(_)) {
                            return Err(self.context.invalid_value(arg_path, type_name));
                        }
                        Ok(())
                    }
                    TypeRef::BOOLEAN => {
                        if !matches!(value, AstValue::Boolean(_)) {
                            return Err(self.context.invalid_value(arg_path, type_name));
                        }
                        Ok(())
                    }
                    TypeRef::ID => {
                        if !matches!(value, AstValue::String(_) | AstValue::Int(_)) {
                            return Err(self.context.invalid_value(arg_path, type_name));
                        }
                        Ok(())
                    }
                    _ => self.walk_custom_scalar(value, arg_path, type_name),
                },
                Some(TypeDef::Enum(enum_def)) => {
                    let valid = matches!(
                        value,
                        AstValue::Enum(ev) if enum_def.contains_value(ev)
                    );
                    if !valid {
                        return Err(self.context.invalid_value(arg_path, type_name));
                    }
                    Ok(())
                }
                Some(TypeDef::InputObject(input_obj)) => {
                    let AstValue::Object(entries) = value else {
                        return Err(self.context.invalid_value(arg_path, type_name));
                    };
                    for (field_name, field_value) in entries {
                        let Some(field_def) = input_obj.input_field(field_name) else {
                            return Err(self
                                .context
                                .unknown_field(arg_path, field_name, type_name));
                        };
                        let field_path = format!("{arg_path}.{field_name}");
                        self.validate(
                            field_value,
                            &field_def.ty,
                            &field_path,
                            field_def.default_value.is_some(),
                        )?;
                    }
                    for field_def in &input_obj.input_fields {
                        if matches!(field_def.ty, TypeRef::NonNull(_))
                            && field_def.default_value.is_none()
                            && !entries.contains_key(&field_def.name)
                        {
                            return Err(self.context.missing_field(
                                arg_path,
                                &field_def.name,
                                type_name,
                            ));
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            },
        }
    }

    fn walk_custom_scalar<'src>(
        &mut self,
        value: &'exec AstValue<'src, String>,
        arg_path: &str,
        type_name: &str,
    ) -> Result<()> {
        let mut stack = vec![value];
        while let Some(current) = stack.pop() {
            match current {
                AstValue::Variable(var_name) => {
                    let Some(variables) = self.variables else {
                        return Err(self.context.invalid_value(arg_path, type_name));
                    };
                    if let Some(used) = self.used_variables.as_deref_mut() {
                        used.insert(var_name.as_str());
                    }
                    if !variables.contains_key(var_name.as_str()) {
                        return Err(self.undefined_variable_error(var_name));
                    }
                }
                AstValue::List(items) => {
                    stack.extend(items.iter().rev());
                }
                AstValue::Object(entries) => {
                    stack.extend(entries.values().rev());
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
struct CanonSetId(usize);

#[derive(Hash, Eq, PartialEq, Ord, PartialOrd)]
enum CanonValue<'exec> {
    Variable(&'exec str),
    Int(Option<i64>),
    Float(u64),
    String(&'exec str),
    Boolean(bool),
    Null,
    Enum(&'exec str),
    List(Vec<CanonValue<'exec>>),
    Object(Vec<(&'exec str, CanonValue<'exec>)>),
}

impl<'exec> CanonValue<'exec> {
    fn from_ast(value: &'exec AstValue<'_, String>) -> Self {
        match value {
            AstValue::Variable(name) => Self::Variable(name.as_str()),
            AstValue::Int(n) => Self::Int(n.as_i64()),
            AstValue::Float(f) => Self::Float(f.to_bits()),
            AstValue::String(s) => Self::String(s.as_str()),
            AstValue::Boolean(b) => Self::Boolean(*b),
            AstValue::Null => Self::Null,
            AstValue::Enum(e) => Self::Enum(e.as_str()),
            AstValue::List(items) => Self::List(items.iter().map(Self::from_ast).collect()),
            AstValue::Object(entries) => Self::Object(
                entries
                    .iter()
                    .map(|(k, v)| (k.as_str(), Self::from_ast(v)))
                    .collect(),
            ),
        }
    }
}

#[derive(Hash, Eq, PartialEq, Ord, PartialOrd)]
struct CanonFieldKey<'exec> {
    response_key: &'exec str,
    name: &'exec str,
    args: Vec<(&'exec str, CanonValue<'exec>)>,
    sub_sets: Vec<CanonSetId>,
}

#[derive(Hash, Eq, PartialEq)]
struct CanonSetKey<'exec> {
    fields: Vec<CanonFieldKey<'exec>>,
    fragments: Vec<&'exec str>,
}

struct FieldBucket<'exec, 'src> {
    first: &'exec Field<'src, String>,
    sub_sets: Vec<CanonSetId>,
}

struct CanonSelectionSet<'exec, 'src> {
    fields: RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
    field_keys: Vec<&'exec str>,
    fragments: Vec<&'exec str>,
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
struct GroupId(usize);

/// The flattened leaf-only fields and non-leaf members of one sibling group.
struct SetGroup<'exec, 'src> {
    leaf_fields: RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
    leaf_keys: Vec<&'exec str>,
    non_leaf: Vec<CanonSetId>,
}

#[cfg(test)]
thread_local! {
    static LEAF_COLLECT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn reset_leaf_collect_calls() {
    LEAF_COLLECT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(super) fn leaf_collect_calls() -> usize {
    LEAF_COLLECT_CALLS.with(std::cell::Cell::get)
}

/// Pair-memoized GraphQL `OverlappingFieldsCanBeMerged` validator with bottom-up
/// structural `SelectionSet` interning and memoized leaf-only group collapse.
///
/// Repeated identical leaf or composite fields collapse to a single entry per
/// response key in O(N) time with O(1) pair-memo entries; transitively leaf-only
/// selection sets and fragments merge linearly once per sibling group and sibling
/// group pair; all non-leaf cross-set and fragment-DAG comparisons go through
/// canonical pair memoization, guaranteeing strictly polynomial worst-case work
/// on every fragment DAG.
struct ConflictValidator<'exec, 'src> {
    schema: &'exec IntrospectionSchema,
    fragments: &'exec RapidHashMap<&'exec str, &'exec FragmentDefinition<'src, String>>,
    ss_to_canon: RapidHashMap<usize, CanonSetId>,
    canon_interner: RapidHashMap<CanonSetKey<'exec>, CanonSetId>,
    sets: Vec<Rc<CanonSelectionSet<'exec, 'src>>>,
    leaf_only_cache: RapidHashMap<CanonSetId, bool>,
    groups: Vec<Rc<SetGroup<'exec, 'src>>>,
    group_ids: RapidHashMap<Vec<CanonSetId>, GroupId>,
    seen_group_pairs: RapidHashSet<(&'exec str, GroupId, GroupId)>,
    seen_selection_sets: RapidHashSet<(&'exec str, CanonSetId)>,
    seen_between_sets: RapidHashSet<(&'exec str, CanonSetId, CanonSetId)>,
    seen_fields_and_frag: RapidHashSet<(&'exec str, CanonSetId, CanonSetId)>,
}

impl<'exec, 'src> ConflictValidator<'exec, 'src> {
    fn new(
        schema: &'exec IntrospectionSchema,
        fragments: &'exec RapidHashMap<&'exec str, &'exec FragmentDefinition<'src, String>>,
    ) -> Self {
        Self {
            schema,
            fragments,
            ss_to_canon: RapidHashMap::new(),
            canon_interner: RapidHashMap::new(),
            sets: Vec::new(),
            leaf_only_cache: RapidHashMap::new(),
            groups: Vec::new(),
            group_ids: RapidHashMap::new(),
            seen_group_pairs: RapidHashSet::new(),
            seen_selection_sets: RapidHashSet::new(),
            seen_between_sets: RapidHashSet::new(),
            seen_fields_and_frag: RapidHashSet::new(),
        }
    }

    fn intern_selection_set(
        &mut self,
        selection_set: &'exec SelectionSet<'src, String>,
    ) -> Result<CanonSetId> {
        let ptr = std::ptr::from_ref(selection_set) as usize;
        if let Some(&id) = self.ss_to_canon.get(&ptr) {
            return Ok(id);
        }

        let mut fields: RapidHashMap<&'exec str, FieldBucket<'exec, 'src>> = RapidHashMap::new();
        let mut seen_subs_by_key: RapidHashMap<&'exec str, RapidHashSet<CanonSetId>> =
            RapidHashMap::new();
        let mut field_keys: Vec<&'exec str> = Vec::new();
        let mut fragments: Vec<&'exec str> = Vec::new();
        let mut seen_fragments: RapidHashSet<&'exec str> = RapidHashSet::new();

        let mut stack: Vec<&'exec Selection<'src, String>> =
            selection_set.items.iter().rev().collect();
        while let Some(selection) = stack.pop() {
            match selection {
                Selection::Field(field) => {
                    let sub_id = if field.selection_set.items.is_empty() {
                        None
                    } else {
                        Some(self.intern_selection_set(&field.selection_set)?)
                    };
                    let response_key = field.alias.as_deref().unwrap_or(field.name.as_str());
                    if let Some(bucket) = fields.get_mut(response_key) {
                        check_same_response_shape(bucket.first, field)?;
                        if let Some(id) = sub_id {
                            let seen_subs = seen_subs_by_key.entry(response_key).or_default();
                            if seen_subs.insert(id) {
                                bucket.sub_sets.push(id);
                            }
                        }
                    } else {
                        field_keys.push(response_key);
                        let sub_sets = if let Some(id) = sub_id {
                            let mut seen_subs = RapidHashSet::new();
                            seen_subs.insert(id);
                            seen_subs_by_key.insert(response_key, seen_subs);
                            vec![id]
                        } else {
                            Vec::new()
                        };
                        fields.insert(
                            response_key,
                            FieldBucket {
                                first: field,
                                sub_sets,
                            },
                        );
                    }
                }
                Selection::InlineFragment(fragment) => {
                    stack.extend(fragment.selection_set.items.iter().rev());
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.fragment_name.as_str();
                    if seen_fragments.insert(name) {
                        fragments.push(name);
                    }
                }
            }
        }

        let mut canon_fields: Vec<CanonFieldKey<'exec>> = field_keys
            .iter()
            .map(|&response_key| {
                let bucket = &fields[response_key];
                let mut args: Vec<(&'exec str, CanonValue<'exec>)> = bucket
                    .first
                    .arguments
                    .iter()
                    .map(|(k, v)| (k.as_str(), CanonValue::from_ast(v)))
                    .collect();
                args.sort_unstable_by_key(|(k, _)| *k);
                let mut sub_sets = bucket.sub_sets.clone();
                sub_sets.sort_unstable();
                CanonFieldKey {
                    response_key,
                    name: bucket.first.name.as_str(),
                    args,
                    sub_sets,
                }
            })
            .collect();
        canon_fields.sort_unstable_by_key(|f| f.response_key);

        let mut canon_fragments = fragments.clone();
        canon_fragments.sort_unstable();

        let key = CanonSetKey {
            fields: canon_fields,
            fragments: canon_fragments,
        };
        let id = if let Some(&existing) = self.canon_interner.get(&key) {
            existing
        } else {
            let new_id = CanonSetId(self.sets.len());
            self.sets.push(Rc::new(CanonSelectionSet {
                fields,
                field_keys,
                fragments,
            }));
            self.canon_interner.insert(key, new_id);
            new_id
        };
        self.ss_to_canon.insert(ptr, id);
        Ok(id)
    }

    fn unique_fragment_ids(&mut self, frag_names: &[&'exec str]) -> Result<Vec<CanonSetId>> {
        let mut out = Vec::new();
        let mut seen = RapidHashSet::new();
        for &name in frag_names {
            if let Some(fragment) = self.fragments.get(name) {
                let id = self.intern_selection_set(&fragment.selection_set)?;
                if seen.insert(id) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    fn is_leaf_only(&mut self, id: CanonSetId) -> Result<bool> {
        if let Some(&cached) = self.leaf_only_cache.get(&id) {
            return Ok(cached);
        }
        let set = Rc::clone(&self.sets[id.0]);
        let mut leaf_only = set.fields.values().all(|bucket| bucket.sub_sets.is_empty());
        if leaf_only && !set.fragments.is_empty() {
            let frag_ids = self.unique_fragment_ids(&set.fragments)?;
            for frag_id in frag_ids {
                if !self.is_leaf_only(frag_id)? {
                    leaf_only = false;
                    break;
                }
            }
        }
        self.leaf_only_cache.insert(id, leaf_only);
        Ok(leaf_only)
    }

    fn collect_leaf_only_fields(
        &mut self,
        id: CanonSetId,
        out: &mut RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
        out_keys: &mut Vec<&'exec str>,
        visited: &mut RapidHashSet<CanonSetId>,
    ) -> Result<()> {
        if !visited.insert(id) {
            return Ok(());
        }
        #[cfg(test)]
        LEAF_COLLECT_CALLS.with(|calls| calls.set(calls.get() + 1));
        let set = Rc::clone(&self.sets[id.0]);
        for &key in &set.field_keys {
            let src = &set.fields[key];
            if let Some(dst) = out.get(key) {
                check_same_response_shape(dst.first, src.first)?;
            } else {
                out_keys.push(key);
                out.insert(
                    key,
                    FieldBucket {
                        first: src.first,
                        sub_sets: Vec::new(),
                    },
                );
            }
        }
        if !set.fragments.is_empty() {
            let frag_ids = self.unique_fragment_ids(&set.fragments)?;
            for frag_id in frag_ids {
                self.collect_leaf_only_fields(frag_id, out, out_keys, visited)?;
            }
        }
        Ok(())
    }

    fn check_selection_set(&mut self, id: CanonSetId, parent_type: &'exec str) -> Result<()> {
        if !self.seen_selection_sets.insert((parent_type, id)) {
            return Ok(());
        }

        let set = Rc::clone(&self.sets[id.0]);
        let frag_ids = self.unique_fragment_ids(&set.fragments)?;

        for &key in &set.field_keys {
            let bucket = &set.fields[key];
            if bucket.sub_sets.is_empty() {
                continue;
            }
            if let Some(def) = self.schema.lookup_field(parent_type, &bucket.first.name) {
                let target_type = def.ty.concrete_typename();
                for &sub_id in &bucket.sub_sets {
                    self.check_selection_set(sub_id, target_type)?;
                }
                self.check_set_group(target_type, &bucket.sub_sets)?;
            }
        }

        if !set.field_keys.is_empty() {
            for &frag_id in &frag_ids {
                self.check_fields_and_fragment(parent_type, id, &set, frag_id)?;
            }
        }

        self.check_set_group(parent_type, &frag_ids)?;

        for &frag_id in &frag_ids {
            self.check_selection_set(frag_id, parent_type)?;
        }

        Ok(())
    }

    fn intern_group(&mut self, set_ids: &[CanonSetId]) -> Result<GroupId> {
        if let Some(&id) = self.group_ids.get(set_ids) {
            return Ok(id);
        }
        let mut leaf_fields: RapidHashMap<&'exec str, FieldBucket<'exec, 'src>> =
            RapidHashMap::new();
        let mut leaf_keys: Vec<&'exec str> = Vec::new();
        let mut visited_leaf = RapidHashSet::new();
        let mut non_leaf: Vec<CanonSetId> = Vec::new();
        for &id in set_ids {
            if self.is_leaf_only(id)? {
                self.collect_leaf_only_fields(
                    id,
                    &mut leaf_fields,
                    &mut leaf_keys,
                    &mut visited_leaf,
                )?;
            } else {
                non_leaf.push(id);
            }
        }
        let id = GroupId(self.groups.len());
        self.groups.push(Rc::new(SetGroup {
            leaf_fields,
            leaf_keys,
            non_leaf,
        }));
        self.group_ids.insert(set_ids.to_vec(), id);
        Ok(id)
    }

    /// Validates pairwise consistency among a set of sibling selection sets or fragments.
    ///
    /// Transitively leaf-only sets cannot recurse into composite children, so
    /// they collapse linearly into one memoized map per group and compare once
    /// against each non-leaf set; non-leaf pairs use memoized `check_between_sets`.
    fn check_set_group(&mut self, parent_type: &'exec str, set_ids: &[CanonSetId]) -> Result<()> {
        if set_ids.len() < 2 {
            return Ok(());
        }
        let group_id = self.intern_group(set_ids)?;
        let group = Rc::clone(&self.groups[group_id.0]);

        if !group.leaf_keys.is_empty() && !group.non_leaf.is_empty() {
            let mut visited_frags = RapidHashSet::new();
            for &other_id in &group.non_leaf {
                self.check_raw_fields_and_fragment(
                    parent_type,
                    &group.leaf_fields,
                    &group.leaf_keys,
                    other_id,
                    &mut visited_frags,
                )?;
            }
        }

        for i in 0..group.non_leaf.len() {
            for j in (i + 1)..group.non_leaf.len() {
                self.check_between_sets(parent_type, group.non_leaf[i], group.non_leaf[j])?;
            }
        }

        Ok(())
    }

    /// Validates pairwise consistency across two sibling groups (cross-bucket
    /// composite sub-selections or cross-set fragment spreads).
    fn check_set_group_pair(
        &mut self,
        parent_type: &'exec str,
        left_ids: &[CanonSetId],
        right_ids: &[CanonSetId],
    ) -> Result<()> {
        if left_ids.is_empty() || right_ids.is_empty() {
            return Ok(());
        }
        if left_ids.len() == 1 && right_ids.len() == 1 {
            return self.check_between_sets(parent_type, left_ids[0], right_ids[0]);
        }

        let left_group_id = self.intern_group(left_ids)?;
        let right_group_id = self.intern_group(right_ids)?;
        let (lo, hi) = if left_group_id <= right_group_id {
            (left_group_id, right_group_id)
        } else {
            (right_group_id, left_group_id)
        };
        if !self.seen_group_pairs.insert((parent_type, lo, hi)) {
            return Ok(());
        }
        let left = Rc::clone(&self.groups[left_group_id.0]);
        let right = Rc::clone(&self.groups[right_group_id.0]);

        if !left.leaf_keys.is_empty() && !right.leaf_keys.is_empty() {
            self.check_field_maps(
                parent_type,
                &left.leaf_fields,
                &left.leaf_keys,
                &right.leaf_fields,
                &right.leaf_keys,
            )?;
        }
        if !left.leaf_keys.is_empty() && !right.non_leaf.is_empty() {
            let mut visited = RapidHashSet::new();
            for &r_id in &right.non_leaf {
                self.check_raw_fields_and_fragment(
                    parent_type,
                    &left.leaf_fields,
                    &left.leaf_keys,
                    r_id,
                    &mut visited,
                )?;
            }
        }
        if !right.leaf_keys.is_empty() && !left.non_leaf.is_empty() {
            let mut visited = RapidHashSet::new();
            for &l_id in &left.non_leaf {
                self.check_raw_fields_and_fragment(
                    parent_type,
                    &right.leaf_fields,
                    &right.leaf_keys,
                    l_id,
                    &mut visited,
                )?;
            }
        }
        for &l_id in &left.non_leaf {
            for &r_id in &right.non_leaf {
                self.check_between_sets(parent_type, l_id, r_id)?;
            }
        }

        Ok(())
    }

    fn check_between_sets(
        &mut self,
        parent_type: &'exec str,
        id1: CanonSetId,
        id2: CanonSetId,
    ) -> Result<()> {
        if id1 == id2 {
            return Ok(());
        }
        let (lo, hi) = if id1 < id2 { (id1, id2) } else { (id2, id1) };
        if !self.seen_between_sets.insert((parent_type, lo, hi)) {
            return Ok(());
        }

        let left = Rc::clone(&self.sets[id1.0]);
        let right = Rc::clone(&self.sets[id2.0]);

        self.check_field_maps(
            parent_type,
            &left.fields,
            &left.field_keys,
            &right.fields,
            &right.field_keys,
        )?;

        let left_frags = self.unique_fragment_ids(&left.fragments)?;
        let right_frags = self.unique_fragment_ids(&right.fragments)?;

        if !left.field_keys.is_empty() {
            for &frag2 in &right_frags {
                self.check_fields_and_fragment(parent_type, id1, &left, frag2)?;
            }
        }
        if !right.field_keys.is_empty() {
            for &frag1 in &left_frags {
                self.check_fields_and_fragment(parent_type, id2, &right, frag1)?;
            }
        }
        self.check_set_group_pair(parent_type, &left_frags, &right_frags)?;

        Ok(())
    }

    fn check_fields_and_fragment(
        &mut self,
        parent_type: &'exec str,
        owner_id: CanonSetId,
        fields_owner: &Rc<CanonSelectionSet<'exec, 'src>>,
        frag_id: CanonSetId,
    ) -> Result<()> {
        if !self
            .seen_fields_and_frag
            .insert((parent_type, owner_id, frag_id))
        {
            return Ok(());
        }
        let frag = Rc::clone(&self.sets[frag_id.0]);
        self.check_field_maps(
            parent_type,
            &fields_owner.fields,
            &fields_owner.field_keys,
            &frag.fields,
            &frag.field_keys,
        )?;

        let nested_frags = self.unique_fragment_ids(&frag.fragments)?;
        for &nested_id in &nested_frags {
            self.check_fields_and_fragment(parent_type, owner_id, fields_owner, nested_id)?;
        }
        Ok(())
    }

    fn check_raw_fields_and_fragment(
        &mut self,
        parent_type: &'exec str,
        fields: &RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
        field_keys: &[&'exec str],
        frag_id: CanonSetId,
        visited_frags: &mut RapidHashSet<CanonSetId>,
    ) -> Result<()> {
        if !visited_frags.insert(frag_id) {
            return Ok(());
        }
        let frag = Rc::clone(&self.sets[frag_id.0]);
        self.check_field_maps(
            parent_type,
            fields,
            field_keys,
            &frag.fields,
            &frag.field_keys,
        )?;

        let nested_frags = self.unique_fragment_ids(&frag.fragments)?;
        for &nested_id in &nested_frags {
            self.check_raw_fields_and_fragment(
                parent_type,
                fields,
                field_keys,
                nested_id,
                visited_frags,
            )?;
        }
        Ok(())
    }

    fn check_field_maps(
        &mut self,
        parent_type: &'exec str,
        left_fields: &RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
        left_keys: &[&'exec str],
        right_fields: &RapidHashMap<&'exec str, FieldBucket<'exec, 'src>>,
        right_keys: &[&'exec str],
    ) -> Result<()> {
        if left_keys.len() <= right_keys.len() {
            for &key in left_keys {
                let Some(right_bucket) = right_fields.get(key) else {
                    continue;
                };
                self.check_bucket_pair(parent_type, &left_fields[key], right_bucket)?;
            }
        } else {
            for &key in right_keys {
                let Some(left_bucket) = left_fields.get(key) else {
                    continue;
                };
                self.check_bucket_pair(parent_type, left_bucket, &right_fields[key])?;
            }
        }
        Ok(())
    }

    fn check_bucket_pair(
        &mut self,
        parent_type: &'exec str,
        left_bucket: &FieldBucket<'exec, 'src>,
        right_bucket: &FieldBucket<'exec, 'src>,
    ) -> Result<()> {
        check_same_response_shape(left_bucket.first, right_bucket.first)?;
        if left_bucket.sub_sets.is_empty() || right_bucket.sub_sets.is_empty() {
            return Ok(());
        }
        if let Some(def) = self
            .schema
            .lookup_field(parent_type, &left_bucket.first.name)
        {
            let target_type = def.ty.concrete_typename();
            self.check_set_group_pair(target_type, &left_bucket.sub_sets, &right_bucket.sub_sets)?;
        }
        Ok(())
    }
}

fn check_same_response_shape(left: &Field<'_, String>, right: &Field<'_, String>) -> Result<()> {
    let response_key = left.alias.as_deref().unwrap_or(left.name.as_str());
    if left.name != right.name {
        return Err(QueryError::introspection(format!(
            "Fields \"{response_key}\" conflict because \"{}\" and \"{}\" are different fields.",
            left.name, right.name
        )));
    }
    if !arguments_equal(&left.arguments, &right.arguments) {
        return Err(QueryError::introspection(format!(
            "Fields \"{response_key}\" conflict because they have differing arguments."
        )));
    }
    Ok(())
}

pub(super) struct ExecContext<'exec, 'src> {
    pub(super) schema: &'exec IntrospectionSchema,
    fragments: &'exec RapidHashMap<&'exec str, &'exec FragmentDefinition<'src, String>>,
    variables: &'exec RapidHashMap<&'exec str, ResolvedVar>,
    operation_name: Option<&'exec str>,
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
                    self.validate_directives(
                        &field.directives,
                        DirectiveLocation::Field,
                        used_variables,
                    )?;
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
                                "Field \"{}\" must not have a selection since type \"{target_type_name}\" has no subfields.",
                                field.name
                            )));
                        }
                    } else {
                        if field.selection_set.items.is_empty() {
                            return Err(QueryError::introspection(format!(
                                "Field \"{}\" of type \"{target_type_name}\" must have a selection of subfields.",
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
                    self.validate_directives(
                        &fragment.directives,
                        DirectiveLocation::InlineFragment,
                        used_variables,
                    )?;
                    let next_parent = match &fragment.type_condition {
                        Some(TypeCondition::On(cond)) => {
                            if self.schema.get_type(cond).is_none() {
                                return Err(QueryError::introspection(format!(
                                    "Unknown type \"{cond}\"."
                                )));
                            }
                            if !matches!(self.schema.get_type(cond), Some(TypeDef::Object(_))) {
                                return Err(QueryError::introspection(format!(
                                    "Fragment cannot condition non composite type \"{cond}\""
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
                    self.validate_directives(
                        &spread.directives,
                        DirectiveLocation::FragmentSpread,
                        used_variables,
                    )?;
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
                    if !matches!(self.schema.get_type(cond), Some(TypeDef::Object(_))) {
                        return Err(QueryError::introspection(format!(
                            "Fragment cannot condition non composite type \"{cond}\""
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
        location: DirectiveLocation,
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        let mut seen: RapidHashSet<&str> = RapidHashSet::new();
        for directive in directives {
            let name = directive.name.as_str();
            let Some(def) = self.schema.get_directive(name) else {
                return Err(QueryError::introspection(format!(
                    "Unknown directive \"{name}\""
                )));
            };
            if !def.locations.contains(&location) {
                return Err(QueryError::introspection(format!(
                    "Directive \"{name}\" may not be used on \"{}\"",
                    location.as_str()
                )));
            }
            if !def.is_repeatable && !seen.insert(name) {
                return Err(QueryError::introspection(format!(
                    "Duplicate directive \"{name}\""
                )));
            }
            self.validate_directive_args(directive, def, used_variables)?;
        }
        Ok(())
    }

    fn validate_directive_args(
        &self,
        directive: &'exec Directive<'src, String>,
        def: &DirectiveDef,
        used_variables: &mut RapidHashSet<&'exec str>,
    ) -> Result<()> {
        let mut seen_args: RapidHashSet<&str> = RapidHashSet::new();
        for (arg_name, raw_value) in &directive.arguments {
            if !seen_args.insert(arg_name.as_str()) {
                return Err(QueryError::introspection(format!(
                    "There can be only one argument named \"{arg_name}\"."
                )));
            }
            let Some(arg_def) = def.arg(arg_name) else {
                return Err(QueryError::introspection(format!(
                    "Unknown argument \"{arg_name}\" on directive \"@{}\".",
                    directive.name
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
                    "Directive \"@{}\" argument \"{}\" of type \"{}\" is required but not provided.",
                    directive.name,
                    arg_def.name,
                    arg_def.ty.to_graphql_string()
                )));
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
                    "Field \"{}\" argument \"{}\" of type \"{}\" is required but not provided.",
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
        let mut validator = ValueValidator {
            schema: self.schema,
            variables: Some(self.variables),
            used_variables: Some(used_variables),
            operation_name: self.operation_name,
            context: ValueContext::Argument,
        };
        validator.validate(value, expected, arg_name, has_default)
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
                        check_same_response_shape(existing, field)?;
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
                        "Unknown directive \"{other}\""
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
                "Directive \"@{}\" argument \"{arg_name}\" of type \"Boolean!\" is required but not provided.",
                directive.name
            )));
        };
        match raw {
            AstValue::Boolean(b) => Ok(*b),
            AstValue::Variable(name) => match self.variables.get(name.as_str()) {
                Some(ResolvedVar {
                    value: Some(JsonValue::Bool(b)),
                    ..
                }) => Ok(*b),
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
                "Field \"{}\" argument \"{arg_name}\" of type \"String!\" is required but not provided.",
                field.name
            )));
        };
        match raw {
            AstValue::String(s) => Ok(s.clone()),
            AstValue::Variable(name) => match self.variables.get(name.as_str()) {
                Some(ResolvedVar {
                    value: Some(JsonValue::String(s)),
                    ..
                }) => Ok(s.clone()),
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
                Some(ResolvedVar {
                    value: Some(JsonValue::Bool(b)),
                    ..
                }) => Ok(*b),
                Some(ResolvedVar { value: None, .. }) => Ok(false),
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

/// Iterative memoized O(V + E) depth validation across selection sets and fragment spreads.
///
/// Uses an explicit stack and rejects any descent past `MAX_INTROSPECTION_DEPTH`
/// before pushing a child frame, so long fragment chains cannot overflow the worker
/// stack while shared acyclic fragment DAGs (e.g., a 30-level diamond) stay linear.
fn validate_selection_depth<'doc>(
    selections: &[Selection<'doc, String>],
    fragments: &RapidHashMap<&'doc str, &'doc FragmentDefinition<'doc, String>>,
) -> Result<()> {
    struct Frame<'a, 'doc> {
        items: &'a [Selection<'doc, String>],
        index: usize,
        depth: usize,
        max_child: usize,
        fragment_name: Option<&'doc str>,
    }

    let mut cache: RapidHashMap<&'doc str, usize> = RapidHashMap::new();
    let mut visiting: RapidHashSet<&'doc str> = RapidHashSet::new();
    let mut stack = vec![Frame {
        items: selections,
        index: 0,
        depth: 0,
        max_child: 0,
        fragment_name: None,
    }];

    while let Some(frame) = stack.last_mut() {
        if frame.index < frame.items.len() {
            let selection = &frame.items[frame.index];
            frame.index += 1;
            let parent_depth = frame.depth;
            match selection {
                Selection::Field(field) => {
                    if !field.selection_set.items.is_empty() {
                        let next_depth = parent_depth + 1;
                        check_depth(next_depth)?;
                        stack.push(Frame {
                            items: &field.selection_set.items,
                            index: 0,
                            depth: next_depth,
                            max_child: 0,
                            fragment_name: None,
                        });
                    }
                }
                Selection::InlineFragment(fragment) => {
                    let next_depth = parent_depth + 1;
                    check_depth(next_depth)?;
                    stack.push(Frame {
                        items: &fragment.selection_set.items,
                        index: 0,
                        depth: next_depth,
                        max_child: 0,
                        fragment_name: None,
                    });
                }
                Selection::FragmentSpread(spread) => {
                    let spread_name = spread.fragment_name.as_str();
                    if let Some(&cached) = cache.get(spread_name) {
                        let branch = 1 + cached;
                        check_depth(parent_depth + branch)?;
                        if branch > frame.max_child {
                            frame.max_child = branch;
                        }
                    } else if let Some(&fragment) = fragments.get(spread_name) {
                        let name = fragment.name.as_str();
                        if !visiting.insert(name) {
                            return Err(QueryError::introspection(format!(
                                "Cannot spread fragment \"{name}\" within itself."
                            )));
                        }
                        let next_depth = parent_depth + 1;
                        check_depth(next_depth)?;
                        stack.push(Frame {
                            items: &fragment.selection_set.items,
                            index: 0,
                            depth: next_depth,
                            max_child: 0,
                            fragment_name: Some(name),
                        });
                    }
                }
            }
        } else {
            let finished = stack.pop().expect("frame present");
            if let Some(name) = finished.fragment_name {
                visiting.remove(name);
                cache.insert(name, finished.max_child);
            }
            if let Some(parent) = stack.last_mut() {
                let branch = 1 + finished.max_child;
                check_depth(parent.depth + branch)?;
                if branch > parent.max_child {
                    parent.max_child = branch;
                }
            } else {
                check_depth(finished.max_child)?;
            }
        }
    }
    Ok(())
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
