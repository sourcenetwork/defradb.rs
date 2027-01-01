//! Collection-scoped NAC target resolution for parsed GraphQL operations.
//!
//! Maps a [`ParsedOperation`] to the ordered, deduplicated list of
//! `(CheckScope, NodePermission)` checks required before execution: every
//! collection the operation reads or writes (root collections, nested relation
//! selections, general joins, top-level/nested aggregates, relation filters,
//! relation ordering, and collection-scoped system queries such as
//! `_documentArrivals`) resolves to its stable `collection_id`; operations
//! naming no single collection (`_commits`, or an unresolved collection /
//! relation target) fail closed onto [`CheckScope::Node`]. A collection the
//! provider could not be asked about (it answered with an error) is not an
//! unresolved one: the provider's error is returned so the request fails with
//! it, never as a refusal the node arm decided.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, FieldDescription, FieldKind};
use serde_json::Value as JsonValue;

use crate::collection_provider::CollectionProvider;
use crate::error::Result;
use crate::mapper::{Aggregate, Filter, Mutation, MutationType, OrderBy, Requestable, Select};
use crate::query_parse::ParsedOperation;

/// Which NAC object a permission check evaluates against.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum CheckScope {
    /// Evaluate `collection:<collection_id>#perm` (node arm first, then
    /// collection relations).
    Collection(String),
    /// Evaluate `node#perm`.
    Node,
}

/// What one operation's walk decided: the checks to make, and every
/// collection it decided, by name, for the backstop under it
/// ([`super::scoped_fetcher::ScopedFetcher`]).
#[derive(Debug, Default)]
pub(crate) struct WalkedTargets {
    /// The checks to make, in request order, deduplicated.
    pub checks: Vec<ScopedCheck>,
    /// Every collection the walk decided, by name. A read the walk did not
    /// decide through a collection outside this set is a refusal.
    pub decided: Arc<super::scoped_fetcher::DecidedCollections>,
}

impl WalkedTargets {
    /// The checks to make. A step the walk could not resolve is decided on
    /// the node and names no collection.
    pub(crate) fn checks(&self) -> &[ScopedCheck] {
        &self.checks
    }

    /// The walk's decided set, or `None` when it decided no collection, or a
    /// collection whose own reads reach others it does not decide: a request
    /// with nothing to enforce gets no backstop.
    pub(crate) fn backstop(&self) -> Option<Arc<super::scoped_fetcher::DecidedCollections>> {
        (!self.decided.is_empty() && !self.decided.is_deferred()).then(|| Arc::clone(&self.decided))
    }
}

/// One scoped NAC check required by a GraphQL operation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ScopedCheck {
    pub scope: CheckScope,
    pub permission: NodePermission,
}

impl ScopedCheck {
    pub(crate) fn collection(collection_id: String, permission: NodePermission) -> Self {
        if collection_id.is_empty() {
            Self::node(permission)
        } else {
            Self {
                scope: CheckScope::Collection(collection_id),
                permission,
            }
        }
    }

    pub(crate) fn node(permission: NodePermission) -> Self {
        Self {
            scope: CheckScope::Node,
            permission,
        }
    }
}

/// Resolve every `(CheckScope, NodePermission)` check `parsed` requires, in
/// request order and deduplicated.
pub(crate) async fn checks_for_operation(
    parsed: &ParsedOperation,
    provider: &dyn CollectionProvider,
) -> Result<WalkedTargets> {
    let mut collector = ScopeCollector::new(provider);
    match parsed {
        ParsedOperation::Introspection { .. } => return Ok(WalkedTargets::default()),
        ParsedOperation::Query { selects, .. } => {
            for select in selects {
                collector.visit_root_select(select).await?;
            }
        }
        ParsedOperation::Subscription { select } => {
            collector.visit_root_select(select).await?;
        }
        ParsedOperation::Mutation { mutations, .. } => {
            collector.visit_mutations(mutations).await?;
        }
        ParsedOperation::Export(plan) => {
            // An export's steps are decided one at a time, each with the
            // variables and directives the steps before it produced, so this
            // walk decides only the statically unconditional roots: a
            // conditional root, or a collection a step reaches through a
            // relation, a filter or an order, is decided by the step's own
            // walk. The set here would therefore be the roots alone, and each
            // step reads through a fetcher under it, so it is left deferred:
            // the steps enforce their own sets.
            collector.decided.defer();
            for (name, perm) in plan.root_targets() {
                match name {
                    Some(name) => match collector.resolve_by_name(&name).await? {
                        Some(col) => collector.push_collection(&col, perm),
                        None => collector.push_node(perm),
                    },
                    None => collector.push_node(perm),
                }
            }
        }
    }
    Ok(collector.finish())
}

/// Resolve every `(CheckScope, NodePermission)` check a slice of parsed
/// mutations requires (written collections plus every related collection read
/// by return fields, filters, joins, aggregates, or ordering).
pub(crate) async fn checks_for_mutations(
    mutations: &[Mutation],
    provider: &dyn CollectionProvider,
) -> Result<WalkedTargets> {
    let mut collector = ScopeCollector::new(provider);
    collector.visit_mutations(mutations).await?;
    Ok(collector.finish())
}

struct ScopeCollector<'a> {
    provider: &'a dyn CollectionProvider,
    by_name: RapidHashMap<String, Option<Arc<CollectionVersion>>>,
    by_id: RapidHashMap<String, Option<Arc<CollectionVersion>>>,
    all_collections: Option<Vec<Arc<CollectionVersion>>>,
    seen: RapidHashSet<ScopedCheck>,
    checks: Vec<ScopedCheck>,
    /// The collections the walk decided, by name: the reads
    /// [`super::scoped_fetcher::ScopedFetcher`] enforces.
    decided: super::scoped_fetcher::DecidedCollections,
}

impl<'a> ScopeCollector<'a> {
    fn new(provider: &'a dyn CollectionProvider) -> Self {
        Self {
            provider,
            by_name: RapidHashMap::default(),
            by_id: RapidHashMap::default(),
            all_collections: None,
            seen: RapidHashSet::new(),
            checks: Vec::new(),
            decided: Default::default(),
        }
    }

    fn finish(self) -> WalkedTargets {
        WalkedTargets {
            checks: self.checks,
            decided: Arc::new(self.decided),
        }
    }

    fn push(&mut self, check: ScopedCheck) {
        if self.seen.insert(check.clone()) {
            self.checks.push(check);
        }
    }

    /// Decide `permission` on `collection`: one check on its own object, and
    /// one name in the read set the backstop enforces.
    fn push_collection(&mut self, collection: &Arc<CollectionVersion>, permission: NodePermission) {
        // A view reads the collections its source query names, which the walk
        // does not resolve (their read is unchecked by design, `acp.md`, the
        // views requirement), and a `@chunk` collection reads its parent
        // through the chunk gate. Neither read set can be enforced here.
        if collection.query.is_some() || collection.chunk_of.is_some() {
            self.decided.defer();
        }
        self.decided.insert(&collection.name);
        // A `@chunk` field's documents live in the collection its parent
        // generates, which the walk does not decide: which chunks a reader
        // sees is the parent's chunk gate's, not the backstop's. A
        // `SIMILARITY` over a chunk embedding reads that collection here, so
        // it is allowed beside the parent it was decided through.
        self.decided.insert_all(collection.chunk_collection_names());
        let check = ScopedCheck::collection(collection.collection_id.to_owned(), permission);
        self.push(check);
    }

    fn push_node(&mut self, permission: NodePermission) {
        self.push(ScopedCheck::node(permission));
    }

    async fn resolve_by_name(&mut self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        if let Some(cached) = self.by_name.get(name) {
            return Ok(cached.clone());
        }
        let found = self.provider.get_collection(name).await?;
        if let Some(col) = &found {
            self.by_id
                .insert(col.collection_id.clone(), Some(Arc::clone(col)));
        }
        self.by_name.insert(name.to_owned(), found.clone());
        Ok(found)
    }

    async fn resolve_by_collection_id(
        &mut self,
        id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        if let Some(cached) = self.by_id.get(id) {
            return Ok(cached.clone());
        }
        let found = self.provider.get_collection_by_collection_id(id).await?;
        if let Some(col) = &found {
            self.by_name.insert(col.name.clone(), Some(Arc::clone(col)));
        }
        self.by_id.insert(id.to_owned(), found.clone());
        Ok(found)
    }

    async fn load_all_collections(&mut self) -> Result<&[Arc<CollectionVersion>]> {
        if self.all_collections.is_none() {
            let mut loaded = Vec::new();
            for name in self.provider.list_collections().await? {
                if let Some(col) = self.resolve_by_name(&name).await? {
                    loaded.push(col);
                }
            }
            self.all_collections = Some(loaded);
        }
        Ok(self.all_collections.as_deref().unwrap_or(&[]))
    }

    async fn resolve_field_relation_target(
        &mut self,
        parent: &Arc<CollectionVersion>,
        field: &FieldDescription,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        match &field.kind {
            FieldKind::SelfRef { relative_id, .. } => {
                if relative_id.is_empty() {
                    return Ok(Some(Arc::clone(parent)));
                }
                if let Some(parent_set) = &parent.collection_set {
                    let parent_set_id = parent_set.collection_set_id.clone();
                    let all = self.load_all_collections().await?;
                    if let Some(found) = all.iter().find(|c| {
                        c.collection_set.as_ref().is_some_and(|set| {
                            set.collection_set_id == parent_set_id
                                && set.relative_id.to_string() == *relative_id
                        })
                    }) {
                        return Ok(Some(Arc::clone(found)));
                    }
                }
                // Fall back to matching the partner side of the same relation_name
                // (mirrors planner resolution for circular collection-set relations).
                if let Some(rel_name) = &field.relation_name {
                    let rel_name = rel_name.clone();
                    let all = self.load_all_collections().await?;
                    if let Some(found) = all.iter().find(|c| {
                        c.collection_id != parent.collection_id
                            && c.fields
                                .iter()
                                .any(|f| f.relation_name.as_deref() == Some(rel_name.as_str()))
                    }) {
                        return Ok(Some(Arc::clone(found)));
                    }
                }
                Ok(None)
            }
            FieldKind::Relation { collection_id, .. } => {
                if collection_id.is_empty()
                    || collection_id == &parent.collection_id
                    || collection_id == &parent.version_id
                    || collection_id == &parent.name
                {
                    return Ok(Some(Arc::clone(parent)));
                }
                // O(1) direct lookup by stable collection_id first (avoids scanning catalog).
                if let Some(found) = self.resolve_by_collection_id(collection_id).await? {
                    return Ok(Some(found));
                }
                // Direct lookup by version_id (relations may pin a version ID).
                if let Some(found) = self
                    .provider
                    .get_collection_by_version_id(collection_id)
                    .await?
                {
                    return Ok(Some(found));
                }
                // Direct lookup by collection name (some tests / inline schemas use name).
                if let Some(found) = self.resolve_by_name(collection_id).await? {
                    return Ok(Some(found));
                }
                // Last-resort relation_name match across the catalog.
                if let Some(rel_name) = &field.relation_name {
                    let rel_name = rel_name.clone();
                    let all = self.load_all_collections().await?;
                    if let Some(found) = all.iter().find(|c| {
                        c.collection_id != parent.collection_id
                            && c.fields
                                .iter()
                                .any(|f| f.relation_name.as_deref() == Some(rel_name.as_str()))
                    }) {
                        return Ok(Some(Arc::clone(found)));
                    }
                }
                Ok(None)
            }
            FieldKind::Named { name, .. } => {
                if name == &parent.name {
                    return Ok(Some(Arc::clone(parent)));
                }
                self.resolve_by_name(name).await
            }
            _ => Ok(None),
        }
    }

    async fn visit_mutations(&mut self, mutations: &[Mutation]) -> Result<()> {
        for mutation in mutations {
            let perm = match mutation.mutation_type {
                MutationType::Truncate => NodePermission::CollectionTruncate,
                MutationType::Delete => NodePermission::DocumentDelete,
                MutationType::Add | MutationType::Update | MutationType::Upsert => {
                    NodePermission::DocumentUpdate
                }
            };
            match self.resolve_by_name(&mutation.collection_name).await? {
                Some(col) => {
                    self.push_collection(&col, perm);
                    if let Some(filter) = &mutation.filter {
                        self.visit_filter(filter, &col).await?;
                    }
                    self.visit_fields(&mutation.fields, &col).await?;
                }
                None => self.push_node(perm),
            }
        }
        Ok(())
    }

    async fn visit_root_select(&mut self, select: &Select) -> Result<()> {
        if select.collection_name == "_commits" {
            self.push_node(NodePermission::CollectionGet);
            return Ok(());
        }
        if matches!(
            select.collection_name.as_str(),
            "_documentArrivals" | "_documentUpdates" | "_jsonConflicts"
        ) {
            match select.arrival_collection.as_deref() {
                Some(name) => match self.resolve_by_name(name).await? {
                    Some(col) => {
                        self.push_collection(&col, NodePermission::CollectionGet);
                    }
                    None => self.push_node(NodePermission::CollectionGet),
                },
                None => self.push_node(NodePermission::CollectionGet),
            }
            return Ok(());
        }
        // Top-level aggregate (`COUNT(Users: {}, Books: {})` or `_avg(Users: {field: age})`):
        // parser sets `select.field.name` to the aggregate keyword (`agg.aggregate_type.as_str()`),
        // never to the collection name. A normal collection query whose sole field is a nested
        // aggregate (`{ Parent { _count(children: {}) } }`) has `select.field.name == "Parent"`
        // and must NOT take this branch.
        if select.fields.len() == 1 {
            if let Requestable::Aggregate(agg) = &select.fields[0] {
                if !agg.targets.is_empty() && select.field.name == agg.aggregate_type.as_str() {
                    for target in &agg.targets {
                        match self.resolve_by_name(&target.host_name).await? {
                            Some(col) => {
                                self.push_collection(&col, NodePermission::CollectionGet);
                                if let Some(filter) = &target.filter {
                                    self.visit_filter(filter, &col).await?;
                                }
                                if let Some(order) = &target.order {
                                    self.visit_order_by(order, &col).await?;
                                }
                            }
                            None => self.push_node(NodePermission::CollectionGet),
                        }
                    }
                    if let Some(filter) = &agg.filter {
                        if let Some(col) = self.resolve_by_name(&select.collection_name).await? {
                            self.visit_filter(filter, &col).await?;
                        }
                    }
                    return Ok(());
                }
            }
        }
        match self.resolve_by_name(&select.collection_name).await? {
            Some(col) => {
                self.push_collection(&col, NodePermission::CollectionGet);
                if let Some(filter) = &select.filter {
                    self.visit_filter(filter, &col).await?;
                }
                if let Some(order_by) = &select.order_by {
                    self.visit_order_by(order_by, &col).await?;
                }
                self.visit_fields(&select.fields, &col).await?;
            }
            None => self.push_node(NodePermission::CollectionGet),
        }
        Ok(())
    }

    fn visit_fields<'f>(
        &'f mut self,
        fields: &'f [Requestable],
        parent: &'f Arc<CollectionVersion>,
    ) -> MaybeBoxFuture<'f, Result<()>> {
        Box::pin(async move {
            for field in fields {
                match field {
                    Requestable::Select(sub) => {
                        if sub.general_join.is_some() {
                            match self.resolve_by_name(&sub.collection_name).await? {
                                Some(joined) => {
                                    self.push_collection(&joined, NodePermission::CollectionGet);
                                    if let Some(filter) = &sub.filter {
                                        self.visit_filter(filter, &joined).await?;
                                    }
                                    if let Some(order_by) = &sub.order_by {
                                        self.visit_order_by(order_by, &joined).await?;
                                    }
                                    self.visit_fields(&sub.fields, &joined).await?;
                                }
                                None => self.push_node(NodePermission::CollectionGet),
                            }
                        } else if sub.field.name == "GROUP" || sub.collection_name == "GROUP" {
                            if let Some(filter) = &sub.filter {
                                self.visit_filter(filter, parent).await?;
                            }
                            if let Some(order_by) = &sub.order_by {
                                self.visit_order_by(order_by, parent).await?;
                            }
                            self.visit_fields(&sub.fields, parent).await?;
                        } else if let Some(schema_field) = parent
                            .field_by_name(&sub.collection_name)
                            .or_else(|| parent.field_by_name(&sub.field.name))
                            .filter(|f| f.kind.is_relation())
                        {
                            match self
                                .resolve_field_relation_target(parent, schema_field)
                                .await?
                            {
                                Some(related) => {
                                    self.push_collection(&related, NodePermission::CollectionGet);
                                    if let Some(filter) = &sub.filter {
                                        self.visit_filter(filter, &related).await?;
                                    }
                                    if let Some(order_by) = &sub.order_by {
                                        self.visit_order_by(order_by, &related).await?;
                                    }
                                    self.visit_fields(&sub.fields, &related).await?;
                                }
                                None => self.push_node(NodePermission::CollectionGet),
                            }
                        }
                    }
                    Requestable::Aggregate(agg) => {
                        self.visit_nested_aggregate(agg, parent).await?;
                    }
                    Requestable::FullTextSearch(search) => {
                        // `BM25` over a dotted path follows the relation and
                        // scores the collection it reaches
                        // (`compute_fulltext_path_scores`), so each path is
                        // walked here like a plain relation read: a caller
                        // without `get-collection` on the reached collection is
                        // refused rather than handed its scores
                        // (`defra.acp.nac_collection_scope.isolation`).
                        for target in &search.target_fields {
                            self.visit_dotted_path(target, parent).await?;
                        }
                    }
                    Requestable::Field(field) => {
                        // A secondary relation's ID is not stored on the
                        // document: the planner reverse-looks it up with a
                        // scan of the collection the relation reaches
                        // (`planner/joins/secondary_id.rs`), so selecting it
                        // reads that collection. A primary relation's ID is
                        // the document's own field and reads nothing new.
                        if let Some(related) = self
                            .secondary_relation_id_target(&field.name, parent)
                            .await?
                        {
                            self.push_collection(&related, NodePermission::CollectionGet);
                        }
                    }
                    Requestable::Similarity(_) => {}
                    Requestable::Blob(blob) => {
                        // Only the schema tells a Blob from a related document
                        // whose fields carry the same names.
                        if let Some(schema_field) = parent
                            .field_by_name(&blob.field.name)
                            .filter(|f| f.kind.is_relation())
                        {
                            match self
                                .resolve_field_relation_target(parent, schema_field)
                                .await?
                            {
                                Some(related) => {
                                    self.push_collection(&related, NodePermission::CollectionGet)
                                }
                                None => self.push_node(NodePermission::CollectionGet),
                            }
                        }
                    }
                }
            }
            Ok(())
        })
    }

    /// The collection a secondary relation's ID field reads: `name` is
    /// `_<relation>ID`, `<relation>` is a relation of `parent` that is not
    /// primary (its ID is not a field of the document), and the planner
    /// reverse-looks the ID up by scanning the collection it reaches
    /// (`planner/joins/secondary_id.rs`). A primary relation's ID, or a name
    /// that is no relation ID, reads nothing beyond `parent`.
    async fn secondary_relation_id_target(
        &mut self,
        name: &str,
        parent: &Arc<CollectionVersion>,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let Some(relation_name) = name.strip_prefix('_').and_then(|n| n.strip_suffix("ID")) else {
            return Ok(None);
        };
        if relation_name.is_empty() {
            return Ok(None);
        }
        let Some(field) = parent
            .field_by_name(relation_name)
            .filter(|f| f.kind.is_relation() && !f.is_primary)
        else {
            return Ok(None);
        };
        match self.resolve_field_relation_target(parent, field).await? {
            // A relation whose collection cannot be resolved reads a
            // collection the walk cannot decide: fail closed onto the node.
            Some(related) => Ok(Some(related)),
            None => {
                self.push_node(NodePermission::CollectionGet);
                Ok(None)
            }
        }
    }

    /// Walk a dotted field path the way execution does: each segment before
    /// the last is a relation followed to its collection, and the collection
    /// reached is where the value is read. `BM25` over `beta.secret` therefore
    /// authorizes Beta, not only the collection the query starts from.
    async fn visit_dotted_path(
        &mut self,
        path: &str,
        parent: &Arc<CollectionVersion>,
    ) -> Result<()> {
        let mut current = Arc::clone(parent);
        let mut segments = path.split('.');
        let Some(first) = segments.next() else {
            return Ok(());
        };
        let mut segment = first;
        loop {
            let Some(field) = current
                .field_by_name(segment)
                .filter(|f| f.kind.is_relation())
            else {
                // A non-relation segment is a field of `current`, which the
                // caller already had to read, or an unknown one: nothing more
                // to authorize.
                return Ok(());
            };
            let Some(related) = self.resolve_field_relation_target(&current, field).await? else {
                // An unresolvable relation fails closed onto the node arm.
                self.push_node(NodePermission::CollectionGet);
                return Ok(());
            };
            // Every collection the path reaches is read: `beta.secret` reads
            // Beta's `secret` even though the last segment is not a relation.
            self.push_collection(&related, NodePermission::CollectionGet);
            match segments.next() {
                Some(next) => {
                    segment = next;
                    current = related;
                }
                None => return Ok(()),
            }
        }
    }

    async fn visit_nested_aggregate(
        &mut self,
        agg: &Aggregate,
        parent: &Arc<CollectionVersion>,
    ) -> Result<()> {
        for target in &agg.targets {
            if target.host_name.is_empty() || target.host_name == "GROUP" {
                if let Some(filter) = &target.filter {
                    self.visit_filter(filter, parent).await?;
                }
                if let Some(order) = &target.order {
                    self.visit_order_by(order, parent).await?;
                }
                continue;
            }
            if let Some(schema_field) = parent
                .field_by_name(&target.host_name)
                .filter(|f| f.kind.is_relation())
            {
                match self
                    .resolve_field_relation_target(parent, schema_field)
                    .await?
                {
                    Some(related) => {
                        self.push_collection(&related, NodePermission::CollectionGet);
                        if let Some(filter) = &target.filter {
                            self.visit_filter(filter, &related).await?;
                        }
                        if let Some(order) = &target.order {
                            self.visit_order_by(order, &related).await?;
                        }
                    }
                    None => self.push_node(NodePermission::CollectionGet),
                }
            } else if parent.field_by_name(&target.host_name).is_some() {
                // A field of this very collection that is not a relation — an
                // inline array a `COUNT` or `AVERAGE` walks — belongs to the
                // collection the caller already had to read, so it costs no
                // node arm. Sending it to the node refuses an owner its own
                // data (`defra.acp.nac_collection_scope.owner_permissions`).
                if let Some(filter) = &target.filter {
                    self.visit_filter(filter, parent).await?;
                }
                if let Some(order) = &target.order {
                    self.visit_order_by(order, parent).await?;
                }
            } else if let Some(col) = self.resolve_by_name(&target.host_name).await? {
                // A host that is no field of the parent is another collection
                // the caller aggregates over.
                self.push_collection(&col, NodePermission::CollectionGet);
                if let Some(filter) = &target.filter {
                    self.visit_filter(filter, &col).await?;
                }
                if let Some(order) = &target.order {
                    self.visit_order_by(order, &col).await?;
                }
            } else {
                self.push_node(NodePermission::CollectionGet);
            }
        }
        if let Some(filter) = &agg.filter {
            self.visit_filter(filter, parent).await?;
        }
        Ok(())
    }

    async fn visit_order_by(
        &mut self,
        order_by: &OrderBy,
        parent: &Arc<CollectionVersion>,
    ) -> Result<()> {
        for condition in &order_by.conditions {
            if condition.fields.len() <= 1 {
                continue;
            }
            let mut current = Arc::clone(parent);
            for segment in &condition.fields[..condition.fields.len() - 1] {
                let Some(schema_field) = current
                    .field_by_name(segment)
                    .filter(|f| f.kind.is_relation())
                else {
                    break;
                };
                match self
                    .resolve_field_relation_target(&current, schema_field)
                    .await?
                {
                    Some(related) => {
                        self.push_collection(&related, NodePermission::CollectionGet);
                        current = related;
                    }
                    None => {
                        self.push_node(NodePermission::CollectionGet);
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    async fn visit_filter(
        &mut self,
        filter: &Filter,
        parent: &Arc<CollectionVersion>,
    ) -> Result<()> {
        self.visit_filter_object(filter.conditions(), parent).await
    }

    fn visit_filter_object<'f>(
        &'f mut self,
        map: &'f serde_json::Map<String, JsonValue>,
        parent: &'f Arc<CollectionVersion>,
    ) -> MaybeBoxFuture<'f, Result<()>> {
        Box::pin(async move {
            for (key, value) in map {
                self.visit_filter_entry(key, value, parent).await?;
            }
            Ok(())
        })
    }

    fn visit_filter_entry<'f>(
        &'f mut self,
        key: &'f str,
        value: &'f JsonValue,
        parent: &'f Arc<CollectionVersion>,
    ) -> MaybeBoxFuture<'f, Result<()>> {
        Box::pin(async move {
            match key {
                "_and" | "_or" => {
                    if let JsonValue::Array(items) = value {
                        for item in items {
                            if let JsonValue::Object(map) = item {
                                self.visit_filter_object(map, parent).await?;
                            }
                        }
                    }
                }
                "_not" => {
                    if let JsonValue::Object(map) = value {
                        self.visit_filter_object(map, parent).await?;
                    }
                }
                _ => {
                    // A filter on a secondary relation's ID reads the
                    // collection the relation reaches, as selecting it does.
                    if let Some(related) = self.secondary_relation_id_target(key, parent).await? {
                        self.push_collection(&related, NodePermission::CollectionGet);
                    } else if let Some(schema_field) =
                        parent.field_by_name(key).filter(|f| f.kind.is_relation())
                    {
                        match self
                            .resolve_field_relation_target(parent, schema_field)
                            .await?
                        {
                            Some(related) => {
                                self.push_collection(&related, NodePermission::CollectionGet);
                                if let JsonValue::Object(map) = value {
                                    self.visit_filter_object(map, &related).await?;
                                }
                            }
                            None => self.push_node(NodePermission::CollectionGet),
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use schema::{CType, CollectionSetDescription, FieldDescription, FieldKind};

    use super::*;
    use crate::collection_provider::StaticCollectionProvider;
    use crate::error::{QueryError, TransactionError};
    use crate::executor::{QueryExecutor, QueryRequest};
    use crate::query_parse::parse_request_with_limits;
    use crate::txn::{TransactionHandle, TransactionRegistry};
    use crate::QueryLimits;

    /// A provider whose lookup of one collection fails, as a store read would.
    struct FailingProvider {
        inner: StaticCollectionProvider,
        failing: &'static str,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl CollectionProvider for FailingProvider {
        async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
            if name == self.failing {
                return Err(QueryError::internal("the store read failed"));
            }
            self.inner.get_collection(name).await
        }

        async fn get_collection_by_collection_id(
            &self,
            collection_id: &str,
        ) -> Result<Option<Arc<CollectionVersion>>> {
            if collection_id == self.failing {
                return Err(QueryError::internal("the store read failed"));
            }
            self.inner
                .get_collection_by_collection_id(collection_id)
                .await
        }

        async fn list_collections(&self) -> Result<Vec<String>> {
            self.inner.list_collections().await
        }
    }

    /// A registry that refuses every check, so a provider failure read as an
    /// unresolved collection would surface as a refusal instead.
    struct RefusingRegistry;

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl TransactionRegistry for RefusingRegistry {
        fn abandon(&self, _handle: &TransactionHandle) {}

        async fn begin(&self, _readonly: bool) -> Result<TransactionHandle> {
            Err(TransactionError::not_supported("transactions are not supported").into())
        }

        async fn commit(&self, _handle: &TransactionHandle) -> Result<()> {
            Err(TransactionError::not_supported("transactions are not supported").into())
        }

        async fn discard(&self, _handle: &TransactionHandle) -> Result<()> {
            Err(TransactionError::not_supported("transactions are not supported").into())
        }

        async fn check_node_access_as(
            &self,
            _context: &defra_core::RequestContext,
            permission: NodePermission,
        ) -> Result<()> {
            Err(TransactionError::operation(format!(
                "not authorized to perform operation. Permission: {}",
                permission.as_str()
            ))
            .into())
        }
    }

    fn sample_provider() -> StaticCollectionProvider {
        let mut author = CollectionVersion::new(
            "Author",
            "v-author",
            "cid-author",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "name", FieldKind::string(), CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "books",
                    FieldKind::relation("cid-book", true),
                    CType::None,
                ),
            ],
        );
        author.collection_id = "cid-author".to_owned();

        let mut book = CollectionVersion::new(
            "Book",
            "v-book",
            "cid-book",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "title", FieldKind::string(), CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "author",
                    FieldKind::relation("cid-author", false),
                    CType::None,
                ),
            ],
        );
        book.collection_id = "cid-book".to_owned();

        let mut review = CollectionVersion::new(
            "Review",
            "v-review",
            "cid-review",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "body", FieldKind::string(), CType::LwwRegister),
                FieldDescription::new("3", "audio", FieldKind::blob(), CType::LwwRegister),
            ],
        );
        review.collection_id = "cid-review".to_owned();

        // Circular collection-set pair using SelfRef relative IDs ("0" and "1").
        let mut node_a = CollectionVersion::new(
            "CycleA",
            "v-cycle-a",
            "cid-cycle-a",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "label", FieldKind::string(), CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "peer",
                    FieldKind::SelfRef {
                        relative_id: "1".into(),
                        is_array: false,
                    },
                    CType::None,
                ),
            ],
        );
        node_a.collection_id = "cid-cycle-a".to_owned();
        node_a.collection_set = Some(CollectionSetDescription {
            collection_set_id: "set-1".into(),
            relative_id: 0,
        });

        let mut node_b = CollectionVersion::new(
            "CycleB",
            "v-cycle-b",
            "cid-cycle-b",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "secret", FieldKind::string(), CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "back",
                    FieldKind::SelfRef {
                        relative_id: "0".into(),
                        is_array: false,
                    },
                    CType::None,
                ),
            ],
        );
        node_b.collection_id = "cid-cycle-b".to_owned();
        node_b.collection_set = Some(CollectionSetDescription {
            collection_set_id: "set-1".into(),
            relative_id: 1,
        });

        StaticCollectionProvider::new(vec![author, book, review, node_a, node_b])
    }

    async fn resolve(query: &str) -> Vec<ScopedCheck> {
        resolve_walked(query).await.checks
    }

    async fn resolve_walked(query: &str) -> WalkedTargets {
        let provider = sample_provider();
        let parsed = parse_request_with_limits(query, None, None, QueryLimits::default()).unwrap();
        checks_for_operation(&parsed, &provider).await.unwrap()
    }

    /// The backstop's set is exactly the collections the checks name: one
    /// member per collection decided, and none for a step on the node.
    #[test]
    fn the_decided_set_names_every_checked_collection_and_only_those() {
        workers::block_on(async {
            let walked = resolve_walked(
                r#"{ Author { name books { title author { name } } } Book(filter: { author: { name: { _eq: "A" } } }) { title } }"#,
            )
            .await;
            let backstop = walked.backstop().expect("two collections were decided");
            assert!(backstop.allows("Author"));
            assert!(backstop.allows("Book"));
            assert!(!backstop.allows("Review"));

            // An export's steps decide their own sets, so the request-level
            // walk enforces none.
            assert!(
                resolve_walked(r#"query { Author { name @export(as: "n") } Review(filter: { body: { _eq: $n } }) { body } }"#)
                    .await
                    .backstop()
                    .is_none()
            );

            // A step the walk cannot resolve is decided on the node and adds
            // no name: a request naming no collection has no set to enforce.
            assert!(resolve_walked("{ Missing { name } }").await.backstop().is_none());
            assert!(resolve_walked("{ _commits { cid } }").await.backstop().is_none());
        })
        .unwrap();
    }

    #[test]
    fn resolves_query_nested_relation_filter_join_aggregate_and_system_targets() {
        workers::block_on(async {
            // Simple query resolves to collection:<cid>#get-collection.
            assert_eq!(
                resolve("{ Author { name } }").await,
                vec![ScopedCheck::collection(
                    "cid-author".into(),
                    NodePermission::CollectionGet
                )]
            );

            // Unknown collection falls back to node#get-collection.
            assert_eq!(
                resolve("{ Missing { name } }").await,
                vec![ScopedCheck::node(NodePermission::CollectionGet)]
            );

            // Nested relation selection includes target collection, deduplicated.
            assert_eq!(
                resolve("{ Author { name books { title author { name } } } }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );

            // Relation filter without selecting relation fields still includes target.
            assert_eq!(
                resolve(r#"{ Book(filter: { _and: [{ author: { name: { _eq: "A" } } }] }) { title } }"#)
                    .await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );

            // Relation ordering includes every related collection traversed by order_by.
            assert_eq!(
                resolve("{ Book(order: { author: { name: ASC } }) { title } }").await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );

            // Collection-set SelfRef relation resolves sibling by relative_id.
            assert_eq!(
                resolve("{ CycleA { label peer { secret } } }").await,
                vec![
                    ScopedCheck::collection("cid-cycle-a".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-cycle-b".into(), NodePermission::CollectionGet),
                ]
            );

            // Sole nested aggregate MUST still check enclosing parent AND related target
            // (never misclassified as a top-level aggregate).
            assert_eq!(
                resolve("{ Author { COUNT(books: {}) } }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );

            // General _join includes joined collection.
            assert_eq!(
                resolve(r#"{ Author { name _join(collection: "Review", on: {name: "body"}) { body } } }"#)
                    .await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-review".into(), NodePermission::CollectionGet),
                ]
            );

            // Top-level aggregate covers every aggregate target.
            assert_eq!(
                resolve("{ COUNT(Author: {}, Book: {}) }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );

            // _commits stays node-wide; _documentArrivals scopes to named collection.
            assert_eq!(
                resolve("{ _commits { cid } }").await,
                vec![ScopedCheck::node(NodePermission::CollectionGet)]
            );
            assert_eq!(
                resolve(r#"{ _documentArrivals(collection: "Book") { docID } }"#).await,
                vec![ScopedCheck::collection(
                    "cid-book".into(),
                    NodePermission::CollectionGet
                )]
            );

            // Mutations map add/update/upsert -> DocumentUpdate, delete -> DocumentDelete,
            // truncate -> CollectionTruncate, and also capture relation return fields.
            assert_eq!(
                resolve(r#"mutation { create_Book(input: {title: "x"}) { _docID author { name } } }"#)
                    .await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::DocumentUpdate),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve(r#"mutation { delete_Book(docID: "bae-1") { _docID } }"#).await,
                vec![ScopedCheck::collection(
                    "cid-book".into(),
                    NodePermission::DocumentDelete
                )]
            );
            assert_eq!(
                resolve("mutation { truncate_Review }").await,
                vec![ScopedCheck::collection(
                    "cid-review".into(),
                    NodePermission::CollectionTruncate
                )]
            );

            // Subscription resolves target collection + nested relation.
            assert_eq!(
                resolve("subscription { Book { title author { name } } }").await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );

            // @export query resolves unconditional root targets and leaves
            // the request-level set deferred: each step's own walk decides
            // the collections that step reads, and a root-only set installed
            // here would refuse a step's relation or a conditional root.
            assert_eq!(
                resolve(r#"query { Author { name @export(as: "n") } Review(filter: { body: { _eq: $n } }) { body } }"#)
                    .await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-review".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve(r#"query($skipRev: Boolean!) { Author { name @export(as: "n") } Review(filter: { body: { _eq: $n } }) @skip(if: $skipRev) { body } }"#)
                    .await,
                vec![ScopedCheck::collection(
                    "cid-author".into(),
                    NodePermission::CollectionGet
                )]
            );
        })
        .unwrap();
    }

    /// Selecting a secondary relation's ID reads the collection that holds
    /// the relation's other side: the ID is not a field of the document, so
    /// the planner reverse-looks it up with a scan of that collection
    /// (`planner/joins/secondary_id.rs`). A filter on it reads the same
    /// collection, and a selected field with no relation behind it reads
    /// nothing new.
    #[test]
    fn a_secondary_relation_id_reads_the_collection_it_reaches() {
        workers::block_on(async {
            // `Book.author` is the relation's secondary side, so `Book`'s
            // `_authorID` is the reverse lookup into `Author`.
            assert_eq!(
                resolve("{ Book { title _authorID } }").await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve(r#"{ Book(filter: {_authorID: {_eq: "bae-1"}}) { title } }"#).await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );
            // A selected field with no relation behind it is the document's
            // own, so it decides nothing else.
            assert_eq!(
                resolve("{ Book { _docID title } }").await,
                vec![ScopedCheck::collection(
                    "cid-book".into(),
                    NodePermission::CollectionGet
                )]
            );
        })
        .unwrap();
    }

    /// A relation whose selection names only a Blob's members is decided as
    /// the relation it is, and a real Blob field asks for nothing more.
    #[test]
    fn a_relation_read_by_the_names_of_a_blobs_members_is_decided() {
        workers::block_on(async {
            assert_eq!(
                resolve("{ Author { books { size } } }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve("{ Author { books { length: size __typename } } }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve("{ Author { books { author { hash bytes } } } }").await,
                vec![
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                    ScopedCheck::collection("cid-book".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve(r#"mutation { create_Book(input: {title: "x"}) { author { size } } }"#)
                    .await,
                vec![
                    ScopedCheck::collection("cid-book".into(), NodePermission::DocumentUpdate),
                    ScopedCheck::collection("cid-author".into(), NodePermission::CollectionGet),
                ]
            );
            assert_eq!(
                resolve("{ Review { audio { hash size bytes } } }").await,
                vec![ScopedCheck::collection(
                    "cid-review".into(),
                    NodePermission::CollectionGet
                )]
            );
            let walked = resolve_walked("{ Author { books { size } } }").await;
            let backstop = walked.backstop().expect("both collections were decided");
            assert!(backstop.allows("Book"));
        })
        .unwrap();
    }

    /// The backstop's set carries the collection a secondary relation ID reads,
    /// so a caller granted `reader` on both collections reads the ID instead of
    /// being refused by the backstop for a scan the walk predicted.
    #[test]
    fn the_decided_set_carries_the_collection_a_secondary_id_reads() {
        workers::block_on(async {
            let walked = resolve_walked("{ Book { title _authorID } }").await;
            let backstop = walked.backstop().expect("both collections were decided");
            assert!(backstop.allows("Book"));
            assert!(backstop.allows("Author"));
        })
        .unwrap();
    }

    /// A lookup that fails is the provider's error, not an unresolved
    /// collection: the resolution returns it instead of failing closed onto
    /// the node arm.
    #[test]
    fn a_failing_lookup_is_the_providers_error() {
        workers::block_on(async {
            let provider = FailingProvider {
                inner: sample_provider(),
                failing: "Book",
            };
            let parsed =
                parse_request_with_limits("{ Book { title } }", None, None, QueryLimits::default())
                    .unwrap();
            let error = checks_for_operation(&parsed, &provider)
                .await
                .expect_err("a failing lookup is an error");
            assert_eq!(error.to_string(), "internal error: the store read failed");
        })
        .unwrap();
    }

    /// The request fails with the provider's error. With the error swallowed
    /// it resolved to `node#get-collection`, which the refusing registry
    /// answered with Go's refusal — a caller told it lacked a permission
    /// instead of being told the read failed.
    #[test]
    fn a_failing_lookup_fails_the_request_with_the_providers_error() {
        workers::block_on(async {
            let provider = Arc::new(FailingProvider {
                inner: sample_provider(),
                failing: "Book",
            });
            let runner = crate::runner::QueryRunner::with_registry_and_provider(
                crate::test_utils::MockFetcher::new(),
                provider,
                RefusingRegistry,
            );
            // `_documentArrivals` names its collection in an argument, so the
            // request's validation never loads it: the scoped check does.
            let response = runner
                .execute(QueryRequest::new(
                    r#"{ _documentArrivals(collection: "Book") { docID } }"#,
                ))
                .await;
            let [error] = response.errors.as_slice() else {
                panic!("expected one error, got {:?}", response.errors);
            };
            assert_eq!(error.message, "internal error: the store read failed");
            assert!(
                !error
                    .message
                    .starts_with("not authorized to perform operation"),
                "{error:?}"
            );
        })
        .unwrap();
    }
}
