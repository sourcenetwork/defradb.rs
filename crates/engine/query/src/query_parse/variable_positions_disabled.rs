use graphql_parser::query::{
    Definition, Directive, Document, FragmentDefinition, OperationDefinition, Selection, Type,
    TypeCondition, Value, VariableDefinition,
};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use regolith::sync::OnceCell;
use schema::{CollectionVersion, FieldKind, ScalarArrayKind, ScalarKind};
use std::sync::Arc;

use crate::error::{QueryError, Result};
use crate::schema_targets::{similarity_targets, RelationNames};

pub(crate) fn check<'document, 'source>(
    document: &'document Document<'source, String>,
    collections: &[Arc<CollectionVersion>],
) -> Result<()> {
    super::fragment_depth::check_graph(&document.definitions)?;
    let fragments = document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Fragment(fragment) => Some((fragment.name.as_str(), fragment)),
            Definition::Operation(_) => None,
        })
        .collect::<RapidHashMap<_, _>>();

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
        };
        walk.directives(directives)?;
        walk.selections(selections, root)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OutputShape {
    Unknown,
    Leaf,
    Object(String),
}

enum SelectorInput<'field> {
    InlineCount(&'field ScalarArrayKind),
    InlineNumeric(&'field ScalarArrayKind),
    Similarity(&'field ScalarArrayKind),
    VersionCount,
}

impl SelectorInput<'_> {
    fn input_field(&self, field: &str) -> Option<String> {
        match self {
            Self::InlineCount(array) | Self::InlineNumeric(array) => match field {
                "filter" => Some(filter_arg_for_array(array)),
                "limit" | "offset" => Some("Int".to_string()),
                "order" if matches!(self, Self::InlineNumeric(_)) => Some("Ordering".to_string()),
                _ => None,
            },
            Self::Similarity(array) => match field {
                "vector" => Some(format!("[{}!]!", scalar_name(&array.element_kind()))),
                "metric" => Some("VectorDistanceMetric".to_string()),
                _ => None,
            },
            Self::VersionCount => matches!(field, "limit" | "offset").then(|| "Int".to_string()),
        }
    }
}

pub(crate) struct Positions<'a> {
    collections: RapidHashMap<&'a str, &'a CollectionVersion>,
    all_collections: &'a [Arc<CollectionVersion>],
    relation_names: RelationNames<'a>,
    input_names: OnceCell<RapidHashSet<String>>,
}

impl<'a> Positions<'a> {
    pub(crate) fn new(collections: &'a [Arc<CollectionVersion>]) -> Self {
        Self {
            collections: collections
                .iter()
                .map(|collection| (collection.name.as_str(), collection.as_ref()))
                .collect(),
            all_collections: collections,
            relation_names: RelationNames::new(collections),
            input_names: OnceCell::new(),
        }
    }

    pub(crate) fn has_input_type(&self, name: &str) -> bool {
        // One synchronous walk owns this table, so initializers cannot race.
        self.input_names
            .get_or_init_racy(|| super::schema_names::input_names(self.all_collections))
            .contains(name)
    }

    pub(crate) fn field(&self, parent: &str, name: &str) -> Option<FieldPosition> {
        if parent.starts_with("__") || (parent == "Query" && matches!(name, "__schema" | "__type"))
        {
            let return_type = match Self::known_output_shape(parent, name) {
                OutputShape::Unknown => return None,
                OutputShape::Leaf => None,
                OutputShape::Object(name) => Some(name),
            };
            let args = match (parent, name) {
                ("Query", "__type") => vec![("name".into(), "String!".into())],
                ("__Type", "fields" | "inputFields" | "enumValues")
                | ("__Field" | "__Directive", "args") => {
                    vec![("includeDeprecated".into(), "Boolean!".into())]
                }
                _ => vec![],
            };
            return Some(FieldPosition { return_type, args });
        }
        match parent {
            "Query" => self.query_field(name),
            "Mutation" => self.mutation_field(name),
            "Subscription" => self.subscription_field(name),
            "DocumentArrivalPage" | "DocumentUpdatePage" if name == "entries" => {
                Some(FieldPosition {
                    return_type: Some(
                        if parent == "DocumentArrivalPage" {
                            "DocumentArrival"
                        } else {
                            "DocumentUpdate"
                        }
                        .into(),
                    ),
                    args: vec![],
                })
            }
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

    fn known_output_shape(parent: &str, field: &str) -> OutputShape {
        let object = match (parent, field) {
            ("Query", "__schema") => Some("__Schema"),
            ("Query", "__type")
            | ("__Schema", "types" | "queryType" | "mutationType" | "subscriptionType")
            | ("__Type", "interfaces" | "possibleTypes" | "ofType")
            | ("__Field" | "__InputValue", "type") => Some("__Type"),
            ("__Schema", "directives") => Some("__Directive"),
            ("__Type", "fields") => Some("__Field"),
            ("__Type", "enumValues") => Some("__EnumValue"),
            ("__Type", "inputFields") | ("__Field" | "__Directive", "args") => Some("__InputValue"),
            _ => None,
        };
        if let Some(name) = object {
            return OutputShape::Object(name.to_string());
        }
        if matches!(
            (parent, field),
            (
                "Commit",
                "cid"
                    | "collectionID"
                    | "collectionVersionId"
                    | "delta"
                    | "docID"
                    | "fieldName"
                    | "height"
                    | "status"
            ) | ("Signature", "identity" | "type" | "value")
                | ("__Schema", "description")
                | (
                    "__Type",
                    "kind" | "name" | "description" | "specifiedByURL" | "isOneOf"
                )
                | (
                    "__Field" | "__InputValue" | "__EnumValue",
                    "name" | "description" | "isDeprecated" | "deprecationReason"
                )
                | ("__InputValue", "defaultValue")
                | (
                    "__Directive",
                    "name" | "description" | "locations" | "isRepeatable"
                )
                | (
                    "DocumentArrivalPage" | "DocumentUpdatePage",
                    "head" | "next"
                )
                | ("DocumentArrival", "cursor" | "docID")
                | ("DocumentUpdate", "cursor" | "docID" | "cid")
                | (
                    "JsonConflict",
                    "path" | "cid" | "height" | "value" | "deleted"
                )
        ) {
            return OutputShape::Leaf;
        }
        OutputShape::Unknown
    }

    pub(crate) fn output_shape(&self, parent: &str, field: &str) -> OutputShape {
        let known = Self::known_output_shape(parent, field);
        if known != OutputShape::Unknown {
            return known;
        }
        match self.field(parent, field) {
            Some(FieldPosition {
                return_type: Some(name),
                ..
            }) => OutputShape::Object(name),
            Some(_) => OutputShape::Leaf,
            None => OutputShape::Unknown,
        }
    }

    pub(crate) fn has_complete_output(&self, parent: &str) -> bool {
        matches!(
            parent,
            "Query"
                | "Mutation"
                | "Subscription"
                | "Commit"
                | "Signature"
                | "DocumentArrivalPage"
                | "DocumentArrival"
                | "DocumentUpdatePage"
                | "DocumentUpdate"
                | "JsonConflict"
                | "__Schema"
                | "__Type"
                | "__Field"
                | "__InputValue"
                | "__EnumValue"
                | "__Directive"
        ) || self.collections.contains_key(parent)
    }

    #[cfg(all(test, feature = "introspection"))]
    pub(crate) fn has_field_argument(&self, parent: &str, field: &str, argument: &str) -> bool {
        self.field(parent, field)
            .is_some_and(|position| position.args.iter().any(|(name, _)| name == argument))
    }

    fn query_field(&self, name: &str) -> Option<FieldPosition> {
        if let Some(collection) = self.collections.get(name).filter(|c| !c.is_embedded_only) {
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
            "_placeholder" if self.collections.is_empty() => Some(FieldPosition {
                return_type: None,
                args: vec![],
            }),
            "COUNT" if !self.collections.is_empty() => Some(FieldPosition {
                return_type: None,
                args: self
                    .collections
                    .values()
                    .filter(|collection| !collection.is_embedded_only)
                    .map(|collection| {
                        (
                            collection.name.clone(),
                            format!("{}__CountSelector", collection.name),
                        )
                    })
                    .collect(),
            }),
            "SUM" | "AVG" | "MIN" | "MAX" if !self.collections.is_empty() => Some(FieldPosition {
                return_type: None,
                args: self
                    .collections
                    .values()
                    .filter(|collection| !collection.is_embedded_only)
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
        if let Some(collection) = self.collections.get(name).filter(|c| !c.is_embedded_only) {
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
        if collection.is_embedded_only || collection.is_generated() {
            return None;
        }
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
                            .relation_target(&field.kind, collection)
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
                            .relation_target(&field.kind, collection)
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
                let args = similarity_targets(collection, self.all_collections)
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
            "_docID" | "_deleted" if collection.query.is_none() => {
                return Some(FieldPosition {
                    return_type: None,
                    args: Vec::new(),
                });
            }
            _ => {}
        }

        if name == "_docID" {
            return None;
        }
        let field = collection.field_by_name(name)?;
        if let Some((target, is_array)) = self.relation_names.target(collection, &field.kind) {
            Some(FieldPosition {
                return_type: Some(target.to_string()),
                args: if matches!(field.kind, FieldKind::Named { .. }) {
                    Vec::new()
                } else if is_array {
                    list_join_args(target)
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

    fn relation_target<'collection>(
        &'collection self,
        kind: &'collection FieldKind,
        collection: &'collection CollectionVersion,
    ) -> Option<(&'collection str, bool)> {
        match kind {
            FieldKind::Relation { .. } | FieldKind::SelfRef { .. } => {
                self.relation_names.target(collection, kind)
            }
            _ => None,
        }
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
                return match field {
                    "_eq" | "_neq" => Some("String".to_string()),
                    "_in" | "_nin" => Some("[String]".to_string()),
                    _ => None,
                };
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
            let scalar = collection_name
                .strip_prefix("NotNull")
                .unwrap_or(collection_name);
            if matches!(scalar, "Int" | "Float32" | "Float64" | "Boolean" | "String") {
                return operator_field(input, field);
            }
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
        let description = collection.field_by_name(field)?;
        let relation_ids = collection
            .fields
            .iter()
            .filter(|field| field.kind.is_relation())
            .map(|field| format!("_{}ID", field.name))
            .collect::<RapidHashSet<_>>();
        if relation_ids.contains(field) {
            return Some("IDOperatorBlock".to_string());
        }
        filter_type_for_kind(&description.kind, &self.relation_names, collection)
    }

    fn order_field(&self, collection_name: &str, field: &str) -> Option<String> {
        if field == "_docID" {
            return Some("Ordering".to_string());
        }
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field)?;
        if description.kind.is_relation() {
            if description.kind.is_array() {
                return None;
            }
            let target = self.relation_names.lookup(collection, &description.kind)?;
            return Some(format!("{target}OrderArg"));
        }
        Some("Ordering".to_string())
    }

    fn mutation_input_field(&self, collection_name: &str, field: &str) -> Option<String> {
        let collection = self.collections.get(collection_name)?;
        let description = collection.field_by_name(field)?;
        (field != "_docID").then(|| mutation_input_type(&description.kind))
    }

    fn selector_input(
        &self,
        parent: &str,
        field: &str,
        argument: &str,
    ) -> Option<SelectorInput<'_>> {
        if matches!(parent, "Query" | "Mutation" | "Subscription")
            || !matches!(
                field,
                "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "SIMILARITY"
            )
        {
            return None;
        }
        let collection = self.collections.get(parent)?;
        if field == "COUNT" && argument == "_version" && collection.query.is_none() {
            return Some(SelectorInput::VersionCount);
        }
        let description = collection.field_by_name(argument).or_else(|| {
            if field != "SIMILARITY" || collection.chunked_fields.is_empty() {
                return None;
            }
            collection
                .chunk_embedding(argument, self.all_collections.iter().map(Arc::as_ref))?
                .field_by_name(argument)
        })?;
        let FieldKind::ScalarArray(array) = &description.kind else {
            return None;
        };
        match field {
            "COUNT" => Some(SelectorInput::InlineCount(array)),
            "SIMILARITY" if is_numeric_array(array) => Some(SelectorInput::Similarity(array)),
            _ if is_numeric_array(array) => Some(SelectorInput::InlineNumeric(array)),
            _ => None,
        }
    }
}

pub(crate) struct FieldPosition {
    pub(crate) return_type: Option<String>,
    pub(crate) args: Vec<(String, String)>,
}

struct Walk<'a, 'document, 'source> {
    positions: &'a Positions<'document>,
    variables: &'a [VariableDefinition<'source, String>],
    fragments: &'a RapidHashMap<&'document str, &'document FragmentDefinition<'source, String>>,
}

impl<'a, 'document, 'source> Walk<'a, 'document, 'source> {
    fn argument(
        &self,
        parent: &str,
        field: &str,
        argument: &str,
        value: &Value<'source, String>,
        expected: &str,
    ) -> Result<()> {
        // A whole selector variable still uses the public GraphQL type name.
        if let (Value::Object(fields), Some(selector)) = (
            value,
            self.positions.selector_input(parent, field, argument),
        ) {
            for (name, value) in fields {
                if let Some(expected) = selector.input_field(name) {
                    self.value(value, &expected)?;
                }
            }
            return Ok(());
        }
        if argument == "includeDeprecated" && expected == "Boolean!" {
            if let Value::Variable(name) = value {
                if self
                    .variables
                    .iter()
                    .find(|var| var.name == *name)
                    .is_some_and(|var| type_name(&var.var_type) == "Boolean")
                {
                    return Ok(());
                }
            }
        }
        self.value(value, expected)
    }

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
            .map(|selection| (selection, root.to_string()))
            .collect::<Vec<_>>();
        while let Some((selection, parent)) = pending.pop() {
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
                                self.argument(&parent, &field.name, name, value, expected)?;
                            }
                        }
                        if let Some(return_type) = position.return_type {
                            pending.extend(
                                field
                                    .selection_set
                                    .items
                                    .iter()
                                    .rev()
                                    .map(|selection| (selection, return_type.clone())),
                            );
                        }
                    }
                }
                Selection::InlineFragment(fragment) => {
                    self.directives(&fragment.directives)?;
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
                            .map(|selection| (selection, parent.clone())),
                    );
                }
                Selection::FragmentSpread(spread) => {
                    self.directives(&spread.directives)?;
                    if !visited.insert(spread.fragment_name.as_str()) {
                        continue;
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
                                .map(|selection| (selection, parent.clone())),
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
    relation_names: &RelationNames<'_>,
    collection: &CollectionVersion,
) -> Option<String> {
    match kind {
        FieldKind::Scalar(scalar) => Some(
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
        ),
        FieldKind::ScalarArray(array) => Some(list_filter_name(array).to_string()),
        _ => relation_names
            .target(collection, kind)
            .map(|(target, _)| format!("{target}FilterArg")),
    }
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
        "_gt" | "_geq" | "_lt" | "_leq"
            if matches!(scalar, "Int" | "Float" | "Float32" | "Float64" | "DateTime") =>
        {
            scalar
        }
        "_like" | "_nlike" | "_ilike" | "_nilike" if scalar == "String" => scalar,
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
        _ => operator_for_scalar(scalar, false, field),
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

#[cfg(all(test, feature = "introspection"))]
#[path = "variable_positions_parity_tests.rs"]
mod parity_tests;

#[cfg(test)]
#[path = "variable_position_cache_tests.rs"]
mod cache_tests;
