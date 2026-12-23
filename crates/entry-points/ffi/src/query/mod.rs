//! Query execution for FFI.
//!
//! This module exposes GraphQL query execution that matches
//! Go's cbindings/query.go behavior.

mod exec;
mod subscription;

#[cfg(test)]
mod tests;

use crate::state::NODES;

// Re-export all public items so external imports remain unchanged.
pub use exec::{defra_query_execute, defra_query_execute_async};
pub(crate) use subscription::{
    subscription_accepts_collection, subscription_accepts_doc_id, subscription_collection_filter,
    subscription_collection_name_with_limits, subscription_doc_ids, subscription_to_scoped_query,
};

/// Whether the identity has the `DacBypass` NAC permission (NAC
/// admin/owner), the request's DAC bypass, waited for on the caller's thread.
pub(crate) fn resolve_dac_bypass_for(node_ptr: usize, identity: Option<&str>) -> bool {
    // A check that cannot wait here leaves the bypass off.
    crate::call::wait(async { Ok(dac_bypass(node_ptr, identity).await) }).unwrap_or_else(|error| {
        tracing::warn!(%error, "could not resolve DAC bypass; leaving it off");
        false
    })
}

/// [`resolve_dac_bypass_for`] for a caller that awaits it.
pub(crate) async fn dac_bypass(node_ptr: usize, identity: Option<&str>) -> bool {
    let did = match identity.filter(|s| !s.is_empty()) {
        Some(s) => match identity::Did::new(s) {
            Ok(d) => Some(d),
            Err(_) => return false,
        },
        None => None,
    };
    let Some(nac_manager) = NODES.get(node_ptr, |state| state.nac_manager.clone()) else {
        return false;
    };
    let status = nac_manager.status().await;
    acp::nac::should_bypass_dac(status, did.as_ref(), |d, p| async move {
        nac_manager.check_permission(d, p).await.unwrap_or(false)
    })
    .await
}
