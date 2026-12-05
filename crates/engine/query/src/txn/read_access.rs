//! Txn-overlay ACP checker for the shared read-access rule.

use acp::read_access::{DocAccess, ObjectAccessChecker};
use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;

use super::context::{
    check_doc_access_with_projection_acp, decided_by_owed_archive,
    document_registration_with_projection, AcpRegistrationProjection,
};

/// Object access through a transaction's overlay. The NAC `bypass-dac`
/// privilege is checked before this rule runs (see
/// [`super::check_doc_read_access_as`]), as Go's checkDocAccess checks
/// canDACBypass first on every path.
pub struct OverlayChecker<'a> {
    pub acp: &'a dyn DocumentACP,
    pub projection: Option<&'a AcpRegistrationProjection>,
    pub identity: &'a Identity,
    pub for_commit_history: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ObjectAccessChecker for OverlayChecker<'_> {
    async fn object_access(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> acp::Result<DocAccess> {
        if let Some(decided) = decided_by_owed_archive(
            self.acp,
            self.projection,
            self.identity,
            policy_id,
            resource_name,
            object_id,
            self.for_commit_history,
        )
        .await?
        {
            return Ok(DocAccess {
                has_access: decided,
                explicit: true,
            });
        }
        match document_registration_with_projection(
            self.acp,
            self.projection,
            policy_id,
            resource_name,
            object_id,
        )
        .await?
        {
            acp::DocumentRegistration::Public => {
                return Ok(DocAccess {
                    has_access: true,
                    explicit: false,
                });
            }
            // Its creator's registration is on its way: until it lands
            // nobody reads the object, and no collection policy opens it.
            acp::DocumentRegistration::Awaited => {
                return Ok(DocAccess {
                    has_access: false,
                    explicit: true,
                });
            }
            acp::DocumentRegistration::Closed => {
                return Ok(DocAccess {
                    has_access: false,
                    // Where absence is public, closed is an archived object or a
                    // retired policy, which no collection policy reopens.
                    explicit: self.acp.unregistered_documents_are_public(),
                });
            }
            acp::DocumentRegistration::Live => {}
        }

        let has_access = check_doc_access_with_projection_acp(
            self.acp,
            self.projection,
            self.identity,
            DocumentPermission::Read,
            policy_id,
            resource_name,
            object_id,
            self.for_commit_history,
        )
        .await?;

        Ok(DocAccess {
            has_access,
            explicit: true,
        })
    }
}
