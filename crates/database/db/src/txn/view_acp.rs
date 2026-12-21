//! External view registrations are prepared for exact durable cleanup markers.

use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;

use super::{view_acp_cleanup_token, DbTxn, VIEW_ACP_CLEANED_PREFIX, VIEW_ACP_REGISTERED_PREFIX};
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
struct RegistrationMarker {
    collection_id: String,
    value: Option<bytes::Bytes>,
}

/// A provider request tied to the marker values its transaction observed.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ViewAcpRegistrationInput {
    pub(super) schemas: Vec<CollectionVersion>,
    markers: Vec<RegistrationMarker>,
}

impl ViewAcpRegistrationInput {
    pub(super) fn replace_in(self, inputs: &mut Vec<Self>) {
        if let Some(previous) = inputs
            .iter_mut()
            .find(|previous| same_registration_schemas(&previous.schemas, &self.schemas))
        {
            *previous = self;
        } else {
            inputs.push(self);
        }
    }
}

pub(super) fn same_registration_schemas(
    left: &[CollectionVersion],
    right: &[CollectionVersion],
) -> bool {
    fn targets(
        schemas: &[CollectionVersion],
    ) -> impl Iterator<Item = (&str, bool, Option<&schema::PolicyDescription>)> {
        schemas.iter().map(|schema| {
            (
                schema.collection_id.as_str(),
                schema.is_branchable,
                schema.policy.as_ref(),
            )
        })
    }
    targets(left).eq(targets(right))
}

impl DbTxn {
    pub(super) async fn prepare_view_collection_registrations(
        &self,
        prepared: &[ViewAcpRegistrationInput],
    ) -> Result<()> {
        for mut registration in self.catalog.take_owed() {
            if !registration.has_work() {
                continue;
            }
            if let Some(scoped) = registration.acp.bind_transaction(self.acpstore()?) {
                registration.acp = scoped;
                registration.run().await?;
                continue;
            }

            let markers = self
                .view_acp_registration_markers(&registration.schemas)
                .await?;
            check_cleanup_claims(&markers)?;
            if !prepared.iter().any(|input| {
                registration.matches_schemas(&input.schemas) && input.markers == markers
            }) {
                return Err(Error::ViewCollectionAcpInput(ViewAcpRegistrationInput {
                    schemas: registration.schemas,
                    markers,
                }));
            }
            self.stage_view_acp_registration(&registration.creator, &markers)
                .await?;
        }
        Ok(())
    }

    async fn view_acp_registration_markers(
        &self,
        schemas: &[CollectionVersion],
    ) -> Result<Vec<RegistrationMarker>> {
        let systemstore = self.systemstore()?;
        let mut markers = Vec::new();
        for schema in schemas
            .iter()
            .filter(|schema| schema.is_branchable && schema.policy.is_some())
        {
            let key = ViewAcpRegistrationKey::new(&schema.collection_id);
            markers.push(RegistrationMarker {
                collection_id: schema.collection_id.clone(),
                value: systemstore.get(&key.bytes()).await.map_err(Error::from)?,
            });
        }
        Ok(markers)
    }

    async fn stage_view_acp_registration(
        &self,
        creator: &identity::Did,
        markers: &[RegistrationMarker],
    ) -> Result<()> {
        check_cleanup_claims(markers)?;

        let systemstore = self.systemstore()?;
        let registered = format!("{VIEW_ACP_REGISTERED_PREFIX}{creator}");
        for marker in markers {
            if marker
                .value
                .as_deref()
                .is_some_and(|value| value.starts_with(VIEW_ACP_CLEANED_PREFIX))
            {
                // Keep the generation: replacing it with a common registered
                // value could make an older provider answer reusable again.
                continue;
            }
            let key = ViewAcpRegistrationKey::new(&marker.collection_id);
            systemstore.set(&key.bytes(), registered.as_bytes()).await?;
        }
        Ok(())
    }
}

fn check_cleanup_claims(markers: &[RegistrationMarker]) -> Result<()> {
    let cleaning = markers
        .iter()
        .filter(|marker| {
            marker
                .value
                .as_deref()
                .is_some_and(|value| view_acp_cleanup_token(value).is_some())
        })
        .map(|marker| marker.collection_id.clone())
        .collect::<Vec<_>>();
    if !cleaning.is_empty() {
        return Err(Error::ViewCollectionAcpCleanup(cleaning));
    }

    Ok(())
}

#[cfg(test)]
#[path = "../../tests/txn/view_acp_inputs.rs"]
mod tests;
