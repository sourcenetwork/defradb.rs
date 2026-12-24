use crate::actions::peer::support::{addresses_of, failed};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::identity::private_key_hex;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use cli::commands::client::http_client::{mint_manage_token, ManageQueryResultResponse};
use defra_p2p_adapter::{RemoteManageOp, RemoteManageQueryOp, RemoteManageQueryResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Asks `target`, over its P2P management channel, to add `add_collections`
/// to its P2P collections, or to list them when none is named. This node
/// relays the request; the actor is the client identity, whose token names
/// the target.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagePeerCollections {
    pub target: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_collections: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

/// The management channel of a target and the actor that asks.
struct Managed {
    identity: u64,
    address: String,
    token: String,
}

impl ManagePeerCollections {
    fn managed(&self, state: &State) -> crate::Result<Managed> {
        for name in [self.common.node(), self.target.as_str()] {
            if state.node(name)?.is_go() {
                return Err(Failure::unsupported(format!(
                    "{} with Go node {name}: Go has no management channel",
                    Self::name()
                )));
            }
        }
        let identity = self
            .common
            .client_identity(Self::name())?
            .ok_or_else(|| Failure::operation("a management request names its actor".into()))?;
        let address = addresses_of(state, &[self.target.as_str()])?
            .into_iter()
            .next()
            .ok_or_else(|| Failure::operation(format!("{} has no P2P address", self.target)))?;
        let (peer, _) = defra_pinc::parse_public_peer_addr(&address).map_err(failed)?;
        let token =
            mint_manage_token(&private_key_hex(identity), &peer.to_string()).map_err(failed)?;
        Ok(Managed {
            identity,
            address,
            token,
        })
    }

    fn add(&self) -> Option<RemoteManageOp> {
        (!self.add_collections.is_empty()).then(|| RemoteManageOp::CollectionAdd {
            collection_ids: self.add_collections.clone(),
        })
    }
}

impl Op for ManagePeerCollections {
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
        let managed = self.managed(state)?;
        let node = state.node_on(self.common.node())?;
        let requester = node
            .p2p_system()
            .and_then(|system| system.manage_requester())
            .ok_or_else(|| Failure::operation("the node relays no management requests".into()))?;
        let token = managed.token.into_bytes();
        if let Some(op) = self.add() {
            state
                .block_on(requester.manage(&managed.address, token, op))
                .map_err(failed)?;
            return Ok(json!({}));
        }
        match state
            .block_on(requester.manage_query(
                &managed.address,
                token,
                RemoteManageQueryOp::CollectionList,
            ))
            .map_err(failed)?
        {
            RemoteManageQueryResult::Strings { values } => Ok(json!({ "collections": values })),
            other => Err(Failure::operation(format!("listed {other:?}"))),
        }
    }
}

impl Action for ManagePeerCollections {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for ManagePeerCollections {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let Managed {
                identity,
                address,
                token,
            } = action.managed(state)?;
            if let Some(op) = action.add() {
                state
                    .http_as(action.common.node(), Some(identity), |client| async move {
                        client.p2p_manage(&address, &token, op).await
                    })?
                    .map_err(failed)?;
                return Ok(json!({}));
            }
            let listed = state
                .http_as(action.common.node(), Some(identity), |client| async move {
                    client
                        .p2p_manage_query(&address, &token, RemoteManageQueryOp::CollectionList)
                        .await
                })?
                .map_err(failed)?;
            match listed {
                ManageQueryResultResponse::Strings { values } => {
                    Ok(json!({ "collections": values }))
                }
                other => Err(Failure::operation(format!("listed {other:?}"))),
            }
        });
    }
}

impl CliRun for ManagePeerCollections {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let managed = action.managed(state)?;
            let verb = match action.add_collections.is_empty() {
                true => "list",
                false => "add",
            };
            let mut args = vec!["p2p", "manage", "collection", verb];
            args.extend(["--target", managed.address.as_str()]);
            args.extend(action.add_collections.iter().map(String::as_str));
            let printed = state
                .defra_client_as_harness(action.common.node(), None, Some(managed.identity), &args)
                .map_err(Failure::operation)?;
            Ok(match action.add_collections.is_empty() {
                true => json!({ "collections": printed["values"] }),
                false => json!({}),
            })
        });
    }
}
