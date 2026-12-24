use defra_p2p_adapter::ExplicitReplayCapabilityInput;

use super::AddReplicator;
use crate::scenario::Failure;

impl AddReplicator {
    pub(super) fn generated_capabilities(
        &self,
        source: &str,
        target: &str,
        versions: &[schema::CollectionVersion],
    ) -> crate::Result<Vec<ExplicitReplayCapabilityInput>> {
        let seed = self.common.identity_seed.ok_or_else(|| {
            Failure::operation("explicit replay capabilities need an identity seed".to_owned())
        })?;
        let identity = crate::scenario::identity::identity(seed);
        let mut names = self.collections.clone();
        if names.is_empty() {
            names.extend(
                versions
                    .iter()
                    .filter(|version| version.is_active)
                    .map(|version| version.name.clone()),
            );
            names.sort_unstable();
            names.dedup();
        }
        names
            .into_iter()
            .map(|name| {
                let collection_id = versions
                    .iter()
                    .find(|version| version.name == name && version.is_active)
                    .ok_or_else(|| Failure::operation(format!("collection {name} not found")))?
                    .collection_id
                    .clone();
                let capability = p2p::generate_explicit_replay_capability(
                    &identity,
                    source,
                    target,
                    &collection_id,
                    p2p::DEFAULT_EXPLICIT_REPLAY_CAPABILITY_TTL,
                )
                .map_err(|error| Failure::operation(error.to_string()))?;
                Ok(ExplicitReplayCapabilityInput {
                    collection_id,
                    capability,
                })
            })
            .collect()
    }

    pub(super) fn peer_id(address: &str) -> crate::Result<String> {
        let id = address.split_once('@').map_or(address, |(id, _)| id);
        defra_pinc::parse_canonical_peer_id(id)
            .map(|id| id.to_string())
            .map_err(|error| Failure::operation(error.to_string()))
    }
}
