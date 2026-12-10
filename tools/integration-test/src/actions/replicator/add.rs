use crate::actions::peer::support::{addresses_of, failed, REPLICATOR_COMPLETED};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_node::{ReplicationFilter, ReplicationFilters};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `replicator.add` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddReplicator {
    pub target: String,
    /// The collections to push; none pushes every collection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
    /// Query-filter conditions every listed collection's documents must
    /// match to be pushed, as the CLI's `--filter` takes them.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub filter: Value,
    /// Sign and supply one replay capability per selected collection over HTTP.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit_replay_capabilities: bool,
    /// Name the target by its peer id alone, with none of its addresses: the
    /// node reaches it at an address it already knows, such as a local
    /// link's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_id: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl AddReplicator {
    /// The target's addresses, or with `by_id` the peer id each starts with.
    fn addresses(&self, state: &State) -> crate::Result<Vec<String>> {
        let mut addresses = addresses_of(state, &[self.target.as_str()])?;
        if self.by_id {
            for address in &mut addresses {
                address.truncate(address.find('@').unwrap_or(address.len()));
            }
            addresses.dedup();
        }
        Ok(addresses)
    }

    fn filters(&self) -> ReplicationFilters {
        let Some(conditions) = self.filter.as_object() else {
            return ReplicationFilters::new();
        };
        self.collections
            .iter()
            .map(|collection| {
                (
                    collection.clone(),
                    ReplicationFilter::predicate(conditions.clone()),
                )
            })
            .collect()
    }
}

impl Op for AddReplicator {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        if self.explicit_replay_capabilities {
            return Err(Failure::unsupported(
                "AddReplicator explicitReplayCapabilities",
            ));
        }
        let identity = self.common.client_identity(Self::name())?;
        let addresses = self.addresses(state)?;
        let (test_node, node) = (
            state.node(self.common.node())?,
            state.node_on(self.common.node())?,
        );
        test_node.replicator_completed(
            || {
                state
                    .block_on(state.scope_as(None, identity).scoped(&node).add_replicator(
                        &addresses,
                        &self.collections,
                        self.filters(),
                    ))
                    .map_err(failed)
            },
            REPLICATOR_COMPLETED,
        )?;
        Ok(json!({}))
    }
}

impl Action for AddReplicator {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for AddReplicator {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let addresses = action.addresses(state)?;
            let (collections, filters) = (action.collections.clone(), action.filters());
            let with_capabilities = action.explicit_replay_capabilities;
            let capability_action = action.clone();
            let test_node = state.node(action.common.node())?;
            test_node
                .replicator_completed(
                    || {
                        state
                            .http_as(action.common.node(), identity, |client| async move {
                                let capabilities = if with_capabilities {
                                    let local = client.peer_info().await.map_err(failed)?;
                                    let local = local.first().ok_or_else(|| {
                                        Failure::operation(
                                            "local node has no P2P address".to_owned(),
                                        )
                                    })?;
                                    let target = addresses.first().ok_or_else(|| {
                                        Failure::operation(
                                            "replicator add has no target address".to_owned(),
                                        )
                                    })?;
                                    let versions = client
                                        .get_collections(
                                            None,
                                            &schema::CollectionSelector::default(),
                                        )
                                        .await
                                        .map_err(failed)?;
                                    capability_action.generated_capabilities(
                                        &Self::peer_id(local)?,
                                        &Self::peer_id(target)?,
                                        &versions,
                                    )?
                                } else {
                                    Vec::new()
                                };
                                match filters.is_empty() && !with_capabilities {
                                    true => client.add_replicator(&addresses, &collections).await,
                                    false => {
                                        client
                                            .p2p_replicator_add(
                                                &collections,
                                                addresses.first().map(String::as_str),
                                                filters,
                                                &capabilities,
                                            )
                                            .await
                                    }
                                }
                                .map_err(failed)
                            })?
                            .map_err(failed)
                    },
                    REPLICATOR_COMPLETED,
                )
                .map(|()| json!({}))
        });
    }
}

impl CliRun for AddReplicator {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            if action.explicit_replay_capabilities {
                return Err(Failure::unsupported(
                    "AddReplicator explicitReplayCapabilities",
                ));
            }
            let identity = action.common.client_identity(Self::name())?;
            let addresses = action.addresses(state)?;
            let (collections, filter) = (action.collections.join(","), action.filter.to_string());
            let mut args = vec!["p2p", "replicator", "add"];
            if !action.collections.is_empty() {
                args.extend(["-c", collections.as_str()]);
            }
            if !action.filter.is_null() {
                args.extend(["--filter", filter.as_str()]);
            }
            args.extend(addresses.iter().map(String::as_str));
            state
                .node(action.common.node())?
                .replicator_completed(
                    || {
                        state
                            .defra_client_as_harness(action.common.node(), None, identity, &args)
                            .map_err(Failure::operation)
                    },
                    REPLICATOR_COMPLETED,
                )
                .map(|_| json!({}))
        });
    }
}
