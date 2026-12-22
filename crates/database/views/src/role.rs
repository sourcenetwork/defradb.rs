//! Which role a node takes for a view when a build starts
//! (`defra.view.sync.view_only.role`, `proofs/tla/ViewRoleChange.tla`): it
//! maintains the view when every collection the view's query reads, through
//! relations and the collections a filter or an aggregate reaches, exists on
//! it; otherwise it is a view-only peer, and the build is a switch.
//!
//! The decision reads only the view's stored select and the definitions of
//! the collections the node holds, never a source document.

use schema::{CollectionVersion, FieldKind};
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// What a node does for a view whose build starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewRole {
    /// The node holds every collection the view reads and rebuilds the view
    /// from the source documents it holds.
    #[default]
    Maintains,
    /// The node lacks a collection the view reads: it serves output pulled
    /// from peers, and its builds are switches.
    ViewOnly,
}

/// The role this node takes for `view`, given `held`, the collection versions
/// that resolve its query: the active versions bound to a registered name.
pub fn view_role(view: &CollectionVersion, held: &[CollectionVersion]) -> Result<ViewRole> {
    let source = view
        .query
        .as_ref()
        .ok_or_else(|| Error::NotAView(view.name.clone()))?;
    let root = source
        .query
        .get("Name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(root) = held.iter().find(|collection| collection.name == root) else {
        return Ok(ViewRole::ViewOnly);
    };
    let reads = Reads { held };
    Ok(if reads.selection(root, &source.query) {
        ViewRole::Maintains
    } else {
        ViewRole::ViewOnly
    })
}

/// The collections a node holds, looked up as a query's relations reach them.
struct Reads<'held> {
    held: &'held [CollectionVersion],
}

impl<'held> Reads<'held> {
    /// Whether every collection `select`, a selection of `collection`'s
    /// documents, reaches is held: through its relation selections, its
    /// aggregates and its filter.
    fn selection(&self, collection: &CollectionVersion, select: &Value) -> bool {
        let fields = select
            .get("Fields")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let filter = select
            .get("Filter")
            .and_then(|filter| filter.get("Conditions"))
            .and_then(Value::as_object);
        fields.iter().all(|field| self.field(collection, field))
            && filter.is_none_or(|conditions| self.conditions(collection, conditions))
    }

    fn field(&self, collection: &CollectionVersion, field: &Value) -> bool {
        if let Some(targets) = field.get("Targets").and_then(Value::as_array) {
            return targets
                .iter()
                .all(|target| self.aggregate(collection, target));
        }
        if field.get("Fields").is_none() {
            return true;
        }
        let name = field
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match self.related(collection, name) {
            Related::Held(target) => self.selection(target, field),
            Related::Missing => false,
            Related::NotARelation => self.selection(collection, field),
        }
    }

    /// An aggregate's target: a relation of `collection`, or a field of its own.
    fn aggregate(&self, collection: &CollectionVersion, target: &Value) -> bool {
        let name = target
            .get("HostName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match self.related(collection, name) {
            Related::Held(related) => target
                .get("Filter")
                .and_then(|filter| filter.get("Conditions"))
                .and_then(Value::as_object)
                .is_none_or(|conditions| self.conditions(related, conditions)),
            Related::Missing => false,
            Related::NotARelation => true,
        }
    }

    /// Conditions on `collection`'s documents: logical operators over more
    /// of them, or each field's conditions under its name.
    fn conditions(&self, collection: &CollectionVersion, conditions: &Map<String, Value>) -> bool {
        conditions.iter().all(|(key, value)| {
            let nested = nested(value);
            if key.starts_with('_') {
                return nested
                    .into_iter()
                    .all(|inner| self.conditions(collection, inner));
            }
            match self.related(collection, key) {
                Related::Held(related) => nested
                    .into_iter()
                    .all(|inner| self.conditions(related, inner)),
                Related::Missing => false,
                Related::NotARelation => true,
            }
        })
    }

    fn related(&self, collection: &CollectionVersion, name: &str) -> Related<'held> {
        let Some(field) = collection.fields.iter().find(|field| field.name == name) else {
            return Related::NotARelation;
        };
        match &field.kind {
            FieldKind::Relation { collection_id, .. } => self
                .held
                .iter()
                .find(|held| &held.collection_id == collection_id)
                .map_or(Related::Missing, Related::Held),
            FieldKind::Named { name, .. } => self
                .held
                .iter()
                .find(|held| &held.name == name)
                .map_or(Related::Missing, Related::Held),
            FieldKind::SelfRef { .. } => self
                .held
                .iter()
                .find(|held| held.collection_id == collection.collection_id)
                .map_or(Related::Missing, Related::Held),
            _ => Related::NotARelation,
        }
    }
}

/// What a field name of a collection reaches.
enum Related<'held> {
    /// A relation to a collection this node holds.
    Held(&'held CollectionVersion),
    /// A relation to a collection this node does not hold.
    Missing,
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
