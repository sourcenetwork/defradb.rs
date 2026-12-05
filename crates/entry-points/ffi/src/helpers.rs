use std::ffi::c_char;
use std::future::Future;
use std::sync::Arc;

use edge::{Edge, EdgeError};

use crate::state::NODES;
use crate::types::c_str_to_string;
use crate::{Error, Result};

/// What a call reports when the network runtime could not start.
pub(crate) const ERR_RUNTIME_NOT_INITIALIZED: &str = "the network runtime could not start";

/// Get the network runtime's handle.
pub fn get_rt() -> Result<&'static Edge> {
    crate::runtime::edge().ok_or(Error::RuntimeUnavailable)
}

/// Runs `future`, network work, on the network runtime, blocking the C
/// caller's thread until it completes. A failure of the runtime itself (it is
/// shutting down, or the call panicked) becomes the call's own error.
pub fn block_on<F, T, E>(rt: &Edge, future: F) -> std::result::Result<T, E>
where
    F: Future<Output = std::result::Result<T, E>>,
    E: From<EdgeError>,
{
    rt.block_on(future)?
}

/// Parse a required C string.
///
/// # Safety
/// `ptr` must be null or a valid null-terminated UTF-8 string.
pub unsafe fn require_c_str(ptr: *const c_char, name: &str) -> Result<String> {
    c_str_to_string(ptr).ok_or_else(|| Error::RequiredCString(name.to_owned()))
}

/// Extract the database handle from node state.
pub fn get_node_database(node_ptr: usize) -> Result<Arc<crate::state::FfiDatabase>> {
    NODES
        .get(node_ptr, |state| state.database.clone())
        .ok_or(Error::InvalidNodeHandle)
}

/// Extract the query runner from node state.
pub fn get_node_runner(node_ptr: usize) -> Result<Arc<dyn query::QueryExecutor>> {
    NODES
        .get(node_ptr, |state| state.query_runner.clone())
        .ok_or(Error::InvalidNodeHandle)
}
