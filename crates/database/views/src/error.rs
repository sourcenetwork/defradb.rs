//! The errors of building and reading views.

/// What can go wrong building, selecting or reading a view.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The store failed.
    #[error(transparent)]
    Datastore(#[from] datastore::Error),
    /// The storage engine failed.
    #[error(transparent)]
    Storage(#[from] storage::Error),
    /// The view's query failed.
    #[error("failed to execute view query: {0}")]
    Query(#[source] query::QueryError),
    /// Reading the view's stored rows failed.
    #[error(transparent)]
    Read(#[from] query::QueryError),
    /// The view's query returned something other than its rows.
    #[error("invalid view query result: expected rows for {0}")]
    InvalidResult(String),
    /// A row of the view's output could not be serialized.
    #[error("failed to serialize view item: {0}")]
    SerializeItem(#[source] serde_json::Error),
    /// A `Dagless` view reads a collection this node does not hold
    /// (`defra.view.settings.storage.dagless`).
    #[error(
        "view {0} cannot be built: this node does not hold every collection it reads, and its \
         ViewStorage is Dagless; add the collections, or set ViewStorage to Materialized to pull \
         the view from peers"
    )]
    SourcesNotHeld(String),
    /// The view's stored source query has no field list.
    #[error("view QuerySource.Query missing 'Fields' array")]
    MissingSourceFields,
    /// The view's stored definition holds a name that is not a GraphQL name.
    #[error("{0}")]
    InvalidName(String),
    /// A refresh named a version that matches no collection.
    #[error("no active collection version {0}")]
    NoActiveVersion(String),
    /// A view's stored definition could not be read.
    #[error("failed to read the definition of collection version {version_id}: {source}")]
    CorruptDefinition {
        /// The version whose definition it is.
        version_id: String,
        /// Why it could not be read.
        #[source]
        source: serde_json::Error,
    },
    /// A refresh named a collection that matches nothing.
    #[error("no active collection {0}")]
    NoActiveCollection(String),
    /// A view's generation record holds bytes it cannot read.
    #[error("corrupt view generation record: {0}")]
    CorruptGenerationRecord(String),
    /// A build stopped because something replaced it (`defra.view.refresh`).
    #[error("the build of view {view} was abandoned: {reason}")]
    Abandoned {
        /// The view's name.
        view: String,
        /// What replaced the build.
        reason: AbandonReason,
    },
    /// A view's lens declares a scope this node refuses
    /// (`defra.view.grouping.invalid_shared_state`,
    /// `defra.view.grouping.missing_group`), or could not be read.
    #[error(transparent)]
    LensScope(lens::Error),
    /// A collection with no query was taken for a view.
    #[error("collection {0} is not a view")]
    NotAView(String),
    /// A view's output came from no source document the build can name.
    #[error("view {0} returned an output without its source document")]
    OutputWithoutSource(String),
    /// A source document's ID could not be read.
    #[error("invalid source document ID {0}")]
    SourceDocId(String),
    /// A source document a view's output names is not on this node.
    #[error("source document {0} of a view output is not on this node")]
    SourceDocumentMissing(String),
    /// A source document's head set holds bytes that are not a head set.
    #[error("corrupt head set of source document {0}")]
    CorruptHeadSet(String),
    /// A source document's head names a block the store does not hold.
    #[error("source block {0} is missing from the blockstore")]
    MissingSourceBlock(cid::Cid),
    /// A view block could not be written or read.
    #[error(transparent)]
    Block(#[from] defra_core::Error),
    /// A group's member tree could not be built.
    #[error("failed to build a view group's member tree: {0}")]
    MemberTree(#[source] prolly::Error),
    /// A staging key or its marker holds bytes that are not what staging
    /// wrote.
    #[error("corrupt view staging key {0}")]
    CorruptStaging(String),
    /// An item fetched for a staged version is not one of its items.
    #[error("invalid item fetched for a staged view version: {0}")]
    InvalidStagedItem(String),
    /// A group head key holds bytes that are not a head set of header CIDs.
    /// A view-level tree could not be read, edited or built.
    #[error("failed to edit or build a view-level tree: {0}")]
    ViewTree(#[source] prolly::Error),

    /// A generation's tree root key holds no root.
    #[error("corrupt view-level tree root key {0}")]
    CorruptTreeRoot(String),

    #[error("corrupt view group head key {0}")]
    CorruptGroupHead(String),
    /// A group head names a header the store does not hold.
    #[error("view group header {0} is missing from the blockstore")]
    MissingGroupHeader(cid::Cid),
    /// A view definition's version ID is not a CID.
    #[error("corrupt view entry count {0}")]
    CorruptEntryCount(String),

    #[error("view group head {0} wins but this node does not hold its outputs")]
    UnknownWinnerOutputs(cid::Cid),

    #[error("view item {0} is missing from the blockstore")]
    MissingViewItem(cid::Cid),

    #[error("corrupt view position key {0}")]
    CorruptPosition(String),

    #[error("view definition version {0} is not a CID")]
    ViewDefinitionCid(String),
    /// A build that a request joined failed with this error.
    #[error("{0}")]
    BuildFailed(String),
    /// A refresh selected an inactive version of a view.
    #[error(
        "refreshing inactive collection version {0} is not supported: the view cache is \
         rebuilt from the active schema, so it would not hold the requested version"
    )]
    InactiveRefresh(String),
    /// A block a pull fetched was refused (`defra.view.sync.admission.invalid`).
    #[error(transparent)]
    Refused(Box<crate::sync::Refusal>),
}

/// Why a build was abandoned before it completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbandonReason {
    /// Another definition of the view, named by its version ID, was activated.
    Activated(String),
    /// The view was truncated.
    Truncated,
    /// The view's storage was changed to this one.
    Storage(schema::ViewStorage),
    /// The view's active version was deleted.
    Deleted,
    /// The view was deactivated, and no other version activated.
    Deactivated,
}

impl std::fmt::Display for AbandonReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Activated(version_id) => write!(f, "definition {version_id} was activated"),
            Self::Truncated => write!(f, "the view was truncated"),
            Self::Storage(storage) => write!(
                f,
                "the view's storage was changed to {}",
                schema::ViewSetting::name(*storage)
            ),
            Self::Deleted => write!(f, "the view was deleted"),
            Self::Deactivated => write!(f, "the view was deactivated"),
        }
    }
}

/// A stored view is read for a query: a read error goes back as the
/// query's own, the rest with their text.
impl From<Error> for query::QueryError {
    fn from(error: Error) -> Self {
        match error {
            Error::Read(error) => error,
            other => query::QueryError::execution(other.to_string()),
        }
    }
}

/// The result of a view operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a build of the definition `built`, started when the view was stored as
/// `storage`, was abandoned, given `active`, the view's active version since:
/// by a change of its storage when that differs for the same definition, else
/// by an activation.
pub fn abandoned_since(
    active: &schema::CollectionVersion,
    built: &str,
    storage: schema::ViewStorage,
) -> Error {
    let reason = if active.version_id == built && active.view_storage != storage {
        AbandonReason::Storage(active.view_storage)
    } else {
        AbandonReason::Activated(active.version_id.clone())
    };
    Error::Abandoned {
        view: active.name.clone(),
        reason,
    }
}
