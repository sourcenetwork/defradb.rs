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
    /// The view's stored source query has no field list.
    #[error("view QuerySource.Query missing 'Fields' array")]
    MissingSourceFields,
    /// The view's stored definition holds a name that is not a GraphQL name.
    #[error("{0}")]
    InvalidName(String),
    /// A refresh named a version that matches no collection.
    #[error("no active collection version {0}")]
    NoActiveVersion(String),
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
    /// A refresh selected an inactive version of a view.
    #[error(
        "refreshing inactive collection version {0} is not supported: the view cache is \
         rebuilt from the active schema, so it would not hold the requested version"
    )]
    InactiveRefresh(String),
}

/// Why a build was abandoned before it completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbandonReason {
    /// Another definition of the view, named by its version ID, was activated.
    Activated(String),
    /// The view was truncated.
    Truncated,
    /// The view's storage was changed to `OnDemand`.
    OnDemand,
}

impl std::fmt::Display for AbandonReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Activated(version_id) => write!(f, "definition {version_id} was activated"),
            Self::Truncated => write!(f, "the view was truncated"),
            Self::OnDemand => write!(f, "the view's storage was changed to OnDemand"),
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
