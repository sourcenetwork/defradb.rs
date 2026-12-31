//! Core mapper types for query operations

use schema::CollectionVersion;

use crate::date_maths::{DurationSpec, WrittenDuration};
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::cursor::{CursorAliases, CursorPageInfoFields, CursorParams};
use crate::mapper::filter::Filter;

/// Order direction for sorting
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrderDirection {
    #[default]
    Asc,
    Desc,
}

impl OrderDirection {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "ASC" => Some(Self::Asc),
            "DESC" => Some(Self::Desc),
            _ => None,
        }
    }
}

/// A single order condition
#[derive(Debug, Clone, PartialEq)]
pub struct OrderCondition {
    /// Field path for ordering (may be compound for nested objects)
    pub fields: Vec<String>,
    /// Sort direction
    pub direction: OrderDirection,
}

impl OrderCondition {
    pub fn new(field: impl Into<String>, direction: OrderDirection) -> Self {
        Self {
            fields: vec![field.into()],
            direction,
        }
    }

    pub fn with_path(fields: Vec<String>, direction: OrderDirection) -> Self {
        Self { fields, direction }
    }
}

/// Order by specification
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderBy {
    pub conditions: Vec<OrderCondition>,
}

impl OrderBy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_condition(mut self, condition: OrderCondition) -> Self {
        self.conditions.push(condition);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// Check if any order condition references a relation field (nested path).
    ///
    /// A path like `["author", "age"]` indicates ordering through a relation.
    /// This returns true if any condition has a path length > 1.
    pub fn has_relation_order(&self) -> bool {
        self.conditions.iter().any(|c| c.fields.len() > 1)
    }

    /// Get the names of relation fields referenced in order conditions.
    ///
    /// For a path like `["author", "age"]`, returns `"author"`.
    /// Only returns fields from paths with length > 1.
    pub fn relation_field_names(&self) -> Vec<String> {
        self.conditions
            .iter()
            .filter(|c| c.fields.len() > 1)
            .filter_map(|c| c.fields.first().cloned())
            .collect()
    }
}

/// Limit and offset for pagination
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limit {
    pub limit: Option<u64>,
    pub offset: u64,
}

/// An equality join between arbitrary scalar fields on two collections.
///
/// Each pair is `(parent_field, target_field)`. All pairs must match for a
/// target document to join to a parent document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralJoin {
    pub on: Vec<(String, String)>,
}

impl GeneralJoin {
    pub fn new(on: Vec<(String, String)>) -> Self {
        Self { on }
    }
}

impl Limit {
    pub fn new(limit: Option<u64>, offset: u64) -> Self {
        Self { limit, offset }
    }

    pub fn limit_only(limit: u64) -> Self {
        Self {
            limit: Some(limit),
            offset: 0,
        }
    }

    pub fn has_limit(&self) -> bool {
        self.limit.is_some()
    }
}

/// Group by specification
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupBy {
    pub fields: Vec<String>,
}

impl GroupBy {
    pub fn new(fields: Vec<String>) -> Self {
        Self { fields }
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Whether a scalar field may be selected at group level: a grouped field
    /// or the ID field of a grouped relation (`_authorID` for `author`).
    /// Mirrors Go's `Select.isFieldInGroupBy`.
    pub fn allows_field(&self, name: &str) -> bool {
        self.fields
            .iter()
            .any(|group| name == group || name == format!("_{group}ID"))
    }

    /// Whether a relation sub-select may appear at group level: the grouped
    /// relation itself, or the relation whose ID field is grouped. Mirrors Go's
    /// `Select.isSelectInGroupBy`.
    pub fn allows_select(&self, name: &str) -> bool {
        self.fields
            .iter()
            .any(|group| name == group || format!("_{name}ID") == *group)
    }

    /// Group fields under the names the planner actually stores them by.
    ///
    /// A single relation is stored as its ID field, so grouping by `author`
    /// keys on `_authorID`; grouping by an array relation is rejected. Mirrors
    /// Go's `internal/planner/mapper/mapper.go`.
    pub fn resolved_fields(&self, collection: &CollectionVersion) -> Result<Vec<String>> {
        self.fields
            .iter()
            .map(|name| match collection.field_by_name(name) {
                Some(field) if field.kind.is_relation() => {
                    if field.kind.is_array() {
                        Err(QueryError::parse(format!(
                            "cannot group by array or object field. Field: {name}"
                        )))
                    } else {
                        Ok(CollectionVersion::relation_id_field_name(name))
                    }
                }
                _ => Ok(name.clone()),
            })
            .collect()
    }
}

/// A simple field reference
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Field name
    pub name: String,
    /// Optional alias
    pub alias: Option<String>,
}

impl Field {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: None,
        }
    }

    pub fn with_alias(name: impl Into<String>, alias: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: Some(alias.into()),
        }
    }

    /// Get the output name (alias if set, otherwise name)
    pub fn output_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// Selection type for polymorphic queries
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SelectionType {
    /// Normal object selection
    #[default]
    Object,
    /// Commit/history selection
    Commit,
    /// Encrypted search selection
    EncryptedSearch,
}

/// A similarity computation (dot product between document vector and query vector)
#[derive(Debug, Clone, PartialEq)]
pub struct Similarity {
    /// The target field containing the document's vector
    pub target_field: String,
    /// The query vector to compare against
    pub vector: Vec<f64>,
    /// Optional alias for output
    pub alias: Option<String>,
    /// The metric named by the query, selecting among several vector indexes on
    /// the field. `None` means the field's only index, or cosine when it has
    /// none.
    pub metric: Option<schema::DistanceMetric>,
}

impl Similarity {
    pub fn new(target_field: impl Into<String>, vector: Vec<f64>) -> Self {
        Self {
            target_field: target_field.into(),
            vector,
            alias: None,
            metric: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    pub fn with_metric(mut self, metric: schema::DistanceMetric) -> Self {
        self.metric = Some(metric);
        self
    }

    /// Get the output name (alias if set, otherwise "SIMILARITY")
    pub fn output_name(&self) -> &str {
        self.alias.as_deref().unwrap_or("SIMILARITY")
    }
}

/// A full-text search scoring request
#[derive(Debug, Clone, PartialEq)]
pub struct FullTextSearch {
    /// Fields to search across
    pub target_fields: Vec<String>,
    /// The search query string
    pub query: String,
    /// Optional alias for output
    pub alias: Option<String>,
}

impl FullTextSearch {
    pub fn new(target_fields: Vec<String>, query: impl Into<String>) -> Self {
        Self {
            target_fields,
            query: query.into(),
            alias: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    pub fn output_name(&self) -> &str {
        self.alias.as_deref().unwrap_or("BM25")
    }
}

/// The time between two moments of each document, `DURATION(from:, to:, unit:)`
#[derive(Debug, Clone, PartialEq)]
pub struct DurationField {
    /// What the request wrote, which is checked before it is run.
    pub written: WrittenDuration,
    /// The duration, when the request gave all three parts.
    pub spec: Option<DurationSpec>,
    /// Optional alias for output
    pub alias: Option<String>,
}

impl DurationField {
    pub fn new(written: WrittenDuration) -> Self {
        Self {
            spec: written.spec(),
            written,
            alias: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    pub fn with_spec(mut self, spec: DurationSpec) -> Self {
        self.spec = Some(spec);
        self
    }

    /// Get the output name (alias if set, otherwise "DURATION")
    pub fn output_name(&self) -> &str {
        self.alias.as_deref().unwrap_or("DURATION")
    }
}

/// Requestable items in a select (field, aggregate, sub-select, similarity, full-text search, or duration)
#[derive(Debug, Clone, PartialEq)]
pub enum Requestable {
    /// Simple field
    Field(Field),
    /// Nested select (for relations)
    Select(Box<Select>),
    /// Aggregate function
    Aggregate(Aggregate),
    /// Similarity computation (dot product)
    Similarity(Similarity),
    /// Full-text search scoring (BM25)
    FullTextSearch(FullTextSearch),
    /// The time between two dates of the document
    Duration(DurationField),
}

/// Aggregate function type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateType {
    Count,
    Sum,
    Average,
    Min,
    Max,
    Earliest,
    Latest,
}

impl AggregateType {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "COUNT" => Some(Self::Count),
            "SUM" => Some(Self::Sum),
            "AVG" => Some(Self::Average),
            "MIN" => Some(Self::Min),
            "MAX" => Some(Self::Max),
            "EARLIEST" => Some(Self::Earliest),
            "LATEST" => Some(Self::Latest),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Count => "COUNT",
            Self::Sum => "SUM",
            Self::Average => "AVG",
            Self::Min => "MIN",
            Self::Max => "MAX",
            Self::Earliest => "EARLIEST",
            Self::Latest => "LATEST",
        }
    }

    /// Whether it compares dates, so a collection's own field of that name
    /// is left alone when the request gives it no argument.
    pub fn is_date_extreme(&self) -> bool {
        matches!(self, Self::Earliest | Self::Latest)
    }
}

/// An aggregate operation
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// Type of aggregate
    pub aggregate_type: AggregateType,
    /// Target field(s) for the aggregate
    pub targets: Vec<AggregateTarget>,
    /// Optional filter for the aggregate
    pub filter: Option<Filter>,
    /// Optional alias for output
    pub alias: Option<String>,
}

impl Aggregate {
    pub fn count() -> Self {
        Self {
            aggregate_type: AggregateType::Count,
            targets: Vec::new(),
            filter: None,
            alias: None,
        }
    }

    pub fn sum(target: AggregateTarget) -> Self {
        Self {
            aggregate_type: AggregateType::Sum,
            targets: vec![target],
            filter: None,
            alias: None,
        }
    }

    pub fn avg(target: AggregateTarget) -> Self {
        Self {
            aggregate_type: AggregateType::Average,
            targets: vec![target],
            filter: None,
            alias: None,
        }
    }

    pub fn min(target: AggregateTarget) -> Self {
        Self {
            aggregate_type: AggregateType::Min,
            targets: vec![target],
            filter: None,
            alias: None,
        }
    }

    pub fn max(target: AggregateTarget) -> Self {
        Self {
            aggregate_type: AggregateType::Max,
            targets: vec![target],
            filter: None,
            alias: None,
        }
    }

    pub fn of(aggregate_type: AggregateType, target: AggregateTarget) -> Self {
        Self {
            aggregate_type,
            targets: vec![target],
            filter: None,
            alias: None,
        }
    }

    pub fn with_filter(mut self, filter: Filter) -> Self {
        self.filter = Some(filter);
        self
    }

    pub fn with_target(mut self, target: AggregateTarget) -> Self {
        self.targets.push(target);
        self
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Get the output name (alias if set, otherwise the aggregate type name)
    pub fn output_name(&self) -> &str {
        self.alias
            .as_deref()
            .unwrap_or_else(|| self.aggregate_type.as_str())
    }
}

/// Target for an aggregate function
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateTarget {
    /// Host name (collection or field group)
    pub host_name: String,
    /// Field name to aggregate. For a duration it names the column the
    /// duration is computed into.
    pub field_name: Option<String>,
    /// The duration to aggregate in place of a field
    pub duration: Option<DurationSpec>,
    /// Optional filter
    pub filter: Option<Filter>,
    /// Limit for the target
    pub limit: Option<Limit>,
    /// Order for the target
    pub order: Option<OrderBy>,
    /// Grouping for the target: the aggregate is computed over distinct groups
    /// rather than over individual documents.
    pub group_by: Option<GroupBy>,
    /// Internal key for looking up relation data when there's a collision
    /// (e.g., when both a relation selection and an aggregate use the same relation)
    pub internal_key: Option<String>,
    /// The selector as the request wrote it, for a target parsed from GraphQL.
    pub written: Option<Box<WrittenSelector>>,
}

/// An aggregate's selector as the request wrote it, which its input type is
/// checked against and its errors print.
#[derive(Debug, Clone)]
pub struct WrittenSelector {
    /// The keys it gives, sorted.
    pub keys: Vec<String>,
    /// The whole value as graphql-go prints it.
    pub printed: String,
    /// The value of its `field` key, printed the same way.
    pub printed_field: Option<String>,
    /// The parts of its `duration` key, as written.
    pub duration: Option<WrittenDuration>,
    /// The variable that supplies the whole selector, if one does.
    pub variable: Option<String>,
    /// The variable's value is not an object, so nothing was read from it.
    pub not_object: bool,
}

/// Two selectors are equal when they ask for the same thing: how a value was
/// spelled does not matter, a key the target does not hold does.
impl PartialEq for WrittenSelector {
    fn eq(&self, other: &Self) -> bool {
        self.keys == other.keys && self.not_object == other.not_object
    }
}

impl AggregateTarget {
    pub fn new(host_name: impl Into<String>) -> Self {
        Self {
            host_name: host_name.into(),
            field_name: None,
            duration: None,
            filter: None,
            limit: None,
            order: None,
            group_by: None,
            internal_key: None,
            written: None,
        }
    }

    pub fn with_field(host_name: impl Into<String>, field_name: impl Into<String>) -> Self {
        Self {
            host_name: host_name.into(),
            field_name: Some(field_name.into()),
            duration: None,
            filter: None,
            limit: None,
            order: None,
            group_by: None,
            internal_key: None,
            written: None,
        }
    }

    /// A target that aggregates `duration`, read from the column it is
    /// computed into.
    pub fn with_duration(host_name: impl Into<String>, duration: DurationSpec) -> Self {
        let mut target = Self::with_field(host_name, duration.column_name());
        target.duration = Some(duration);
        target
    }

    pub fn with_internal_key(mut self, key: impl Into<String>) -> Self {
        self.internal_key = Some(key.into());
        self
    }
}

/// A complete select operation
#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    /// Collection name
    pub collection_name: String,
    /// Field being selected (for nested selects)
    pub field: Field,
    /// Child fields to return
    pub fields: Vec<Requestable>,
    /// Optional filter
    pub filter: Option<Filter>,
    /// Optional limit/offset
    pub limit: Option<Limit>,
    /// Optional ordering
    pub order_by: Option<OrderBy>,
    /// Optional grouping
    pub group_by: Option<GroupBy>,
    /// Whether this nested select joins two collections by arbitrary fields.
    pub general_join: Option<GeneralJoin>,
    /// Document ID filter
    pub doc_ids: Option<Vec<String>>,
    /// CID filter (for versioned queries)
    pub cid: Option<Vec<String>>,
    /// The collection `_documentArrivals` or `_jsonConflicts` reads.
    pub arrival_collection: Option<String>,
    pub arrival_after: u64,
    /// The Json field `_jsonConflicts` reads.
    pub json_field: Option<String>,
    /// Depth for commits queries (how deep to traverse the DAG)
    pub depth: Option<u64>,
    /// Whether to include deleted documents
    pub show_deleted: bool,
    /// Whether this is an encrypted search
    pub is_encrypted: bool,
    /// Selection type
    pub selection_type: SelectionType,
    /// Document mapping for this select
    pub document_mapping: DocumentMapping,
    /// Whether @exhaustive directive is active
    pub exhaustive: bool,
    /// Whether this select originates from a `_cursor { ... }` GraphQL wrapper.
    /// When true, the planner installs a CursorNode and forces planner routing.
    pub is_cursor: bool,
    /// Cursor pagination args (Some when `is_cursor`, None otherwise).
    pub cursor_params: Option<CursorParams>,
    /// Which `_pageInfo` fields were selected on the cursor wrapper.
    pub cursor_page_info: CursorPageInfoFields,
    /// GraphQL aliases on the cursor wrapper (`select.field.alias` continues
    /// to track the inner collection's alias; `cursor_aliases.wrapper_alias`
    /// tracks the `_cursor` field's alias).
    pub cursor_aliases: CursorAliases,
}

/// Whether `fields`, or any select among them, has an aggregate of a duration,
/// `EARLIEST` or `LATEST`.
pub fn any_date_aggregates(fields: &[Requestable]) -> bool {
    fields.iter().any(|field| match field {
        Requestable::Aggregate(agg) => {
            agg.aggregate_type.is_date_extreme()
                || agg.targets.iter().any(|target| target.duration.is_some())
        }
        Requestable::Select(select) => select.has_date_aggregates(),
        Requestable::Field(_)
        | Requestable::Duration(_)
        | Requestable::Similarity(_)
        | Requestable::FullTextSearch(_) => false,
    })
}

impl Select {
    /// Whether the select calculates with dates: a `DURATION`, an aggregate of
    /// a duration, or `EARLIEST` or `LATEST`. Only the planner computes them.
    pub fn has_date_maths(&self) -> bool {
        self.fields.iter().any(|field| match field {
            Requestable::Duration(_) => true,
            Requestable::Aggregate(agg) => {
                agg.aggregate_type.is_date_extreme()
                    || agg.targets.iter().any(|target| target.duration.is_some())
            }
            Requestable::Field(_)
            | Requestable::Select(_)
            | Requestable::Similarity(_)
            | Requestable::FullTextSearch(_) => false,
        })
    }

    /// Whether the select, or any it selects, calculates with dates.
    pub fn has_date_maths_deep(&self) -> bool {
        self.has_date_maths()
            || self.fields.iter().any(|field| {
                matches!(field, Requestable::Select(select) if select.has_date_maths_deep())
            })
    }

    /// Whether the select, or any it selects, has an aggregate of a duration,
    /// `EARLIEST` or `LATEST`.
    pub fn has_date_aggregates(&self) -> bool {
        any_date_aggregates(&self.fields)
    }

    /// Whether this is an aggregate over a whole collection, `AVG(Users: {...})`,
    /// which is parsed as a select of the collection named like the aggregate.
    /// A collection of its own may be named `EARLIEST` or `LATEST`.
    pub fn is_root_aggregate(&self) -> bool {
        AggregateType::parse(&self.field.name).is_some_and(|kind| {
            !kind.is_date_extreme()
                || matches!(
                    self.fields.as_slice(),
                    [Requestable::Aggregate(aggregate)]
                        if aggregate.aggregate_type == kind
                            && aggregate
                                .targets
                                .first()
                                .is_some_and(|target| target.host_name == self.collection_name)
                )
        })
    }

    /// Create a new select for a collection
    pub fn new(collection_name: impl Into<String>) -> Self {
        let collection_name = collection_name.into();
        Self {
            field: Field::new(&collection_name),
            collection_name,
            fields: Vec::new(),
            filter: None,
            limit: None,
            order_by: None,
            group_by: None,
            general_join: None,
            doc_ids: None,
            cid: None,
            depth: None,
            arrival_collection: None,
            arrival_after: 0,
            json_field: None,
            show_deleted: false,
            is_encrypted: false,
            selection_type: SelectionType::Object,
            document_mapping: DocumentMapping::new(),
            exhaustive: false,
            is_cursor: false,
            cursor_params: None,
            cursor_page_info: CursorPageInfoFields::default(),
            cursor_aliases: CursorAliases::default(),
        }
    }

    /// Add a field to select
    pub fn with_field(mut self, field: Field) -> Self {
        self.fields.push(Requestable::Field(field));
        self
    }

    /// Add a nested select
    pub fn with_select(mut self, select: Select) -> Self {
        self.fields.push(Requestable::Select(Box::new(select)));
        self
    }

    /// Set the field name (for nested selects where field name differs from collection name)
    pub fn with_field_name(mut self, name: impl Into<String>) -> Self {
        self.field.name = name.into();
        self
    }

    /// Add an aggregate
    pub fn with_aggregate(mut self, aggregate: Aggregate) -> Self {
        self.fields.push(Requestable::Aggregate(aggregate));
        self
    }

    /// Add a similarity computation
    pub fn with_similarity(mut self, similarity: Similarity) -> Self {
        self.fields.push(Requestable::Similarity(similarity));
        self
    }

    /// Add a full-text search scoring request
    pub fn with_fulltext_search(mut self, fts: FullTextSearch) -> Self {
        self.fields.push(Requestable::FullTextSearch(fts));
        self
    }

    /// Set filter
    pub fn with_filter(mut self, filter: Filter) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Set limit
    pub fn with_limit(mut self, limit: u64) -> Self {
        self.limit = Some(Limit::limit_only(limit));
        self
    }

    /// Set limit and offset
    pub fn with_limit_offset(mut self, limit: u64, offset: u64) -> Self {
        self.limit = Some(Limit::new(Some(limit), offset));
        self
    }

    /// Set order by
    pub fn with_order(mut self, order_by: OrderBy) -> Self {
        self.order_by = Some(order_by);
        self
    }

    /// Set group by
    pub fn with_group_by(mut self, group_by: GroupBy) -> Self {
        self.group_by = Some(group_by);
        self
    }

    /// Set doc ID filter
    pub fn with_doc_ids(mut self, doc_ids: Vec<String>) -> Self {
        self.doc_ids = Some(doc_ids);
        self
    }

    /// Set CID filter
    pub fn with_cid(mut self, cid: String) -> Self {
        self.cid = Some(vec![cid]);
        self
    }

    /// Show deleted documents
    pub fn with_show_deleted(mut self) -> Self {
        self.show_deleted = true;
        self
    }

    /// Get all requested simple fields (not nested selects or aggregates)
    pub fn requested_fields(&self) -> Vec<&Field> {
        self.fields
            .iter()
            .filter_map(|r| match r {
                Requestable::Field(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    /// Create a version of this Select filtered to a specific document ID.
    ///
    /// This is used by subscriptions to efficiently query only the document
    /// that was updated, rather than re-executing the full query.
    ///
    /// If the Select already has doc_ids set, they are preserved and the
    /// new doc_id is added if not already present.
    pub fn to_subscription_select(&self, doc_id: String) -> Self {
        let mut select = self.clone();
        match &mut select.doc_ids {
            Some(ids) => {
                // Add doc_id if not already present
                if !ids.contains(&doc_id) {
                    ids.push(doc_id);
                }
            }
            None => {
                select.doc_ids = Some(vec![doc_id]);
            }
        }
        select
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_order_direction() {
        assert_eq!(OrderDirection::parse("ASC"), Some(OrderDirection::Asc));
        assert_eq!(OrderDirection::parse("desc"), Some(OrderDirection::Desc));
        assert_eq!(OrderDirection::parse("invalid"), None);
    }

    #[test]
    fn test_field_output_name() {
        let f = Field::new("name");
        assert_eq!(f.output_name(), "name");

        let f = Field::with_alias("name", "userName");
        assert_eq!(f.output_name(), "userName");
    }

    #[test]
    fn test_aggregate_type() {
        assert_eq!(AggregateType::parse("COUNT"), Some(AggregateType::Count));
        assert_eq!(AggregateType::parse("AVG"), Some(AggregateType::Average));
        assert_eq!(AggregateType::parse("invalid"), None);
    }

    #[test]
    fn test_select_builder() {
        let select = Select::new("users")
            .with_field(Field::new("name"))
            .with_field(Field::new("age"))
            .with_limit(10);

        assert_eq!(select.collection_name, "users");
        assert_eq!(select.fields.len(), 2);
        assert!(select.limit.is_some());
        assert_eq!(select.limit.as_ref().unwrap().limit, Some(10));
    }

    #[test]
    fn test_order_by() {
        let order = OrderBy::new()
            .with_condition(OrderCondition::new("name", OrderDirection::Asc))
            .with_condition(OrderCondition::new("age", OrderDirection::Desc));

        assert_eq!(order.conditions.len(), 2);
        assert_eq!(order.conditions[0].direction, OrderDirection::Asc);
        assert_eq!(order.conditions[1].direction, OrderDirection::Desc);
    }

    #[test]
    fn test_aggregate() {
        let agg = Aggregate::sum(AggregateTarget::with_field("users", "age"));
        assert_eq!(agg.aggregate_type, AggregateType::Sum);
        assert_eq!(agg.targets[0].field_name, Some("age".to_string()));
    }

    #[test]
    fn test_to_subscription_select() {
        // Test adding doc_id when none present
        let select = Select::new("users").with_field(Field::new("name"));

        assert!(select.doc_ids.is_none());

        let filtered = select.to_subscription_select("doc-123".to_string());
        assert_eq!(filtered.doc_ids, Some(vec!["doc-123".to_string()]));
        assert_eq!(filtered.collection_name, "users");
        assert_eq!(filtered.fields.len(), 1);
    }

    #[test]
    fn test_to_subscription_select_with_existing_doc_ids() {
        // Test adding doc_id when some already present
        let select = Select::new("users")
            .with_field(Field::new("name"))
            .with_doc_ids(vec!["doc-1".to_string(), "doc-2".to_string()]);

        let filtered = select.to_subscription_select("doc-3".to_string());
        let doc_ids = filtered.doc_ids.unwrap();
        assert_eq!(doc_ids.len(), 3);
        assert!(doc_ids.contains(&"doc-1".to_string()));
        assert!(doc_ids.contains(&"doc-2".to_string()));
        assert!(doc_ids.contains(&"doc-3".to_string()));
    }

    #[test]
    fn test_to_subscription_select_no_duplicate() {
        // Test that existing doc_id is not duplicated
        let select = Select::new("users").with_doc_ids(vec!["doc-123".to_string()]);

        let filtered = select.to_subscription_select("doc-123".to_string());
        let doc_ids = filtered.doc_ids.unwrap();
        assert_eq!(doc_ids.len(), 1);
        assert_eq!(doc_ids[0], "doc-123");
    }
}
