//! A document ACP provider outside the transaction that cannot say what it
//! holds: it did not answer, or its store failed.

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;
use identity::Did;

/// How a provider fails to answer.
#[derive(Clone, Copy)]
pub(crate) enum Failure {
    Unavailable,
    Storage,
}

/// A provider outside the transaction that cannot say what it holds.
pub(crate) struct Failing(pub(crate) Failure);

#[async_trait]
impl DocumentACP for Failing {
    async fn observe_registration(
        &self,
        _policy: &str,
        _resource: &str,
        _object: &str,
    ) -> acp::Result<acp::RegistrationObservation> {
        Err(match self.0 {
            Failure::Unavailable => acp::Error::ProviderUnavailable("no answer".into()),
            Failure::Storage => acp::Error::Storage("the provider's store failed".into()),
        })
    }

    async fn register_doc_object(
        &self,
        _actor: &Did,
        _policy: &str,
        _resource: &str,
        _doc: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
        Ok(false)
    }

    async fn check_doc_access(
        &self,
        _actor: &Identity,
        _permission: DocumentPermission,
        _policy: &str,
        _resource: &str,
        _doc: &str,
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        Ok(())
    }
}
