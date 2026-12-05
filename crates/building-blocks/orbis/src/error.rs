use crate::OrbisClientError;

/// A failure to construct an Orbis signing client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Client(#[from] OrbisClientError),
}

pub type Result<Value> = std::result::Result<Value, Error>;
