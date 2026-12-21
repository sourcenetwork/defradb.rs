//! The errors of building and reading views.

/// What can go wrong building, selecting or reading a view.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The store failed.
    #[error(transparent)]
    Datastore(#[from] datastore::Error),
    /// The view's query failed.
    #[error("failed to execute view query: {0}")]
    Query(#[source] query::QueryError),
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
    /// A refresh selected an inactive version of a view.
    #[error(
        "refreshing inactive collection version {0} is not supported: the view cache is \
         rebuilt from the active schema, so it would not hold the requested version"
    )]
    InactiveRefresh(String),
}

/// The result of a view operation.
pub type Result<T> = std::result::Result<T, Error>;
