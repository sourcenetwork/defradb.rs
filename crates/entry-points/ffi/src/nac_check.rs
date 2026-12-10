//! The node access check of the one FFI call that composes no core
//! operation deciding it: an event bus subscription. Every other call's
//! operation checks the caller in the core.
//!
//! When NAC is not configured or disabled, all calls pass through. When
//! enabled, the caller's identity is checked against the permission.

use acp::nac::{NacStatus, NodePermission};

use crate::state::{FfiNacManager, NODES};
use crate::{Error, Result};
/// Whether `identity` may perform `permission` on node `node_ptr`, waited
/// for on the caller's thread.
pub(crate) fn check(
    node_ptr: usize,
    identity: Option<&str>,
    permission: NodePermission,
) -> Result<()> {
    wait(admit_on_node(node_ptr, identity, permission))
}

/// [`check`] for a caller that awaits it.
async fn admit_on_node(
    node_ptr: usize,
    identity: Option<&str>,
    permission: NodePermission,
) -> Result<()> {
    let nac_manager = NODES
        .get(node_ptr, |state| state.nac_manager.clone())
        .ok_or(Error::InvalidNodeHandle)?;
    admit(nac_manager.as_ref(), identity, permission).await
}

/// Whether `identity` may perform `permission`. Check runtime NAC status
/// directly rather than is_enabled(), because is_enabled() also requires
/// config.enabled which is a startup flag. FFI nodes start with
/// config.enabled=false and enable NAC at runtime via enable_nac(). An empty
/// identity is checked as the wildcard; a malformed one is denied.
async fn admit(
    nac_manager: &FfiNacManager,
    identity: Option<&str>,
    permission: NodePermission,
) -> Result<()> {
    if nac_manager.status().await != NacStatus::Enabled {
        return Ok(());
    }
    let did = match identity.filter(|s| !s.is_empty()) {
        Some(s) => identity::Did::new(s).ok(),
        None => Some(identity::Did::wildcard()),
    };
    let allowed = match did {
        Some(did) => nac_manager
            .check_permission(&did, permission)
            .await
            .unwrap_or(false),
        None => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::NotAuthorized(permission))
    }
}

/// The check, waited for on the caller's thread; a check that cannot wait
/// there fails with its reason.
fn wait<F>(check: F) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    crate::call::wait(async { Ok(check.await) }).map_err(Error::from)?
}
