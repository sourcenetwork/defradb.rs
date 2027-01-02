use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client_type::network_edge;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use testo::prelude::*;

/// Adds the collections declared in `sdl`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCollection {
    pub sdl: Text,
    /// The transaction to add them in, by the order it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    /// The collection versions the request must return.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_results: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The stable code the refusal must carry; only a Rust node sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error_code: Option<String>,
    /// The status a refusal answers with over HTTP, checked under `RustHttp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_http_status: Option<u16>,
    /// Index every field once the SDL's captures are resolved, for the
    /// secondary-index multiplier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub index_every_field: bool,
    /// Keep a collection that exists with the same definition, a Rust-only
    /// option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_missing: bool,
    /// Join the collections as existing ones this client identity owns on the
    /// document ACP provider, registering nothing: a Rust-only mode
    /// (`defra.acp.branchable.join_existing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_owner_seed: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AddCollection {
    fn common(&self) -> &Common {
        &self.common
    }

    /// Go's `ExpectedResults` are checked against the returned collections.
    fn expected_data(&self) -> &Value {
        match self.expected_data.is_null() {
            true => &self.expected_results,
            false => &self.expected_data,
        }
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn expected_error_code(&self) -> Option<&str> {
        self.expected_error_code.as_deref()
    }

    fn resolved(self) -> Self {
        match self.index_every_field {
            true => crate::multiplier::secondary_index::with_indexes(&self),
            false => self,
        }
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let identity = self.common.acting_identity(Self::name(), state)?;
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as_on(self.common.node(), self.txn, identity),
        );
        let sdl = self.sdl.as_str();
        let owner = self.join_owner(state)?;
        state
            .block_on(async {
                let scope = scope.on(&node);
                match (&owner, self.if_missing) {
                    (Some(owner), _) => scope.join_collections(sdl, owner, self.if_exists()).await,
                    (None, true) => scope.add_collection_if_missing(sdl).await,
                    (None, false) => scope.add_collection(sdl).await,
                }
            })
            .map(|collections| json!({ "collections": collections }))
            .map_err(Failure::into_coded_node_failure)
    }
}

impl AddCollection {
    /// The DID of the owner a join expects, when the action is a join.
    fn join_owner(&self, state: &State) -> crate::Result<Option<identity::Did>> {
        use identity::Identity as _;
        match self.join_owner_seed {
            Some(_) if state.node(self.common.node())?.is_go() => Err(Failure::unsupported(
                format!("{} argument joinOwnerSeed on a Go node", Self::name()),
            )),
            Some(seed) => crate::scenario::identity::identity(seed)
                .did()
                .map(Some)
                .map_err(|error| Failure::operation(error.to_string())),
            None => Ok(None),
        }
    }

    /// The path below `/api/v0/collections` and the query the add posts to.
    fn route(&self, owner: Option<&identity::Did>) -> String {
        match (owner, self.if_missing) {
            (Some(owner), true) => format!("/join?owner={owner}&if-missing=true"),
            (Some(owner), false) => format!("/join?owner={owner}"),
            (None, true) => "?if-missing=true".to_owned(),
            (None, false) => String::new(),
        }
    }

    fn if_exists(&self) -> schema::IfExists {
        match self.if_missing {
            true => schema::IfExists::KeepSame,
            false => schema::IfExists::Refuse,
        }
    }

    /// The collections an HTTP or CLI add printed, as the in-process add
    /// returns them, when the action checks them.
    fn printed(&self, output: Value) -> crate::Result<Value> {
        if self.expected_results.is_null() {
            return Ok(json!({}));
        }
        let collections: Vec<schema::CollectionVersion> = serde_json::from_value(output)
            .map_err(|e| Failure::operation(format!("collection add output: {e}")))?;
        Ok(json!({ "collections": collections }))
    }

    /// The refusal of an add posted straight to the HTTP API, after its status
    /// is checked: the client reports a refusal without one.
    fn refused_with(&self, state: &State, expected: u16) -> crate::Result<Value> {
        self.common.plain(Self::name())?;
        let url = format!(
            "{}/api/v0/collections{}",
            state.url_on(self.common.node())?,
            self.route(self.join_owner(state)?.as_ref())
        );
        let (sdl, txn) = (self.sdl.as_str().to_owned(), state.txn_id(self.txn));
        let (status, body) = state
            .block_on(network_edge().spawn(async move {
                let mut request = net::http::Client::new(network_edge())
                    .post(url)
                    .header("Content-Type", "text/plain");
                if let Some(txn) = txn {
                    request = request.header("x-defradb-tx", txn);
                }
                let response = request.body(sdl).send().await?;
                let status = response.status().as_u16();
                Ok::<_, net::Error>((status, response.text().await?))
            }))
            .map_err(|error| Failure::operation(error.to_string()))?
            .map_err(|error| Failure::operation(error.to_string()))?;
        // Without the text, so a wrong status never matches the expected error.
        if status != expected {
            return Err(Failure::operation(format!(
                "the add answered {status}, not {expected}"
            )));
        }
        let body: Value = serde_json::from_str(&body)
            .map_err(|error| Failure::operation(format!("bad refusal {body:?}: {error}")))?;
        let message = body["error"].as_str().unwrap_or_default().to_owned();
        Err(Failure::operation(message).with_code(body["code"].as_str()))
    }

    /// Fails on the Rust-only directives and options a Go node does not know,
    /// and on the view settings, which Go refuses on a collection with another
    /// error than defradb.rs.
    fn check_go(&self, state: &State) -> crate::Result<()> {
        let go = state.node(self.common.node())?.is_go();
        if go && self.if_missing {
            return Err(Failure::unsupported(format!(
                "{} argument ifMissing on a Go node",
                Self::name()
            )));
        }
        let sdl = self.sdl.as_str();
        let directive = crate::actions::shared::rust_only_directive(sdl)
            .map(str::to_owned)
            .or_else(|| {
                crate::actions::shared::view_setting_directive(sdl).map(|name| format!("@{name}"))
            });
        match directive.filter(|_| go) {
            Some(directive) => Err(Failure::unsupported(format!(
                "{} directive {directive} on a Go node",
                Self::name()
            ))),
            None => Ok(()),
        }
    }
}

impl Action for AddCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for AddCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            action.check_go(state)?;
            if let Some(expected) = action.expected_http_status {
                return action.refused_with(state, expected);
            }
            let sdl = action.sdl.as_str().to_owned();
            let txn = state.txn_id(action.txn);
            let if_missing = action.if_missing;
            let owner = action.join_owner(state)?;
            state
                .http_as(action.common.node(), identity, |client| async move {
                    let txn = txn.as_deref();
                    match (owner, if_missing) {
                        (Some(owner), _) => {
                            client
                                .schema_join(&sdl, owner.as_str(), if_missing, txn)
                                .await
                        }
                        (None, true) => client.schema_add_if_missing(&sdl, txn).await,
                        (None, false) => client.schema_add(&sdl, txn).await,
                    }
                })?
                .map_err(|e| Failure::operation(e.to_string()).with_code(e.code()))
                .and_then(|output| action.printed(output))
        });
    }
}

impl CliRun for AddCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let owner = action.join_owner(state)?;
            let mut args = match &owner {
                Some(owner) => vec![
                    "collection",
                    "join",
                    action.sdl.as_str(),
                    "--owner",
                    owner.as_str(),
                ],
                None => vec!["collection", "add", action.sdl.as_str()],
            };
            if action.if_missing {
                args.push("--if-missing");
            }
            state
                .defra_client_as_harness(action.common.node(), action.txn, identity, &args)
                .map_err(Failure::operation)
                .and_then(|output| action.printed(output))
        });
    }
}
