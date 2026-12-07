//! Shared document/collection read-access rule.

use async_trait::async_trait;
use storage::corekv::MaybeSendSync;

use crate::{DocumentACP, DocumentPermission, Identity, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocAccess {
    pub has_access: bool,
    pub explicit: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ObjectAccessChecker: MaybeSendSync {
    async fn object_access(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<DocAccess>;
}

/// Object access straight through a document ACP. A caller whose request
/// holds the NAC `bypass-dac` privilege checks it before this rule runs, as
/// Go's checkDocAccess checks canDACBypass first on every path.
pub struct DirectChecker<'a> {
    pub acp: &'a dyn DocumentACP,
    pub identity: &'a Identity,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ObjectAccessChecker for DirectChecker<'_> {
    async fn object_access(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<DocAccess> {
        match self
            .acp
            .document_registration(policy_id, resource_name, object_id)
            .await?
        {
            crate::DocumentRegistration::Public => {
                return Ok(DocAccess {
                    has_access: true,
                    explicit: false,
                });
            }
            // Its creator's registration is on its way: until it lands
            // nobody reads the object, and no collection policy opens it.
            crate::DocumentRegistration::Awaited => {
                return Ok(DocAccess {
                    has_access: false,
                    explicit: true,
                });
            }
            crate::DocumentRegistration::Closed => {
                return Ok(DocAccess {
                    has_access: false,
                    // Where absence is public, closed is an archived object or a
                    // retired policy, which no collection policy reopens.
                    explicit: self.acp.unregistered_documents_are_public(),
                });
            }
            crate::DocumentRegistration::Live => {}
        }

        let has_access = self
            .acp
            .check_doc_access(
                self.identity,
                DocumentPermission::Read,
                policy_id,
                resource_name,
                object_id,
            )
            .await?;
        Ok(DocAccess {
            has_access,
            explicit: true,
        })
    }
}

/// Branchable read rule. `doc_id == ""` means a collection-level commit.
pub async fn check_doc_read_access(
    checker: &dyn ObjectAccessChecker,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
) -> Result<bool> {
    if !doc_id.is_empty() {
        let access = checker
            .object_access(policy_id, resource_name, doc_id)
            .await?;
        if access.explicit || !is_branchable {
            return Ok(access.has_access);
        }
    }

    if is_branchable {
        let access = checker
            .object_access(policy_id, resource_name, collection_id)
            .await?;
        if !access.has_access {
            return Ok(false);
        }
    }

    Ok(true)
}
