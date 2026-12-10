use graphql_parser::query::{
    Definition, Directive, Document, FragmentDefinition, OperationDefinition, Selection, Type,
    TypeCondition, Value, VariableDefinition,
};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, FieldKind, ScalarArrayKind, ScalarKind};
use std::sync::Arc;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;

pub(crate) fn check<'document, 'source>(
    document: &'document Document<'source, String>,
    collections: &[Arc<CollectionVersion>],
    limits: QueryLimits,
) -> Result<()> {
    let fragments = document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Fragment(fragment) => Some((fragment.name.as_str(), fragment)),
            Definition::Operation(_) => None,
        })
        .collect::<RapidHashMap<_, _>>();
    super::check_fragment_cycles(&document.definitions)?;
    check_fragment_depth(
        &document.definitions,
        &fragments,
        limits.max_fragment_nesting,
    )?;

    let positions = Positions::new(collections);
    for definition in &document.definitions {
        let Definition::Operation(operation) = definition else {
            continue;
        };
        let (variables, selections, directives, root) = match operation {
            OperationDefinition::Query(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Query",
            ),
            OperationDefinition::Mutation(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Mutation",
            ),
            OperationDefinition::Subscription(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Subscription",
            ),
            OperationDefinition::SelectionSet(_) => continue,
        };
        if variables.is_empty() {
            continue;
        }
        let walk = Walk {
            positions: &positions,
            variables,
            fragments: &fragments,
            max_fragment_nesting: limits.max_fragment_nesting,
        };
        walk.directives(directives)?;
        walk.selections(selections, root)?;
    }
    Ok(())
}

fn check_fragment_depth<'document, 'source>(
    definitions: &'document [Definition<'source, String>],
    fragments: &RapidHashMap<&'document str, &'document FragmentDefinition<'source, String>>,
    max_nesting: usize,
) -> Result<()> {
    for definition in definitions {
        let Definition::Operation(operation) = definition else {
            continue;
        };
        let selections = match operation {
            OperationDefinition::Query(operation) => &operation.selection_set,
            OperationDefinition::Mutation(operation) => &operation.selection_set,
            OperationDefinition::Subscription(operation) => &operation.selection_set,
            OperationDefinition::SelectionSet(selection_set) => selection_set,
        };
        let mut pending = vec![(selections, 0usize)];
        while let Some((selections, depth)) = pending.pop() {
            for selection in &selections.items {
                match selection {
                    Selection::FragmentSpread(spread) => {
                        let next = depth + 1;
                        if next > max_nesting {
                            return Err(fragment_depth_error(max_nesting));
                        }
                        if let Some(fragment) = fragments.get(spread.fragment_name.as_str()) {
                            pending.push((&fragment.selection_set, next));
                        }
                    }
                    Selection::InlineFragment(fragment) => {
                        let next = depth + 1;
                        if next > max_nesting {
                            return Err(fragment_depth_error(max_nesting));
                        }
                        pending.push((&fragment.selection_set, next));
                    }
                    Selection::Field(field) => pending.push((&field.selection_set, depth)),
                }
            }
        }
    }
    Ok(())
}

fn fragment_depth_error(max_nesting: usize) -> QueryError {
    QueryError::introspection(format!(
        "The recursion depth of the query cannot be greater than `{max_nesting}`"
    ))
}

struct Positions<'a> {
    collections: RapidHashMap<&'a str, &'a CollectionVersion>,
    id_to_name: RapidHashMap<String, String>,
}

impl<'a> Positions<'a> {
    fn new(collections: &'a [Arc<CollectionVersion>]) -> Self {
        let collections = collections
            .iter()
            .map(|collection| (collection.name.as_str(), collection.as_ref()))
            .collect::<RapidHashMap<_, _>>();
        let mut id_to_name = collections
            .values()
            .map(|collection| (collection.collection_id.clone(), collection.name.clone()))
            .collect::<RapidHashMap<_, _>>();
        for collection in collections.values() {
            if !collection.version_id.is_empty() {
                id_to_name
                    .entry(collection.version_id.clone())
                    .or_insert_with(|| collection.name.clone());
            }
            if let Some(set) = &collection.collection_set {
                id_to_name.insert(set.relative_id.to_string(), collection.name.clone());
            }
        }
        Self {
            collections,
            id_to_name,
        }
    }

    fn field(&self, parent: &str, name: &str) -> Option<FieldPosition> {
        match parent {
            "Query" => self.query_field(name),
            "Mutation" => self.mutation_field(name),
            "Subscription" => self.subscription_field(name),
            "Commit" if matches!(name, "heads" | "links") => Some(FieldPosition {
                return_type: Some("Commit".to_string()),
                args: vec![
                    ("cid".into(), "[ID!]".into()),
                    ("docID".into(), "[ID!]".into()),
                    ("filter".into(), "CommitsFilterArg".into()),
                    ("groupBy".into(), "[commitFields!]".into()),
                    ("order".into(), "[commitsOrderArg]".into()),
                ],
            }),
            "Commit" if name == "GROUP" => Some(FieldPosition {
                return_type: Some("Commit".into()),
                args: vec![],
            }),
            "Commit" if name == "signature" => Some(FieldPosition {
                return_type: Some("Signature".into()),
                args: vec![],
            }),
            "Commit" if matches!(name, "COUNT" | "SUM" | "AVG" | "MIN" | "MAX") => {
                let field_type = if name == "COUNT" {
                    "commitCountFieldArg"
                } else {
                    "commitNumericFieldArg"
                };
                Some(FieldPosition {
                    return_type: None,
                    args: vec![("field".into(), field_type.into())],
                })
            }
            _ => self
                .collections
                .get(parent)
                .and_then(|collection| self.collection_field(collection, name)),
        }
    }

    fn query_field(&self, name: &str) -> Option<FieldPosition> {
        if let Some(collection) = self.collections.get(name) {
            return Some(FieldPosition {
                return_type: Some(collection.name.clone()),
                args: select_args(&collection.name),
            });
        }
        match name {
            "_commits" => Some(FieldPosition {
                return_type: Some("Commit".to_string()),
                args: commits_args(),
            }),
            "_documentArrivals" => Some(FieldPosition {
                return_type: Some("DocumentArrivalPage".to_string()),
                args: vec![
                    ("collection".into(), "String!".into()),
                    ("after".into(), "String".into()),
                    ("limit".into(), "Int".into()),
                    ("docID".into(), "[ID!]".into()),
                ],
            }),
            "_documentUpdates" => Some(FieldPosition {
                return_type: Some("DocumentUpdatePage".to_string()),
                args: vec![
                    ("collection".into(), "String!".into()),
                    ("after".into(), "String".into()),
                    ("limit".into(), "Int".into()),
                ],
            }),
            "_jsonConflicts" => Some(FieldPosition {
                return_type: Some("JsonConflict".to_string()),
                args: vec![
                    ("collection".into(), "String!".into()),
                    ("docID".into(), "ID!".into()),
                    ("field".into(), "String!".into()),
                ],
            }),
            "COUNT" => Some(FieldPosition {
                return_type: None,
                args: self
                    .collections
                    .values()
                    .map(|collection| {
                        (
                            collection.name.clone(),
                            format!("{}__CountSelector", collection.name),
                        )
                    })
                    .collect(),
            }),
            "SUM" | "AVG" | "MIN" | "MAX" => Some(FieldPosition {
                return_type: None,
                args: self
                    .collections
                    .values()
                    .map(|collection| {
                        (
                            collection.name.clone(),
                            format!("{}__NumericSelector", collection.name),
                        )
                    })
                    .collect(),
            }),
            "_explainType" => Some(FieldPosition {
                return_type: None,
                args: vec![("type".into(), "ExplainType".into())],
            }),
            _ => None,
        }
    }

    fn subscription_field(&self, name: &str) -> Option<FieldPosition> {
        if let Some(collection) = self.collections.get(name) {
            return Some(FieldPosition {
                return_type: Some(collection.name.clone()),
                args: select_args(&collection.name),
            });
        }
        (name == "_commits").then(|| FieldPosition {
            return_type: Some("Commit".to_string()),
            args: commits_args(),
        })
    }

    fn mutation_field(&self, name: &str) -> Option<FieldPosition> {
        let (prefix, collection_name) = name.split_once('_')?;
        let collection = self.collections.get(collection_name)?;
        let input = format!("{}MutationInputArg", collection.name);
        let filter = format!("{}FilterArg", collection.name);
        let args = match prefix {
            "add" => vec![
                ("encrypt".into(), "Boolean".into()),
                (
                    "encryptFields".into(),
                    format!("[{}ExplicitField!]", collection.name),
                ),
                ("input".into(), format!("[{input}!]")),
            ],
            "update" => vec![
                ("docID".into(), "[ID!]".into()),
                ("docIDs".into(), "[ID]".into()),
                ("filter".into(), filter),
                ("input".into(), input),
            ],
            "upsert" => vec![
                ("add".into(), format!("{input}!")),
                ("filter".into(), format!("{filter}!")),
                ("update".into(), format!("{input}!")),
            ],
            "delete" => vec![
                ("docID".into(), "[ID!]".into()),
                ("docIDs".into(), "[ID]".into()),
                ("filter".into(), filter),
            ],
            "truncate" => vec![("docID".into(), "[ID!]".into()), ("filter".into(), filter)],
            _ => return None,
        };
        Some(FieldPosition {
            return_type: (prefix != "truncate").then(|| collection.name.clone()),
            args,
        })
    }

    fn collection_field(
        &self,
        collection: &CollectionVersion,
        name: &str,
    ) -> Option<FieldPosition> {
        let coll_name = &collection.name;
        match name {
            "GROUP" => {
                return Some(FieldPosition {
                    return_type: Some(coll_name.clone()),
                    args: list_join_args(coll_name),
                });
            }
            "COUNT" => {
                let args = collection
                    .fields
                    .iter()
                    .filter_map(|field| match &field.kind {
                        FieldKind::ScalarArray(_) => Some((
                            field.name.clone(),
                            format!("{}__{}__CountSelector", coll_name, field.name),
                        )),
                        _ => self
                            .relation_target(&field.kind, coll_name)
                            .filter(|(_, is_array)| *is_array)
                            .map(|(target, _)| {
                                (field.name.clone(), format!("{target}__CountSelector"))
                            }),
                    })
                    .chain([("GROUP".to_string(), format!("{coll_name}__CountSelector"))])
                    .chain(collection.query.is_none().then(|| {
                        (
                            "_version".to_string(),
                            format!("{coll_name}___version__CountSelector"),
                        )
                    }))
                    .collect();
                return Some(FieldPosition {
                    return_type: None,
                    args,
                });
            }
            "SUM" | "AVG" | "MIN" | "MAX" => {
                let args = collection
                    .fields
                    .iter()
                    .filter_map(|field| match &field.kind {
                        FieldKind::ScalarArray(array) if is_numeric_array(array) => Some((
                            field.name.clone(),
                            format!("{}__{}__NumericSelector", coll_name, field.name),
                        )),
                        _ => self
                            .relation_target(&field.kind, coll_name)
                            .filter(|(_, is_array)| *is_array)
                            .map(|(target, _)| {
                                (field.name.clone(), format!("{target}__NumericSelector"))
                            }),
                    })
                    .chain([("GROUP".to_string(), format!("{coll_name}__NumericSelector"))])
                    .collect();
                return Some(FieldPosition {
                    return_type: None,
                    args,
                });
            }
            "SIMILARITY" => {
                let args = collection
                    .fields
                    .iter()
                    .filter_map(|field| match &field.kind {
                        FieldKind::ScalarArray(array) if is_numeric_array(array) => Some((
                            field.name.clone(),
                            format!("{}__{}__SimilaritySelector", coll_name, field.name),
                        )),
                        _ => None,
                    })
                    .collect();
                return Some(FieldPosition {
                    return_type: None,
                    args,
                });
            }
            "_version" if collection.query.is_none() => {
                return Some(FieldPosition {
                    return_type: Some("Commit".to_string()),
                    args: Vec::new(),
                });
            }
            "_docID" | "_deleted" => {
                return Some(FieldPosition {
                    return_type: None,
                    args: Vec::new(),
                });
            }
            _ => {}
        }

        let field = collection.field_by_name(name)?;
        if let Some((target, is_array)) = self.relation_target(&field.kind, coll_name) {
            Some(FieldPosition {
                return_type: Some(target.clone()),
                args: if is_array {
                    list_join_args(&target)
                } else {
                    vec![("filter".into(), format!("{target}FilterArg"))]
                },
            })
        } else {
            Some(FieldPosition {
                return_type: None,
                args: Vec::new(),
            })
        }
    }

    fn relation_target(&self, kind: &FieldKind, current_name: &str) -> Option<(String, bool)> {
        let (target, is_array) = match kind {
            FieldKind::Relation {
                collection_id,
                is_array,
            } => (collection_id.as_str(), *is_array),
            FieldKind::SelfRef {
                relative_id,
                is_array,
            } => (
                if relative_id.is_empty() {
                    current_name
                } else {
                    relative_id.as_str()
                },
                *is_array,
            ),
            FieldKind::Named { name, is_array } => (name.as_str(), *is_array),
            _ => return None,
        };
        Some((
            self.id_to_name
                .get(target)
                .cloned()
                .unwrap_or_else(|| target.to_string()),
            is_array,
        ))
    }

    fn input_field(&self, input: &str, field: &str) -> Option<String> {
        match input {
            "CommitsFilterArg" => {
                return match field {
                    "_and" | "_or" => Some("[CommitsFilterArg!]".to_string()),
                    "fieldName" => Some("CommitsFieldNameFilterArg".to_string()),
                    "height" => Some("CommitsHeightFilterArg".to_string()),
                    _ => None,
                };
            }
            "CommitsFieldNameFilterArg" => {
                return operator_for_scalar("String", false, field);
            }
            "CommitsHeightFilterArg" => {
                return operator_for_scalar("Int", false, field);
            }
            "commitsOrderArg" => {
                return matches!(field, "cid" | "docID" | "height").then(|| "Ordering".to_string());
            }
            _ => {}
        }
        if let Some(collection_name) = input.strip_suffix("FilterArg") {
            if self.collections.contains_key(collection_name) {
                return self.filter_field(collection_name, field);
            }
        }
        if let Some(collection_name) = input.strip_suffix("OrderArg") {
            return self.order_field(collection_name, field);
        }
        if let Some(collection_name) = input.strip_suffix("MutationInputArg") {
            return self.mutation_input_field(collection_name, field);
        }
        if input.ends_with("___version__CountSelector") {
            return matches!(field, "limit" | "offset").then(|| "Int".to_string());
        }
        if let Some((collection_name, suffix)) = input.split_once("__") {
            if let Some(field_name) = suffix.strip_suffix("__CountSelector") {
                return self.inline_count_field(collection_name, field_name, field);
            }
            if let Some(field_name) = suffix.strip_suffix("__NumericSelector") {
                return self.inline_numeric_field(collection_name, field_name, field);
            }
            if let Some(field_name) = suffix.strip_suffix("__SimilaritySelector") {
                return self.similarity_field(collection_name, field_name, field);
            }
        }
        if let Some(collection_name) = input.strip_suffix("__CountSelector") {
            return match field {
                "filter" => Some(format!("{collection_name}FilterArg")),
                "groupBy" => Some(format!("[{collection_name}Field!]")),
                "limit" | "offset" => Some("Int".to_string()),
                _ => None,
            };
        }
        if let Some(prefix) = input.strip_suffix("__NumericSelector") {
            return match field {
                "field" => Some(format!("{prefix}NumericFieldsArg!")),
                "filter" => Some(format!("{prefix}FilterArg")),
                "limit" | "offset" => Some("Int".to_string()),
                "order" => Some(format!("[{prefix}OrderArg]")),
                _ => None,
            };
        }
        operator_field(input, field)
    }

    fn filter_field(&self, collection_name: &str, field: &str) -> Option<String> {
        match field {
            "_alias" => return Some("JSON".to_string()),
            "_and" => return Some(format!("[{collection_name}FilterArg!]")),
            "_docID" => return Some("IDOperatorBlock".to_string()),
            "_not" => return Some(format!("{collection_name}FilterArg")),
            "_or" => return Some(format!("[{collection_name}FilterArg!]")),
            _ => {}
        }
        let collection = self.collections.get(collection_name)?;
        let relation_ids = collection
            .fields
            .iter()
            .filter(|field| field.kind.is_relation())
            .map(|field| format!("_{}ID", field.name))
            .collect::<RapidHashSet<_>>();
        if relation_ids.contains(field) {
            return Some("IDOperatorBlock".to_string());
        }
        let description = collection.field_by_name(field)?;
        filter_type_for_kind(&description.kind, &self.id_to_name, collection_name)
    }

    fn order_field(&self, collection_name: &str, field: &str) -> Option<String> {
        if field == "_docID" {
            return Some("Ordering".to_string());
        }
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field)?;
        if let Some((target, is_array)) = self.relation_target(&description.kind, collection_name) {
            return (!is_array).then(|| format!("{target}OrderArg"));
        }
        Some("Ordering".to_string())
    }

    fn mutation_input_field(&self, collection_name: &str, field: &str) -> Option<String> {
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field)?;
        (field != "_docID").then(|| mutation_input_type(&description.kind))
    }

    fn inline_count_field(
        &self,
        collection_name: &str,
        field_name: &str,
        field: &str,
    ) -> Option<String> {
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field_name)?;
        let FieldKind::ScalarArray(array) = &description.kind else {
            return None;
        };
        match field {
            "filter" => Some(filter_arg_for_array(array)),
            "limit" | "offset" => Some("Int".to_string()),
            _ => None,
        }
    }

    fn inline_numeric_field(
        &self,
        collection_name: &str,
        field_name: &str,
        field: &str,
    ) -> Option<String> {
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field_name)?;
        let FieldKind::ScalarArray(array) = &description.kind else {
            return None;
        };
        match field {
            "filter" => Some(filter_arg_for_array(array)),
            "limit" | "offset" => Some("Int".to_string()),
            "order" => Some("Ordering".to_string()),
            _ => None,
        }
    }

    fn similarity_field(
        &self,
        collection_name: &str,
        field_name: &str,
        field: &str,
    ) -> Option<String> {
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field_name)?;
        let FieldKind::ScalarArray(array) = &description.kind else {
            return None;
        };
        match field {
            "vector" => Some(format!("[{}!]!", scalar_name(&array.element_kind()))),
            "metric" => Some("VectorDistanceMetric".to_string()),
            _ => None,
        }
    }
}

struct FieldPosition {
    return_type: Option<String>,
    args: Vec<(String, String)>,
}

struct Walk<'a, 'document, 'source> {
    positions: &'a Positions<'document>,
    variables: &'a [VariableDefinition<'source, String>],
    fragments: &'a RapidHashMap<&'document str, &'document FragmentDefinition<'source, String>>,
    max_fragment_nesting: usize,
}

impl<'a, 'document, 'source> Walk<'a, 'document, 'source> {
    fn value(&self, value: &Value<'source, String>, expected: &str) -> Result<()> {
        let mut pending = vec![(value, expected.to_string())];
        while let Some((value, expected)) = pending.pop() {
            if let Value::Variable(name) = value {
                if let Some(variable) = self
                    .variables
                    .iter()
                    .find(|variable| variable.name == *name)
                {
                    let declared = type_name(&variable.var_type);
                    let effective = if variable.default_value.is_some() && !declared.ends_with('!')
                    {
                        format!("{declared}!")
                    } else {
                        declared.clone()
                    };
                    if !compatible(&effective, &expected) {
                        return Err(QueryError::invalid_argument(format!(
                            "Variable \"${name}\" of type \"{declared}\" used in position expecting type \"{expected}\"."
                        )));
                    }
                }
                continue;
            }
            let expected = expected.strip_suffix('!').unwrap_or(&expected).to_string();
            if let Some(inner) = list_inner(&expected) {
                if let Value::List(items) = value {
                    pending.extend(items.iter().rev().map(|item| (item, inner.to_string())));
                } else {
                    pending.push((value, inner.to_string()));
                }
            } else if let Value::Object(fields) = value {
                for (name, value) in fields.iter().rev() {
                    if let Some(field_type) = self.positions.input_field(&expected, name) {
                        pending.push((value, field_type));
                    }
                }
            }
        }
        Ok(())
    }

    fn directives(&self, directives: &[Directive<'source, String>]) -> Result<()> {
        for directive in directives {
            let expected = match directive.name.as_str() {
                "skip" | "include" => "Boolean!",
                _ => continue,
            };
            for (name, value) in &directive.arguments {
                if name == "if" {
                    self.value(value, expected)?;
                }
            }
        }
        Ok(())
    }

    fn selections(
        &self,
        selections: &graphql_parser::query::SelectionSet<'source, String>,
        root: &'a str,
    ) -> Result<()> {
        let mut visited = RapidHashSet::new();
        let mut pending = selections
            .items
            .iter()
            .rev()
            .map(|selection| (selection, root.to_string(), 0usize))
            .collect::<Vec<_>>();
        while let Some((selection, parent, depth)) = pending.pop() {
            match selection {
                Selection::Field(field) => {
                    self.directives(&field.directives)?;
                    if let Some(position) = self.positions.field(&parent, &field.name) {
                        for (name, value) in &field.arguments {
                            let expected = position
                                .args
                                .iter()
                                .find(|(argument, _)| argument == name)
                                .map(|(_, expected)| expected)
                                .or_else(|| {
                                    matches!(name.as_str(), "docIDs" | "_docIDs")
                                        .then(|| {
                                            position
                                                .args
                                                .iter()
                                                .find(|(argument, _)| argument == "docID")
                                                .map(|(_, expected)| expected)
                                        })
                                        .flatten()
                                });
                            if let Some(expected) = expected {
                                self.value(value, expected)?;
                            }
                        }
                        if let Some(return_type) = position.return_type {
                            pending.extend(
                                field
                                    .selection_set
                                    .items
                                    .iter()
                                    .rev()
                                    .map(|selection| (selection, return_type.clone(), depth + 1)),
                            );
                        }
                    }
                }
                Selection::InlineFragment(fragment) => {
                    self.directives(&fragment.directives)?;
                    let next = depth + 1;
                    if next > self.max_fragment_nesting {
                        return Err(fragment_depth_error(self.max_fragment_nesting));
                    }
                    let parent = match &fragment.type_condition {
                        Some(TypeCondition::On(name)) => name.clone(),
                        None => parent,
                    };
                    pending.extend(
                        fragment
                            .selection_set
                            .items
                            .iter()
                            .rev()
                            .map(|selection| (selection, parent.clone(), next)),
                    );
                }
                Selection::FragmentSpread(spread) => {
                    self.directives(&spread.directives)?;
                    if !visited.insert(spread.fragment_name.as_str()) {
                        continue;
                    }
                    let next = depth + 1;
                    if next > self.max_fragment_nesting {
                        return Err(fragment_depth_error(self.max_fragment_nesting));
                    }
                    if let Some(fragment) = self.fragments.get(spread.fragment_name.as_str()) {
                        let TypeCondition::On(parent) = &fragment.type_condition;
                        self.directives(&fragment.directives)?;
                        pending.extend(
                            fragment
                                .selection_set
                                .items
                                .iter()
                                .rev()
                                .map(|selection| (selection, parent.clone(), next)),
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

fn select_args(collection: &str) -> Vec<(String, String)> {
    vec![
        ("cid".into(), "[ID!]".into()),
        ("docID".into(), "[ID!]".into()),
        ("filter".into(), format!("{collection}FilterArg")),
        ("groupBy".into(), format!("[{collection}Field!]")),
        ("limit".into(), "Int".into()),
        ("offset".into(), "Int".into()),
        ("order".into(), format!("[{collection}OrderArg]")),
        ("showDeleted".into(), "Boolean".into()),
    ]
}

fn commits_args() -> Vec<(String, String)> {
    vec![
        ("cid".into(), "[ID!]".into()),
        ("depth".into(), "Int".into()),
        ("docID".into(), "[ID!]".into()),
        ("filter".into(), "CommitsFilterArg".into()),
        ("groupBy".into(), "[commitFields!]".into()),
        ("limit".into(), "Int".into()),
        ("offset".into(), "Int".into()),
        ("order".into(), "[commitsOrderArg]".into()),
    ]
}

fn list_join_args(target: &str) -> Vec<(String, String)> {
    vec![
        ("docID".into(), "[ID!]".into()),
        ("filter".into(), format!("{target}FilterArg")),
        ("groupBy".into(), format!("[{target}Field!]")),
        ("limit".into(), "Int".into()),
        ("offset".into(), "Int".into()),
        ("order".into(), format!("[{target}OrderArg]")),
    ]
}

fn mutation_input_type(kind: &FieldKind) -> String {
    match kind {
        FieldKind::Scalar(scalar) => scalar_name(&scalar.base_kind()).to_string(),
        FieldKind::ScalarArray(array) => {
            format!("[{}]", scalar_name(&array.element_kind()))
        }
        FieldKind::Relation { .. } | FieldKind::SelfRef { .. } | FieldKind::Named { .. } => {
            "ID".to_string()
        }
        _ => "String".to_string(),
    }
}

fn filter_type_for_kind(
    kind: &FieldKind,
    id_to_name: &RapidHashMap<String, String>,
    current_name: &str,
) -> Option<String> {
    let target = match kind {
        FieldKind::Scalar(scalar) => {
            return Some(
                match scalar.base_kind() {
                    ScalarKind::DocID => "IDOperatorBlock",
                    ScalarKind::NillableString | ScalarKind::NillableBlob | ScalarKind::None => {
                        "StringOperatorBlock"
                    }
                    ScalarKind::NillableInt => "IntOperatorBlock",
                    ScalarKind::NillableFloat64 => "Float64OperatorBlock",
                    ScalarKind::NillableFloat32 => "Float32OperatorBlock",
                    ScalarKind::NillableBool => "BooleanOperatorBlock",
                    ScalarKind::NillableDateTime => "DateTimeOperatorBlock",
                    ScalarKind::NillableJson => "JSON",
                    _ => "StringOperatorBlock",
                }
                .to_string(),
            );
        }
        FieldKind::ScalarArray(array) => return Some(list_filter_name(array).to_string()),
        FieldKind::Relation { collection_id, .. } => collection_id.as_str(),
        FieldKind::SelfRef { relative_id, .. } => {
            if relative_id.is_empty() {
                current_name
            } else {
                relative_id.as_str()
            }
        }
        FieldKind::Named { name, .. } => name.as_str(),
        _ => return None,
    };
    Some(format!(
        "{}FilterArg",
        id_to_name.get(target).map_or(target, String::as_str)
    ))
}

fn list_filter_name(array: &ScalarArrayKind) -> &'static str {
    match array {
        ScalarArrayKind::BoolArray => "NotNullBooleanListOperatorBlock",
        ScalarArrayKind::IntArray => "NotNullIntListOperatorBlock",
        ScalarArrayKind::Float64Array => "NotNullFloat64ListOperatorBlock",
        ScalarArrayKind::Float32Array => "NotNullFloat32ListOperatorBlock",
        ScalarArrayKind::StringArray => "NotNullStringListOperatorBlock",
        ScalarArrayKind::NillableBoolArray => "BooleanListOperatorBlock",
        ScalarArrayKind::NillableIntArray => "IntListOperatorBlock",
        ScalarArrayKind::NillableFloat64Array => "Float64ListOperatorBlock",
        ScalarArrayKind::NillableFloat32Array => "Float32ListOperatorBlock",
        ScalarArrayKind::NillableStringArray => "StringListOperatorBlock",
        _ => "StringListOperatorBlock",
    }
}

fn filter_arg_for_array(array: &ScalarArrayKind) -> String {
    match array {
        ScalarArrayKind::BoolArray => "NotNullBooleanFilterArg",
        ScalarArrayKind::IntArray => "NotNullIntFilterArg",
        ScalarArrayKind::Float64Array => "NotNullFloat64FilterArg",
        ScalarArrayKind::Float32Array => "NotNullFloat32FilterArg",
        ScalarArrayKind::StringArray => "NotNullStringFilterArg",
        ScalarArrayKind::NillableBoolArray => "BooleanFilterArg",
        ScalarArrayKind::NillableIntArray => "IntFilterArg",
        ScalarArrayKind::NillableFloat64Array => "Float64FilterArg",
        ScalarArrayKind::NillableFloat32Array => "Float32FilterArg",
        ScalarArrayKind::NillableStringArray => "StringFilterArg",
        _ => "StringFilterArg",
    }
    .to_string()
}

fn operator_field(input: &str, field: &str) -> Option<String> {
    let (scalar, list) = match input {
        "IDOperatorBlock" => ("ID", true),
        "StringOperatorBlock" => ("String", false),
        "IntOperatorBlock" => ("Int", false),
        "FloatOperatorBlock" => ("Float", false),
        "Float32OperatorBlock" => ("Float32", false),
        "Float64OperatorBlock" => ("Float64", false),
        "BooleanOperatorBlock" => ("Boolean", false),
        "DateTimeOperatorBlock" => ("DateTime", false),
        _ => return list_or_filter_operator_field(input, field),
    };
    operator_for_scalar(scalar, list, field)
}

fn operator_for_scalar(scalar: &str, list: bool, field: &str) -> Option<String> {
    let ty = match field {
        "_eq" | "_neq" => scalar,
        "_gt" | "_geq" | "_lt" | "_leq" => scalar,
        "_like" | "_nlike" | "_ilike" | "_nilike" => scalar,
        "_in" | "_nin" if list => "[ID!]",
        "_in" | "_nin" => return Some(format!("[{scalar}]")),
        _ => return None,
    };
    Some(ty.to_string())
}

fn list_or_filter_operator_field(input: &str, field: &str) -> Option<String> {
    if let Some(name) = input.strip_suffix("ListOperatorBlock") {
        let scalar = name.strip_prefix("NotNull").unwrap_or(name);
        let block = format!("{scalar}OperatorBlock");
        return match field {
            "_any" | "_all" | "_none" => Some(block),
            "_count" => Some("IntOperatorBlock".to_string()),
            _ => None,
        };
    }
    let name = input.strip_suffix("FilterArg")?;
    let scalar = name.strip_prefix("NotNull").unwrap_or(name);
    match field {
        "_and" => Some(format!("[{input}!]")),
        "_or" => Some(format!("[{input}!]")),
        "_eq" | "_neq" => Some(scalar.to_string()),
        "_in" | "_nin" => Some(format!("[{scalar}]")),
        _ => None,
    }
}

fn is_numeric_array(array: &ScalarArrayKind) -> bool {
    matches!(
        array,
        ScalarArrayKind::IntArray
            | ScalarArrayKind::Float64Array
            | ScalarArrayKind::Float32Array
            | ScalarArrayKind::NillableIntArray
            | ScalarArrayKind::NillableFloat64Array
            | ScalarArrayKind::NillableFloat32Array
    )
}

fn scalar_name(scalar: &ScalarKind) -> &'static str {
    match scalar.base_kind() {
        ScalarKind::None => "String",
        ScalarKind::DocID => "ID",
        ScalarKind::NillableBool => "Boolean",
        ScalarKind::NillableInt => "Int",
        ScalarKind::NillableFloat64 => "Float64",
        ScalarKind::NillableFloat32 => "Float32",
        ScalarKind::NillableDateTime => "DateTime",
        ScalarKind::NillableString => "String",
        ScalarKind::NillableBlob => "Blob",
        ScalarKind::NillableJson => "JSON",
        _ => "String",
    }
}

fn type_name(ty: &Type<'_, String>) -> String {
    match ty {
        Type::NamedType(name) => name.clone(),
        Type::ListType(inner) => format!("[{}]", type_name(inner)),
        Type::NonNullType(inner) => format!("{}!", type_name(inner)),
    }
}

pub(super) fn compatible(actual: &str, expected: &str) -> bool {
    if let Some(expected) = expected.strip_suffix('!') {
        return actual
            .strip_suffix('!')
            .is_some_and(|actual| compatible(actual, expected));
    }
    let actual = actual.strip_suffix('!').unwrap_or(actual);
    match (list_inner(actual), list_inner(expected)) {
        (Some(actual), Some(expected)) => compatible(actual, expected),
        (Some(_), None) | (None, Some(_)) => false,
        (None, None) => actual == expected,
    }
}

fn list_inner(ty: &str) -> Option<&str> {
    ty.strip_prefix('[')?.strip_suffix(']')
}
