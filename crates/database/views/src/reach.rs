//! The collections a view's stored select reads, as this node's definitions
//! resolve them: its root, every collection a relation selection, a relation
//! filter, a relation's ID or an aggregate's target reaches, as deep as the
//! select goes.
//!
//! What a view's output embeds is in the view's own rows, so a select that
//! reads another view needs none of the types that view embeds
//! (`defra.view.sync.view_only.role.view_source`).
//!
//! Read from the select and the definitions alone, never a source document,
//! so a view-only peer resolves a view as a maintaining node does.

use schema::{CollectionVersion, FieldKind};
use serde_json::{Map, Value};

/// What a view's select reaches on this node.
pub(crate) struct Reach<'held> {
    held: &'held [CollectionVersion],
    /// The held collections the select reads, its root first, each once.
    pub(crate) reached: Vec<&'held CollectionVersion>,
    /// Whether the select reads a collection this node does not hold.
    pub(crate) missing: bool,
}

impl<'held> Reach<'held> {
    /// Walks `select`, a view's stored select, against `held`, the collection
    /// versions that resolve its query: the active versions bound to a
    /// registered name.
    pub(crate) fn of(select: &Value, held: &'held [CollectionVersion]) -> Self {
        let mut reach = Self {
            held,
            reached: Vec::new(),
            missing: false,
        };
        let root = select
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match held.iter().find(|collection| collection.name == root) {
            Some(root) => {
                reach.note(root);
                reach.selection(root, select);
            }
            None => reach.missing = true,
        }
        reach
    }

    fn note(&mut self, collection: &'held CollectionVersion) {
        let seen = self
            .reached
            .iter()
            .any(|reached| reached.version_id == collection.version_id);
        if !seen {
            self.reached.push(collection);
        }
    }

    /// `select`, a selection of `collection`'s documents: its relation
    /// selections, its aggregates and its filter.
    fn selection(&mut self, collection: &'held CollectionVersion, select: &Value) {
        let fields = select
            .get("Fields")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for field in fields {
            self.field(collection, field);
        }
        if let Some(conditions) = select
            .get("Filter")
            .and_then(|filter| filter.get("Conditions"))
            .and_then(Value::as_object)
        {
            self.conditions(collection, conditions);
        }
    }

    fn field(&mut self, collection: &'held CollectionVersion, field: &Value) {
        if let Some(targets) = field.get("Targets").and_then(Value::as_array) {
            for target in targets {
                self.aggregate(collection, target);
            }
            return;
        }
        let name = field
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if field.get("Fields").is_none() {
            self.relation_id(collection, name);
            return;
        }
        match self.related(collection, name) {
            Related::Held(target) => {
                self.note(target);
                self.selection(target, field);
            }
            Related::Missing => self.missing = true,
            Related::Embedded => {}
            Related::NotARelation => self.selection(collection, field),
        }
    }

    /// `name`, when it is `_<relation>ID` on the side of the relation that does
    /// not store the link: the ID is read from the related document. On the
    /// side that stores it, the ID is a field of the document itself.
    fn relation_id(&mut self, collection: &'held CollectionVersion, name: &str) {
        let Some(relation) = name
            .strip_prefix('_')
            .and_then(|name| name.strip_suffix("ID"))
        else {
            return;
        };
        if collection
            .field_by_name(relation)
            .is_none_or(|field| field.is_primary)
        {
            return;
        }
        match self.related(collection, relation) {
            Related::Held(related) => self.note(related),
            Related::Missing => self.missing = true,
            Related::Embedded | Related::NotARelation => {}
        }
    }

    /// An aggregate's target: a relation of `collection`, or a field of its own.
    fn aggregate(&mut self, collection: &'held CollectionVersion, target: &Value) {
        let name = target
            .get("HostName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match self.related(collection, name) {
            Related::Held(related) => {
                self.note(related);
                if let Some(conditions) = target
                    .get("Filter")
                    .and_then(|filter| filter.get("Conditions"))
                    .and_then(Value::as_object)
                {
                    self.conditions(related, conditions);
                }
            }
            Related::Missing => self.missing = true,
            Related::Embedded | Related::NotARelation => {}
        }
    }

    /// Conditions on `collection`'s documents: logical operators over more
    /// of them, or each field's conditions under its name. A relation is one
    /// whatever its name starts with, so it is looked for first.
    fn conditions(
        &mut self,
        collection: &'held CollectionVersion,
        conditions: &Map<String, Value>,
    ) {
        for (key, value) in conditions {
            let nested = nested(value);
            match self.related(collection, key) {
                Related::Held(related) => {
                    self.note(related);
                    nested
                        .into_iter()
                        .for_each(|inner| self.conditions(related, inner));
                }
                Related::Missing => self.missing = true,
                Related::Embedded => {}
                Related::NotARelation if key.starts_with('_') => {
                    self.relation_id(collection, key);
                    nested
                        .into_iter()
                        .for_each(|inner| self.conditions(collection, inner));
                }
                Related::NotARelation => {}
            }
        }
    }

    fn related(&self, collection: &CollectionVersion, name: &str) -> Related<'held> {
        let Some(field) = collection.fields.iter().find(|field| field.name == name) else {
            return Related::NotARelation;
        };
        if !field.kind.is_relation() {
            return Related::NotARelation;
        }
        schema::related_collection(collection, &field.kind, self.held).map_or_else(
            || match collection.query.is_some() || collection.is_embedded_only {
                true => Related::Embedded,
                false => Related::Missing,
            },
            Related::Held,
        )
    }
}

/// What a field name of a collection reaches.
enum Related<'held> {
    /// A relation to a collection this node holds.
    Held(&'held CollectionVersion),
    /// A relation to a collection this node does not hold.
    Missing,
    /// A view's field whose type this node does not hold: the view's rows
    /// hold its values.
    Embedded,
    /// A field of the document itself, or no field of that name.
    NotARelation,
}

/// The condition objects a value holds: itself, or each of a list's.
fn nested(value: &Value) -> Vec<&Map<String, Value>> {
    match value {
        Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
        Value::Object(map) => vec![map],
        _ => Vec::new(),
    }
}
