//! Validated GraphQL introspection schema and builder.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};

use crate::error::{QueryError, Result};

use super::builtins;
use super::schema_model::{DirectiveDef, FieldDef, TypeDef};

/// An immutable GraphQL schema used for introspection and variable-position validation.
#[derive(Debug)]
pub struct IntrospectionSchema {
    pub(crate) query_type: String,
    pub(crate) mutation_type: Option<String>,
    pub(crate) subscription_type: Option<String>,
    pub(crate) description: &'static str,
    pub(crate) types: BTreeMap<String, TypeDef>,
    pub(crate) directives: BTreeMap<String, DirectiveDef>,
    schema_meta_field: FieldDef,
    type_meta_field: FieldDef,
    typename_meta_field: FieldDef,
}

impl IntrospectionSchema {
    pub(crate) fn build(
        query: &str,
        mutation: Option<&str>,
        subscription: Option<&str>,
    ) -> SchemaBuilder {
        SchemaBuilder::new(query, mutation, subscription)
    }

    #[cfg(test)]
    pub(crate) fn query_type(&self) -> &str {
        &self.query_type
    }

    pub(crate) fn get_type(&self, name: &str) -> Option<&TypeDef> {
        self.types.get(name)
    }

    pub(crate) fn get_directive(&self, name: &str) -> Option<&DirectiveDef> {
        self.directives.get(name)
    }

    /// Look up a field on `type_name`, including the GraphQL meta-fields
    /// (`__schema`, `__type` on the query root, and `__typename` on any object type).
    pub(crate) fn lookup_field(&self, type_name: &str, field_name: &str) -> Option<&FieldDef> {
        let ty = self.types.get(type_name)?;
        if type_name == self.query_type {
            match field_name {
                "__schema" => return Some(&self.schema_meta_field),
                "__type" => return Some(&self.type_meta_field),
                _ => {}
            }
        }
        if field_name == "__typename" && matches!(ty, TypeDef::Object(_)) {
            return Some(&self.typename_meta_field);
        }
        ty.field_by_name(field_name)
    }
}

/// Builder that validates types and prunes unreachable types from the type graph.
pub(crate) struct SchemaBuilder {
    query_type: String,
    mutation_type: Option<String>,
    subscription_type: Option<String>,
    types: BTreeMap<String, TypeDef>,
    directives: BTreeMap<String, DirectiveDef>,
}

impl SchemaBuilder {
    pub(crate) fn new(query: &str, mutation: Option<&str>, subscription: Option<&str>) -> Self {
        Self {
            query_type: query.to_string(),
            mutation_type: mutation.map(str::to_string),
            subscription_type: subscription.map(str::to_string),
            types: BTreeMap::new(),
            directives: BTreeMap::new(),
        }
    }

    pub(crate) fn register<T>(mut self, ty: T) -> Self
    where
        T: Into<TypeDef>,
    {
        let ty = ty.into();
        self.types.insert(ty.name().to_string(), ty);
        self
    }

    pub(crate) fn finish(mut self) -> Result<Arc<IntrospectionSchema>> {
        for scalar in builtins::builtin_scalars() {
            self.types
                .entry(scalar.name.clone())
                .or_insert(TypeDef::Scalar(scalar));
        }
        for ty in builtins::introspection_types() {
            self.types.insert(ty.name().to_string(), ty);
        }
        for directive in builtins::builtin_directives() {
            self.directives.insert(directive.name.clone(), directive);
        }

        let mut queue = VecDeque::new();
        let mut reachable = RapidHashSet::new();

        let enqueue =
            |name: &str, queue: &mut VecDeque<String>, reachable: &mut RapidHashSet<String>| {
                if reachable.insert(name.to_string()) {
                    queue.push_back(name.to_string());
                }
            };

        if !self.types.contains_key(&self.query_type) {
            return Err(QueryError::introspection(format!(
                "missing query root type: {}",
                self.query_type
            )));
        }
        enqueue(&self.query_type, &mut queue, &mut reachable);

        if let Some(ref mutation) = self.mutation_type {
            if !self.types.contains_key(mutation) {
                return Err(QueryError::introspection(format!(
                    "missing mutation root type: {mutation}"
                )));
            }
            enqueue(mutation, &mut queue, &mut reachable);
        }
        if let Some(ref subscription) = self.subscription_type {
            if !self.types.contains_key(subscription) {
                return Err(QueryError::introspection(format!(
                    "missing subscription root type: {subscription}"
                )));
            }
            enqueue(subscription, &mut queue, &mut reachable);
        }

        for directive in self.directives.values() {
            for arg in &directive.args {
                enqueue(arg.ty.concrete_typename(), &mut queue, &mut reachable);
            }
        }
        for name in builtins::INTROSPECTION_TYPE_NAMES {
            enqueue(name, &mut queue, &mut reachable);
        }

        while let Some(name) = queue.pop_front() {
            let Some(ty) = self.types.get(&name) else {
                return Err(QueryError::introspection(format!(
                    "unknown type referenced in schema: {name}"
                )));
            };
            match ty {
                TypeDef::Object(obj) => {
                    for field in &obj.fields {
                        enqueue(field.ty.concrete_typename(), &mut queue, &mut reachable);
                        for arg in &field.args {
                            enqueue(arg.ty.concrete_typename(), &mut queue, &mut reachable);
                        }
                    }
                }
                TypeDef::InputObject(input_obj) => {
                    for field in &input_obj.input_fields {
                        let target_name = field.ty.concrete_typename();
                        let Some(target) = self.types.get(target_name) else {
                            return Err(QueryError::introspection(format!(
                                "unknown type referenced in input object {}: {target_name}",
                                input_obj.name
                            )));
                        };
                        if !target.is_input_type() {
                            return Err(QueryError::introspection(format!(
                                "field \"{}.{}\" has non-input type \"{}\"",
                                input_obj.name, field.name, target_name
                            )));
                        }
                        enqueue(target_name, &mut queue, &mut reachable);
                    }
                }
                TypeDef::Scalar(_) | TypeDef::Enum(_) => {}
            }
        }

        self.types.retain(|name, _| reachable.contains(name));

        Ok(Arc::new(IntrospectionSchema {
            query_type: self.query_type,
            mutation_type: self.mutation_type,
            subscription_type: self.subscription_type,
            description: builtins::SCHEMA_DESCRIPTION,
            types: self.types,
            directives: self.directives,
            schema_meta_field: builtins::schema_meta_field(),
            type_meta_field: builtins::type_meta_field(),
            typename_meta_field: builtins::typename_meta_field(),
        }))
    }
}
