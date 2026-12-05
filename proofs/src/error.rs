//! Failures at the conformance crate's public boundary.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Contract(#[from] crate::lean_contract::ContractError),
    #[error(transparent)]
    Trace(#[from] crate::model_trace::Error),
}

pub type Result<Value> = std::result::Result<Value, Error>;
