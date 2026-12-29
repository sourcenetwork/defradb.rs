//! Table rules and schema changes: `CREATE TABLE`, `CREATE INDEX`,
//! `ALTER TABLE` and `DROP`, which change the definition of a collection as
//! the session's caller, in the session's open transaction. Outside one, a
//! statement runs in a transaction of its own that commits when the whole
//! statement has been applied and is discarded when any part of it fails.

use acp::nac::NodePermission;
use identity::auth::Caller;
use pgwire::error::{PgWireError, PgWireResult};
use query::{QueryExecutor, TransactionGuard, TransactionHandle};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{
    CollectionVersion, IfExists, IndexDescription, IndexKind, IndexedFieldDescription,
    OrderedIndexDescription,
};
use tracing::warn;

use crate::bridge::{self, AlterStep, IndexSpec};
use crate::metadata::ParsedForeignKey;

use super::execute::Referencing;
use super::{
    access_error, pg_error, query_error, response_error, session_context, DefraQueryHandler,
};

/// Documents read and purged in one step of emptying a table.
const PURGE_PAGE: usize = 1_000;

/// Rows read in one step of checking a unique index against the rows it
/// would index.
const KEY_PAGE: usize = 1_000;

/// The collection each table a reference names was in the transaction that
/// checked it, as [`DefraQueryHandler::authorize_foreign_keys`] reports it.
pub(super) type Bound = Vec<(String, Option<String>)>;

/// The transaction a schema change runs in.
pub(super) struct DdlScope<'a> {
    pub(super) context: defra_core::RequestContext,
    handle: TransactionHandle,
    /// The transaction this scope began and finishes. `None` when the session
    /// has one open, which stays the session's to commit or discard.
    guard: Option<TransactionGuard<'a, dyn QueryExecutor>>,
}

impl DdlScope<'_> {
    pub(super) fn txn(&self) -> &str {
        self.handle.as_str()
    }

    /// The transaction this scope began, which it commits itself: `None` when
    /// the session's open transaction is the scope.
    pub(super) fn own_transaction(&self) -> Option<&TransactionHandle> {
        self.guard.as_ref().map(|_| &self.handle)
    }

    /// `result`, once the transaction this scope began has committed it or
    /// discarded what it changed.
    pub(super) async fn finish<T>(self, result: PgWireResult<T>) -> PgWireResult<T> {
        let Some(guard) = self.guard else {
            return result;
        };
        match result {
            Ok(value) => {
                guard
                    .commit()
                    .await
                    .map_err(|error| query_error(error, "XX000"))?;
                Ok(value)
            }
            Err(error) => {
                if let Err(discard) = guard.discard().await {
                    warn!(%discard, "Failed to discard a refused schema change");
                }
                Err(error)
            }
        }
    }
}

fn relation_missing(table: &str) -> pgwire::error::PgWireError {
    pg_error("42P01", format!("relation \"{table}\" does not exist"))
}

fn relation_exists(name: &str) -> pgwire::error::PgWireError {
    pg_error("42P07", format!("relation \"{name}\" already exists"))
}

fn column_missing(column: &str) -> pgwire::error::PgWireError {
    pg_error("42703", format!("column \"{column}\" does not exist"))
}

fn not_a_table(name: &str) -> pgwire::error::PgWireError {
    pg_error("42809", format!("\"{name}\" is not a table"))
}

/// A collection of the node as a schema change sees it: its definition, and
/// the indexes of it whose build failed with the reason.
pub(super) struct Relation {
    pub(super) version: CollectionVersion,
    failed: RapidHashMap<u32, String>,
}

impl Relation {
    /// Whether it is a table, not a view.
    pub(super) fn is_table(&self) -> bool {
        self.version.query.is_none() && self.version.downsample_source.is_none()
    }

    /// The indexes of it that were built.
    pub(super) fn built_indexes(&self) -> impl Iterator<Item = &IndexDescription> {
        self.version
            .indexes
            .iter()
            .filter(|index| !self.failed.contains_key(&index.id))
    }
}

/// Whether a relation or an index has `name`. An index whose build failed
/// keeps its name until it is dropped.
fn taken(relations: &[Relation], name: &str) -> bool {
    relations.iter().any(|relation| {
        relation.version.name == name
            || relation
                .version
                .indexes
                .iter()
                .any(|index| index.name == name)
    })
}

fn taken_names(relations: &[Relation]) -> RapidHashSet<String> {
    relations
        .iter()
        .flat_map(|relation| {
            std::iter::once(relation.version.name.clone()).chain(
                relation
                    .version
                    .indexes
                    .iter()
                    .map(|index| index.name.clone()),
            )
        })
        .collect()
}

fn index_owner<'a>(relations: &'a [Relation], index: &str) -> Option<&'a Relation> {
    relations.iter().find(|relation| {
        relation
            .version
            .indexes
            .iter()
            .any(|existing| existing.name == index)
    })
}

/// The refusal of dropping `table` while another table depends on it, which
/// `dependent` names when it is known. `CASCADE` would drop what depends on
/// it, which is not supported.
fn dependents(table: &str, dependent: Option<&str>, cascade: bool) -> PgWireError {
    let by = dependent.map_or_else(
        || "another collection".to_owned(),
        |dependent| format!("\"{dependent}\""),
    );
    if cascade {
        return pg_error(
            "0A000",
            format!(
                "DROP TABLE ... CASCADE of table \"{table}\", which {by} refers to, is not supported over the Postgres wire protocol"
            ),
        );
    }
    pg_error(
        "2BP01",
        format!(
            "cannot drop table \"{table}\" because other objects depend on it: {by} refers to it"
        ),
    )
}

/// A key as a fixed-size hash of the bytes the engine's index encodes its
/// values to, so keys that index as one are one here. A value the index
/// cannot encode, or a column it has no scalar kind for, is taken as its text.
fn key_hash(key: &[&serde_json::Value], kinds: &[Option<schema::ScalarKind>]) -> [u8; 16] {
    let mut hasher = blake3::Hasher::new();
    for (value, kind) in key.iter().zip(kinds) {
        let encoded = kind
            .as_ref()
            .and_then(|kind| document::encoding::json_to_normal_value_for_kind(value, kind))
            .and_then(|normal| {
                storage::field_value::encode_field_value(Vec::new(), &normal, false).ok()
            });
        match encoded {
            Some(bytes) => {
                hasher.update(&[0]);
                hasher.update(&bytes);
            }
            None => {
                let text = value.to_string();
                hasher.update(&[1]);
                hasher.update(&(text.len() as u64).to_le_bytes());
                hasher.update(text.as_bytes());
            }
        }
    }
    let mut hash = [0; 16];
    hasher.finalize_xof().fill(&mut hash);
    hash
}

fn table_of<'a>(relations: &'a [Relation], table: &str) -> Option<&'a Relation> {
    relations
        .iter()
        .find(|relation| relation.version.name == table)
}

impl DefraQueryHandler {
    pub(super) async fn ddl_scope(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<DdlScope<'_>> {
        self.scope(txn_id, caller, false).await
    }

    /// The transaction a read of the catalog runs in: the session's own, or
    /// a read-only one that ends with the read.
    pub(super) async fn read_scope(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<DdlScope<'_>> {
        self.scope(txn_id, caller, true).await
    }

    async fn scope(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
        read_only: bool,
    ) -> PgWireResult<DdlScope<'_>> {
        let context = session_context(caller);
        let (handle, guard) = match txn_id {
            Some(id) => {
                let handle = id
                    .parse::<TransactionHandle>()
                    .map_err(|error| pg_error("XX000", error.to_string()))?;
                (handle, None)
            }
            None => {
                let guard =
                    TransactionGuard::begin_as(self.executor.as_ref(), context.clone(), read_only)
                        .await
                        .map_err(|error| query_error(error, "XX000"))?;
                let handle = guard.handle().expect("a begun transaction").clone();
                (handle, Some(guard))
            }
        };
        let txn = handle
            .as_str()
            .parse::<defra_core::TxnId>()
            .map_err(|error| pg_error("XX000", error.to_string()))?;
        Ok(DdlScope {
            context: context.with_txn(Some(txn)),
            handle,
            guard,
        })
    }

    /// The collections the scope's transaction sees.
    pub(super) fn scope_collections(
        &self,
        scope: &DdlScope<'_>,
    ) -> PgWireResult<std::sync::Arc<dyn query::CollectionProvider>> {
        self.executor
            .collections_in_txn(scope.context.clone(), &scope.handle)
            .map_err(|error| query_error(error, "XX000"))
    }

    /// Every active collection with its indexes as the scope's transaction
    /// sees them, whatever the caller may read: what a name is free to be
    /// does not depend on who asks. The read is validated, so a statement
    /// that decides on it conflicts with one that changes a definition and
    /// commits first.
    pub(super) async fn relations(&self, scope: &DdlScope<'_>) -> PgWireResult<Vec<Relation>> {
        self.read_relations(scope, true).await
    }

    /// [`Self::relations`], validated only when `validated` says the read
    /// decides something: a read that only reports conflicts with nothing.
    async fn read_relations(
        &self,
        scope: &DdlScope<'_>,
        validated: bool,
    ) -> PgWireResult<Vec<Relation>> {
        let listing = self
            .executor
            .catalog_in_txn_as(&scope.context, validated)
            .await
            .map_err(|error| query_error(error, "XX000"))?;
        Ok(listing
            .into_iter()
            .map(|(version, actions)| {
                let failed = actions
                    .into_iter()
                    .filter(|(_, action)| action.status == defra_core::ActionStatus::ERRORED)
                    .map(|(id, action)| (id, action.reason))
                    .collect();
                Relation { version, failed }
            })
            .collect())
    }

    /// [`Self::relations`] for a report of the catalog, in a transaction of
    /// its own or the session's, never validated.
    pub(super) async fn catalog_relations(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Relation>> {
        let scope = self.read_scope(txn_id, caller).await?;
        let relations = self.read_relations(&scope, false).await;
        scope.finish(relations).await
    }

    /// Refuse the caller who may not do what a statement does to a relation,
    /// before the statement says anything of what exists. A permission held
    /// node-wide settles it. Otherwise the caller may hold it on the relation
    /// `owner` finds, which is read without validation; a caller who does not
    /// is refused the same way whether or not there is one.
    async fn permit_on(
        &self,
        scope: &DdlScope<'_>,
        permissions: &[NodePermission],
        owner: impl for<'a> Fn(&'a [Relation]) -> Option<&'a Relation>,
    ) -> PgWireResult<()> {
        let mut refusal = None;
        for &permission in permissions {
            if let Err(error) = self
                .executor
                .check_node_access_as(&scope.context, permission)
                .await
            {
                refusal = Some(error);
                break;
            }
        }
        let Some(refusal) = refusal else {
            return Ok(());
        };
        let relations = self.read_relations(scope, false).await?;
        let Some(relation) = owner(&relations) else {
            return Err(access_error(refusal));
        };
        for &permission in permissions {
            self.executor
                .check_collection_access_as(
                    &scope.context,
                    &relation.version.collection_id,
                    permission,
                )
                .await
                .map_err(access_error)?;
        }
        Ok(())
    }

    /// [`Self::permit_on`] the table `table`.
    async fn permit_table(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        permissions: &[NodePermission],
    ) -> PgWireResult<()> {
        self.permit_on(scope, permissions, |relations| table_of(relations, table))
            .await
    }

    /// Adding a collection takes `create-collection` or `patch-collection`,
    /// and is refused in the words of the second.
    async fn permit_create_table(&self, scope: &DdlScope<'_>) -> PgWireResult<()> {
        if self
            .executor
            .check_node_access_as(&scope.context, NodePermission::CollectionCreate)
            .await
            .is_ok()
        {
            return Ok(());
        }
        self.executor
            .check_node_access_as(&scope.context, NodePermission::CollectionPatch)
            .await
            .map_err(access_error)
    }

    /// Make a collection from `body`, which defines the fields of the table
    /// `table`, and the keys `indexes` it declares, and check the references
    /// the table declares. Returns `None`, with nothing changed, for a table
    /// that exists when `if_not_exists` says to leave it; otherwise the
    /// collection each table a reference names is.
    pub(super) async fn create_table_in(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        body: &str,
        mut indexes: Vec<IndexSpec>,
        if_not_exists: bool,
        foreign_keys: &[ParsedForeignKey],
    ) -> PgWireResult<Option<Bound>> {
        self.permit_create_table(scope).await?;
        let relations = self.relations(scope).await?;
        if taken(&relations, table) {
            return match if_not_exists {
                true => Ok(None),
                false => Err(relation_exists(table)),
            };
        }
        let mut names = taken_names(&relations);
        names.insert(table.to_owned());
        bridge::resolve_index_names(&mut indexes, &mut names)
            .map_err(|name| relation_exists(&name))?;
        let sdl = bridge::create_table_sdl(table, body, &indexes);
        let collections = self.scope_collections(scope)?;
        self.authorize_foreign_keys(
            collections.as_ref(),
            &scope.context,
            table,
            Referencing::NotYet,
            foreign_keys,
        )
        .await?;
        self.executor
            .add_collection_as(&scope.context, &sdl, IfExists::Refuse)
            .await
            .map_err(|error| query_error(error, "42000"))?;
        // The permission may differ for the table as made, and its references
        // bind the collections the names mean in this transaction.
        if foreign_keys.is_empty() {
            return Ok(Some(Bound::new()));
        }
        let collections = self.scope_collections(scope)?;
        self.authorize_foreign_keys(
            collections.as_ref(),
            &scope.context,
            table,
            Referencing::Made,
            foreign_keys,
        )
        .await
        .map(Some)
    }

    /// Index `table` as `index` says, in the transaction of `scope`. Returns
    /// the name of the index made, or `None` for one that exists when
    /// `if_not_exists` says to leave it.
    pub(super) async fn create_index_in(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        index: &IndexSpec,
        if_not_exists: bool,
        caller: Option<&Caller>,
    ) -> PgWireResult<Option<String>> {
        self.permit_table(
            scope,
            table,
            &[NodePermission::CollectionGet, NodePermission::IndexCreate],
        )
        .await?;
        let relations = self.relations(scope).await?;
        let relation = table_of(&relations, table).ok_or_else(|| relation_missing(table))?;
        if !relation.is_table() {
            return Err(pg_error(
                "42809",
                format!("\"{table}\" is not a table or materialized view"),
            ));
        }
        if if_not_exists && taken(&relations, index.name.text()) {
            return Ok(None);
        }
        let mut named = [index.clone()];
        bridge::resolve_index_names(&mut named, &mut taken_names(&relations))
            .map_err(|name| relation_exists(&name))?;
        let [index] = named;
        let name = index.name.text();
        let mut fields = Vec::with_capacity(index.columns.len());
        for column in &index.columns {
            if !relation
                .version
                .fields
                .iter()
                .any(|field| field.name == column.name)
            {
                return Err(column_missing(&column.name));
            }
            fields.push(IndexedFieldDescription {
                name: column.name.clone(),
                descending: column.descending,
            });
        }
        if let Some(same) = relation.version.indexes.iter().find(|existing| {
            !existing.auto_generated
                && existing.unique == index.unique
                && existing.fields == fields
                && matches!(&existing.kind, None | Some(IndexKind::Ordered(_)))
        }) {
            return Err(pg_error(
                "0A000",
                format!(
                    "the index \"{}\" of table \"{table}\" already covers the columns ({}): a second index over them under the name \"{name}\" is not supported over the Postgres wire protocol",
                    same.name,
                    index.column_names().join(", "),
                ),
            ));
        }
        if index.unique {
            let kinds: Vec<_> = index
                .columns
                .iter()
                .map(|column| {
                    relation
                        .version
                        .fields
                        .iter()
                        .find(|field| field.name == column.name)
                        .and_then(|field| field.kind.as_scalar())
                })
                .collect();
            self.refuse_duplicates(scope, table, &index, &kinds, caller)
                .await?;
        }
        let kind = IndexKind::Ordered(OrderedIndexDescription {
            unique: index.unique,
        });
        self.executor
            .create_index_in_txn_as(&scope.context, table, Some(name), fields, kind)
            .await
            .map_err(|error| query_error(error, "42000"))?;
        Ok(Some(name.to_owned()))
    }

    /// Refuse a unique `index` over rows the caller reads that already share
    /// a key. The engine builds an index after its definition commits and
    /// leaves one it cannot build failed, so the rows are read, a page at a
    /// time, in the transaction that would define it. Keys are compared as
    /// the engine's index encodes them, so equal instants and `-0.0` and
    /// `0.0` are one key. A key with a NULL in it is held by no row. A row
    /// the caller may not read is not seen here; an index defined outside a
    /// transaction is checked once it is built.
    ///
    /// Memory is one 128-bit hash per row, whatever the key: a page of rows
    /// is held, never the whole table, but the hashes of every row read are,
    /// 16 bytes each. A collision, about $n^2 / 2^{129}$ for $n$ rows, would
    /// refuse an index that could be built.
    async fn refuse_duplicates(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        index: &IndexSpec,
        kinds: &[Option<schema::ScalarKind>],
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        let columns = index.column_names();
        let mut keys = RapidHashSet::<[u8; 16]>::default();
        let mut offset = 0;
        loop {
            let read = format!(
                "query {{ {table}(limit: {KEY_PAGE}, offset: {offset}) {{ {} }} }}",
                columns.join(" ")
            );
            let response =
                Self::execute_on(self.executor.as_ref(), &read, Some(scope.txn()), caller).await?;
            if response.has_errors() {
                return Err(response_error(&response.errors));
            }
            let rows = response
                .data
                .as_ref()
                .and_then(|data| data.get(table))
                .and_then(|rows| rows.as_array())
                .map_or(&[][..], Vec::as_slice);
            for row in rows {
                let key = columns
                    .iter()
                    .map(|column| row.get(*column).filter(|value| !value.is_null()))
                    .collect::<Option<Vec<_>>>();
                let Some(key) = key else { continue };
                if !keys.insert(key_hash(&key, kinds)) {
                    let shown = key
                        .iter()
                        .map(|value| match value.as_str() {
                            Some(text) => text.to_owned(),
                            None => value.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(pg_error(
                        "23505",
                        format!(
                            "could not create unique index \"{}\": key ({})=({shown}) is duplicated",
                            index.name.text(),
                            columns.join(", "),
                        ),
                    ));
                }
            }
            if rows.len() < KEY_PAGE {
                return Ok(());
            }
            offset += KEY_PAGE;
        }
    }

    /// After a statement that ran in a transaction of its own made the unique
    /// indexes `created` of `table`: one the build could not fill, because a
    /// row the caller may not read or one written meanwhile holds a key
    /// twice, is dropped and refused, not left to enforce nothing. Only an
    /// index this statement made is looked at, and the node drops it itself,
    /// so the caller needs nothing beyond what made it. The statement's other
    /// operations, already committed, stay.
    pub(super) async fn refuse_unbuilt(
        &self,
        table: &str,
        created: &[String],
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        if created.is_empty() {
            return Ok(());
        }
        let scope = self.ddl_scope(None, caller).await?;
        let dropped = self.drop_unbuilt(&scope, table, created).await;
        match scope.finish(dropped).await? {
            Some(refusal) => Err(refusal),
            None => Ok(()),
        }
    }

    async fn drop_unbuilt(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        created: &[String],
    ) -> PgWireResult<Option<pgwire::error::PgWireError>> {
        let relations = self.read_relations(scope, false).await?;
        let Some(relation) = table_of(&relations, table) else {
            return Ok(None);
        };
        let mut refusal = None;
        for index in relation.version.indexes.iter().filter(|index| {
            created.contains(&index.name) && relation.failed.contains_key(&index.id)
        }) {
            self.executor
                .drop_failed_index_in_txn_as(&scope.context, table, &index.name)
                .await
                .map_err(|error| query_error(error, "42000"))?;
            refusal.get_or_insert_with(|| {
                pg_error(
                    "23505",
                    format!(
                        "could not create unique index \"{}\": {}",
                        index.name, relation.failed[&index.id]
                    ),
                )
            });
        }
        Ok(refusal)
    }

    pub(super) async fn drop_indexes_in(
        &self,
        scope: &DdlScope<'_>,
        names: &[String],
        if_exists: bool,
    ) -> PgWireResult<()> {
        for name in names {
            self.permit_on(
                scope,
                &[NodePermission::CollectionGet, NodePermission::IndexDelete],
                |relations| index_owner(relations, name),
            )
            .await?;
            let relations = self.relations(scope).await?;
            let owner = index_owner(&relations, name);
            let Some(owner) = owner else {
                if if_exists {
                    continue;
                }
                return Err(pg_error(
                    "42704",
                    format!("index \"{name}\" does not exist"),
                ));
            };
            self.executor
                .drop_index_in_txn_as(&scope.context, &owner.version.name, name)
                .await
                .map_err(|error| query_error(error, "42000"))?;
        }
        Ok(())
    }

    /// `DROP TABLE`: each table is emptied, and all of them deleted at once,
    /// in the transaction of `scope`, so a table the caller cannot empty is
    /// not dropped, and none of the statement's tables is.
    pub(super) async fn drop_tables_in(
        &self,
        scope: &DdlScope<'_>,
        names: &[String],
        if_exists: bool,
        cascade: bool,
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        for name in names {
            self.permit_table(scope, name, &[NodePermission::CollectionPatch])
                .await?;
        }
        let relations = self.relations(scope).await?;
        let mut dropping: Vec<&Relation> = Vec::with_capacity(names.len());
        for name in names {
            match table_of(&relations, name) {
                None if if_exists => {}
                None => {
                    return Err(pg_error(
                        "42P01",
                        format!("table \"{name}\" does not exist"),
                    ))
                }
                Some(relation) if !relation.is_table() => return Err(not_a_table(name)),
                Some(relation) => {
                    if !dropping
                        .iter()
                        .any(|seen| seen.version.collection_id == relation.version.collection_id)
                    {
                        dropping.push(relation);
                    }
                }
            }
        }
        for target in &dropping {
            let dependent = relations.iter().find(|other| {
                !dropping
                    .iter()
                    .any(|seen| seen.version.collection_id == other.version.collection_id)
                    && other.version.fields.iter().any(|field| {
                        field.kind.relation_collection_id()
                            == Some(target.version.collection_id.as_str())
                    })
            });
            if let Some(dependent) = dependent {
                return Err(dependents(
                    &target.version.name,
                    Some(&dependent.version.name),
                    cascade,
                ));
            }
        }
        for target in &dropping {
            self.empty_table(scope, &target.version.name, caller)
                .await?;
        }
        if dropping.is_empty() {
            return Ok(());
        }
        let tables = dropping
            .iter()
            .map(|target| target.version.name.clone())
            .collect();
        self.executor
            .delete_collections_as(&scope.context, tables, false)
            .await
            .map_err(|error| match error {
                // The engine refuses to delete a collection that still holds
                // documents. What the caller reads was purged, so what is
                // left is rows the caller may not touch; how many there are is
                // not said.
                query::QueryError::Transaction(query::TransactionError::NotEmpty(_)) => pg_error(
                    "42501",
                    "permission denied: the table holds rows the caller may not remove".into(),
                ),
                // A field of another collection, one of a collection set or of
                // a version that is not active, still names the table.
                query::QueryError::Transaction(query::TransactionError::Referenced(_)) => {
                    dependents(&names.join("\", \""), None, cascade)
                }
                other => query_error(other, "XX000"),
            })
    }

    /// Purge every document of `table` the caller can read, deleted ones too, a
    /// page at a time.
    /// Documents it cannot read stay, and deleting the collection then fails.
    async fn empty_table(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        let page =
            format!("query {{ {table}(showDeleted: true, limit: {PURGE_PAGE}) {{ _docID }} }}");
        loop {
            let response =
                Self::execute_on(self.executor.as_ref(), &page, Some(scope.txn()), caller).await?;
            if response.has_errors() {
                return Err(response_error(&response.errors));
            }
            let ids = response
                .data
                .as_ref()
                .and_then(|data| data.get(table))
                .and_then(|docs| docs.as_array())
                .map(|docs| {
                    docs.iter()
                        .filter_map(|doc| doc.get("_docID")?.as_str())
                        .map(document::DocID::from_string)
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()
                .map_err(|error| pg_error("XX000", error.to_string()))?
                .unwrap_or_default();
            if ids.is_empty() {
                return Ok(());
            }
            let purged = self
                .executor
                .purge_by_doc_ids_as(&scope.context, table, &ids)
                .await
                .map_err(|error| query_error(error, "XX000"))?;
            if purged == 0 {
                return Ok(());
            }
        }
    }

    /// `ALTER TABLE`'s changes to the definition, in order, for a statement
    /// that declares references when `references` says so, which change the
    /// table as a patch of it does. Returns `None`, with nothing changed, for
    /// a missing table `IF EXISTS` leaves, and otherwise the names of the
    /// unique indexes it made.
    pub(super) async fn alter_table_in(
        &self,
        scope: &DdlScope<'_>,
        table: &str,
        if_exists: bool,
        steps: &[AlterStep],
        references: bool,
        caller: Option<&Caller>,
    ) -> PgWireResult<Option<Vec<String>>> {
        if references
            || steps
                .iter()
                .any(|step| matches!(step, AlterStep::AddColumn { .. }))
        {
            self.permit_table(scope, table, &[NodePermission::CollectionPatch])
                .await?;
        }
        if steps.iter().any(AlterStep::makes_unique_index) {
            self.permit_table(
                scope,
                table,
                &[NodePermission::CollectionGet, NodePermission::IndexCreate],
            )
            .await?;
        }
        let relations = self.relations(scope).await?;
        let Some(relation) = table_of(&relations, table) else {
            return match if_exists {
                true => Ok(None),
                false => Err(relation_missing(table)),
            };
        };
        if !relation.is_table() {
            return Err(not_a_table(table));
        }
        let mut created = Vec::new();
        for step in steps {
            match step {
                AlterStep::AddColumn {
                    name,
                    patch,
                    if_not_exists,
                    unique,
                } => {
                    let relations = self.relations(scope).await?;
                    let exists = table_of(&relations, table).is_some_and(|relation| {
                        relation
                            .version
                            .fields
                            .iter()
                            .any(|field| field.name == *name)
                    });
                    if exists {
                        if *if_not_exists {
                            continue;
                        }
                        return Err(pg_error(
                            "42701",
                            format!("column \"{name}\" of relation \"{table}\" already exists"),
                        ));
                    }
                    self.executor
                        .patch_collection_as(&scope.context, patch, None)
                        .await
                        .map_err(|error| query_error(error, "42000"))?;
                    if let Some(index) = unique {
                        created.extend(
                            self.create_index_in(scope, table, index, false, caller)
                                .await?,
                        );
                    }
                }
                AlterStep::AddUnique(index) => {
                    created.extend(
                        self.create_index_in(scope, table, index, false, caller)
                            .await?,
                    );
                }
            }
        }
        Ok(Some(created))
    }
}
