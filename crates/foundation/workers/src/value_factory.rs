//! A value constructed where the caller places it.

/// Builds one value. The caller supplies its placement and Send bounds.
pub trait ValueFactory<Value>: FnOnce() -> Value {}

impl<Factory, Value> ValueFactory<Value> for Factory where Factory: FnOnce() -> Value + ?Sized {}
