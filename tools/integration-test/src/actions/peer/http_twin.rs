//! The HTTP request that asks a node what an [`Operation`] asks it over P2P,
//! so a test can hold the two answers side by side.

use crate::actions::peer::support::failed;
use crate::client_type::network_edge;
use crate::scenario::identity::private_key_hex;
use crate::scenario::Failure;
use crate::test_case::State;
use cli::commands::client::http_client::mint_manage_token;
use defra_p2p_adapter::rpc::frame::{Failure as Refusal, Operation, Truncation};
use defra_p2p_adapter::rpc::node::NodeOperation;
use serde_json::{json, Value};

/// One HTTP request: its method, its path under `/api/v0`, its query and
/// its body.
pub(super) struct Twin {
    method: http::Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
    content_type: &'static str,
}

impl Twin {
    pub(super) fn new(method: http::Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            body: None,
            content_type: "text/plain",
        }
    }

    pub(super) fn query(mut self, key: &'static str, value: Option<String>) -> Self {
        self.query.extend(value.map(|value| (key, value)));
        self
    }

    pub(super) fn text(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into().into_bytes());
        self
    }

    pub(super) fn json(mut self, body: &impl serde::Serialize) -> Self {
        self.body = Some(serde_json::to_vec(body).expect("a body that serializes"));
        self.content_type = "application/json";
        self
    }
}

/// The request `operation` is, or `None` for one that is not a call of the
/// collection, index, lens, view, access control and P2P network API.
fn twin(operation: &Operation) -> Option<Twin> {
    use http::Method as M;
    let selector = |twin: Twin,
                    version: &Option<String>,
                    collection: &Option<String>,
                    inactive: &Option<bool>| {
        twin.query("version_id", version.clone())
            .query("collection_id", collection.clone())
            .query(
                "get_inactive",
                inactive.map(|inactive| inactive.to_string()),
            )
    };
    Some(match operation {
        Operation::Access(access) => super::http_twin_access::twin(access),
        Operation::Network(network) => super::http_twin_network::twin(network),
        Operation::Node(node) => super::http_twin_node::twin(node),
        Operation::StoreBackup(backup) => super::http_twin_backup::twin(backup),
        Operation::AddCollection { sdl, if_missing } => {
            let twin = Twin::new(M::POST, "collections").text(sdl.clone());
            twin.query("if-missing", if_missing.then(|| "true".to_owned()))
        }
        Operation::GetCollections {
            name,
            version_id,
            collection_id,
            get_inactive,
        } => selector(
            Twin::new(M::GET, "collections").query("name", name.clone()),
            version_id,
            collection_id,
            get_inactive,
        ),
        Operation::PatchCollections { patch, migration } => Twin::new(M::PATCH, "collections")
            .json(&json!({ "Patch": patch, "Migration": migration })),
        Operation::SetActiveCollection { version_id } => {
            Twin::new(M::POST, "collections/default").text(version_id.clone())
        }
        Operation::TruncateCollection { name, filter } => {
            let twin = Twin::new(M::DELETE, format!("collections/{name}/truncate"));
            match filter {
                Truncation::All => twin,
                Truncation::Matching(filter) => twin.json(&json!({ "filter": filter })),
            }
        }
        Operation::PurgeDocuments { name, doc_ids } => {
            Twin::new(M::DELETE, format!("collections/{name}/documents/purge"))
                .json(&json!({ "docIDs": doc_ids }))
        }
        Operation::CollectionExists { name } => {
            Twin::new(M::GET, format!("collections/{name}/exists"))
        }
        Operation::DeleteCollectionVersions { version_ids } => {
            Twin::new(M::DELETE, "collections/versions").json(version_ids)
        }
        Operation::DeleteCollections { names, active_only } => Twin::new(M::DELETE, "collections")
            .query("name", Some(names.join(",")))
            .query("active-only", Some(active_only.to_string())),
        Operation::PruneHistory { name } => {
            Twin::new(M::POST, format!("collections/{name}/history/prune"))
        }
        Operation::ListActions => Twin::new(M::GET, "actions"),
        Operation::CreateIndex { collection, index } => {
            Twin::new(M::POST, format!("collections/{collection}/indexes")).json(index)
        }
        Operation::ListIndexes {
            collection: Some(collection),
        } => Twin::new(M::GET, format!("collections/{collection}/indexes")),
        Operation::ListIndexes { collection: None } => Twin::new(M::GET, "collections/indexes"),
        Operation::DeleteIndex { collection, name } => Twin::new(
            M::DELETE,
            format!("collections/{collection}/indexes/{name}"),
        ),
        Operation::AddEncryptedIndex {
            collection,
            field_name,
        } => {
            let twin = Twin::new(
                M::POST,
                format!("collections/{collection}/encrypted-indexes"),
            );
            match field_name {
                Some(field) => twin.json(&json!({ "FieldName": field })),
                None => twin,
            }
        }
        Operation::ListEncryptedIndexes { collection } => Twin::new(
            M::GET,
            format!("collections/{collection}/encrypted-indexes"),
        ),
        Operation::ListAllEncryptedIndexes => Twin::new(M::GET, "encrypted-indexes"),
        Operation::DeleteEncryptedIndex { collection, field } => Twin::new(
            M::DELETE,
            format!("collections/{collection}/encrypted-indexes/{field}"),
        ),
        Operation::SetMigration { config } => {
            Twin::new(M::POST, "collections/migrations").text(config.clone())
        }
        Operation::AddLens { lens } => Twin::new(M::POST, "lens").json(&json!({ "lens": lens })),
        Operation::ListLenses => Twin::new(M::GET, "lens"),
        Operation::AddView {
            query,
            sdl,
            transform,
        } => Twin::new(M::POST, "view")
            .json(&json!({ "Query": query, "SDL": sdl, "TransformCID": transform })),
        Operation::RefreshViews {
            name,
            names,
            version_id,
            collection_id,
            get_inactive,
        } => {
            let twin = selector(
                Twin::new(M::POST, "view/refresh").query("name", name.clone()),
                version_id,
                collection_id,
                get_inactive,
            );
            match names {
                Some(names) => twin.json(&json!({ "Names": names })),
                None => twin,
            }
        }
        Operation::GcDownsampleHistories { names } => {
            let twin = Twin::new(M::POST, "views/gc");
            match names {
                Some(names) => twin.json(&json!({ "Names": names })),
                None => twin,
            }
        }
        Operation::Graphql { .. }
        | Operation::BeginTransaction { .. }
        | Operation::CommitTransaction
        | Operation::DiscardTransaction
        | Operation::TransactionOutcome => return None,
    })
}

/// What the HTTP API answered: its status and its body.
struct Answer {
    status: u16,
    body: Vec<u8>,
}

fn send(
    state: &State,
    url: String,
    twin: Twin,
    txn: Option<String>,
    identity: Option<u64>,
) -> crate::Result<Answer> {
    let edge = network_edge();
    let token = match identity {
        None => None,
        Some(seed) => {
            let host = url.split('/').nth(2).unwrap_or_default();
            Some(mint_manage_token(&private_key_hex(seed), host).map_err(failed)?)
        }
    };
    state
        .block_on(edge.clone().spawn(async move {
            let mut request = net::http::Client::new(edge)
                .request(twin.method, url)
                .query(&twin.query);
            if let Some(token) = token {
                request = request.header("Authorization", format!("Bearer {token}"));
            }
            if let Some(txn) = txn {
                request = request.header("x-defradb-tx", txn);
            }
            if let Some(body) = twin.body {
                request = request.header("Content-Type", twin.content_type).body(body);
            }
            let response = request.send().await?;
            let status = response.status().as_u16();
            Ok::<_, net::Error>(Answer {
                status,
                body: response.bytes().await?.to_vec(),
            })
        }))
        .map_err(failed)?
        .map_err(failed)
}

/// The same operation asked of `node`'s HTTP API by `identity`: in a transaction
/// of its own when `in_transaction`, which it opens and discards, so the
/// operation is the first it runs there.
fn ask(
    state: &State,
    node: &str,
    operation: &Operation,
    in_transaction: bool,
    identity: Option<u64>,
) -> crate::Result<Answer> {
    let twin = twin(operation).ok_or_else(|| {
        Failure::operation(format!("{operation:?} has no HTTP request to compare with"))
    })?;
    let root = format!("{}/api/v0", state.url_on(node)?);
    let txn = match in_transaction {
        false => None,
        true => {
            let begun = send(
                state,
                format!("{root}/tx"),
                Twin::new(http::Method::POST, "tx"),
                None,
                identity,
            )?;
            let begun: Value = serde_json::from_slice(&begun.body).map_err(failed)?;
            Some(begun["id"].to_string())
        }
    };
    let url = format!("{root}/{}", twin.path);
    let answer = send(state, url, twin, txn.clone(), identity);
    if let Some(txn) = txn {
        let url = format!("{root}/tx/{txn}");
        send(
            state,
            url,
            Twin::new(http::Method::DELETE, "tx"),
            None,
            identity,
        )?;
    }
    answer
}

/// Whether the operation's answer is text, as the schema is, not JSON.
pub(super) fn answers_text(operation: &Operation) -> bool {
    matches!(operation, Operation::Node(NodeOperation::Schema))
}

/// A body as JSON, an empty one as null.
fn parsed(body: &[u8]) -> crate::Result<Value> {
    match body.is_empty() {
        true => Ok(Value::Null),
        false => serde_json::from_slice(body)
            .map_err(|error| Failure::Contradicted(format!("an answer that is not JSON: {error}"))),
    }
}

/// Fails unless the node's HTTP API answers `operation` as `peer` did: the
/// same body on success, an empty one only where HTTP sends none, the same
/// status, message, code and outcome on a refusal.
pub(super) fn same_as_http(
    state: &State,
    node: &str,
    operation: &Operation,
    in_transaction: bool,
    identity: Option<u64>,
    peer: Result<&[u8], &Refusal>,
) -> crate::Result<()> {
    let http = ask(state, node, operation, in_transaction, identity)?;
    if let Ok(answer) = peer {
        if http.status == 200 && answer.is_empty() != http.body.is_empty() {
            return Err(Failure::Contradicted(format!(
                "a body of {} bytes over P2P, of {} over HTTP",
                answer.len(),
                http.body.len()
            )));
        }
    }
    let text = answers_text(operation);
    let as_text = |body: &[u8]| Value::String(String::from_utf8_lossy(body).into_owned());
    let body = match text && http.status == 200 {
        true => as_text(&http.body),
        false => parsed(&http.body)?,
    };
    let (status, expected) = match peer {
        Ok(answer) if text => (200, as_text(answer)),
        Ok(answer) => (200, parsed(answer)?),
        Err(refusal) => (
            refusal.status,
            json!({
                "error": refusal.message,
                "code": refusal.code,
                "outcome": refusal.outcome,
            }),
        ),
    };
    let body = match (peer.is_err(), &body) {
        (true, Value::Object(error)) => json!({
            "error": error.get("error"),
            "code": error.get("code"),
            "outcome": error.get("outcome"),
        }),
        _ => body,
    };
    match http.status == status && body == expected {
        true => Ok(()),
        false => Err(Failure::Contradicted(format!(
            "over P2P: {status} {expected}; over HTTP: {} {body}",
            http.status
        ))),
    }
}
