//! A host that opts one collection into genesis read access, for a scenario
//! that starts its node with `genesisReadAccess`.

use async_trait::async_trait;
use db::{DocumentMutationContext, DocumentMutationProjector, GenesisReadAccess};

use crate::actions::GenesisReadAccessSpec;

pub struct OptIn {
    collection: String,
    /// The addressed field, leaked once per node: the host API names it as
    /// a `&'static str`, as a host's own constant would be.
    addressed_by: Option<&'static str>,
}

impl OptIn {
    pub fn new(spec: &GenesisReadAccessSpec) -> Self {
        Self {
            collection: spec.collection.clone(),
            addressed_by: spec
                .addressed_by
                .clone()
                .map(|field| &*Box::leak(field.into_boxed_str())),
        }
    }
}

#[async_trait]
impl DocumentMutationProjector for OptIn {
    fn genesis_read_access(
        &self,
        collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<GenesisReadAccess> {
        (collection == self.collection).then_some(match self.addressed_by {
            Some(field) => GenesisReadAccess::AddressedBy(field),
            None => GenesisReadAccess::Public,
        })
    }

    async fn reconcile(&self, _context: &DocumentMutationContext<'_>) -> db::Result<()> {
        Ok(())
    }

    async fn project(
        &self,
        _context: &DocumentMutationContext<'_>,
        _collection: &str,
        _doc_id: &str,
    ) -> db::Result<()> {
        Ok(())
    }
}
