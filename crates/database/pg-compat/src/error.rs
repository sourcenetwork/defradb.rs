#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PgCompatError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("SQL parse error: {0}")]
    SqlParse(String),
    #[error("parameter number must be between 1 and 65535")]
    InvalidParameterNumber,
    #[error("unsupported SQL: {0}")]
    UnsupportedSql(String),
    /// A table rule or schema change the Postgres interface does not apply.
    #[error("{0}")]
    NotSupported(String),
    #[error("column \"{0}\" does not exist")]
    UndefinedColumn(String),
    #[error("multiple primary keys for table \"{0}\" are not allowed")]
    MultiplePrimaryKeys(String),
    #[error("table name \"{0}\" specified more than once")]
    DuplicateAlias(String),
    #[error("missing FROM-clause entry for table \"{0}\"")]
    MissingFromEntry(String),
    #[error("column reference \"{0}\" is ambiguous")]
    AmbiguousColumn(String),
    #[error("relation \"{0}\" does not exist")]
    MissingRelation(String),
    #[error("set operation requires SELECT")]
    UnsupportedSetOperand,
    #[error("query execution error: {0}")]
    QueryExecution(String),
    #[error("table not found: {0}")]
    CollectionNotFound(String),
    #[error("transaction error: {0}")]
    Transaction(String),
    #[error(transparent)]
    Net(#[from] net::Error),
    #[error("Postgres TLS is required but no certificate is configured")]
    TlsRequiredWithoutCertificate,
}

pub type Result<T> = std::result::Result<T, PgCompatError>;
