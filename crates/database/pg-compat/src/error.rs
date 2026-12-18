#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PgCompatError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Schema(String),
    #[error("SQL parse error: {0}")]
    SqlParse(String),
    #[error("parameter number must be between 1 and 65535")]
    InvalidParameterNumber,
    #[error("unsupported SQL: {0}")]
    UnsupportedSql(String),
    #[error("query execution error: {0}")]
    QueryExecution(String),
    #[error("table not found: {0}")]
    CollectionNotFound(String),
    #[error("transaction error: {0}")]
    Transaction(String),
}

pub type Result<T> = std::result::Result<T, PgCompatError>;
