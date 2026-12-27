//! Node lifecycle: create, close, and report options.

pub(crate) mod options;
mod sanitized;
mod transport;
mod vera;

#[cfg(test)]
mod startup_tests;
#[cfg(test)]
mod tests;
#[cfg(feature = "vera")]
mod vera_keyring;
#[cfg(all(test, feature = "vera"))]
mod vera_node_tests;
#[cfg(all(test, feature = "vera"))]
mod vera_tests;

use std::sync::Arc;

use kovan::{Atom, AtomOption};

use crate::ffi_entry;
use crate::state::{IdentityReceiver, NodeIdentity, NodeState, P2PState, NODES, TXNS};
use crate::target::{resolve_node, ERR_INVALID_HANDLE};
use crate::try_ffi;
use crate::types::{DefraNewNodeResult, DefraResult, NodeInitOptions};

use options::{NodeSetup, StoreLocation};

/// Creates and starts an embedded DefraDB node.
///
/// # Safety
///
/// Every non-null pointer in `options` must be valid for the call: strings
/// null-terminated, byte buffers at least their stated length.
pub unsafe fn defra_node_new(options: NodeInitOptions) -> DefraNewNodeResult {
    ffi_entry! {
        let Some(rt) = crate::runtime::edge() else {
            return DefraNewNodeResult::error(crate::helpers::ERR_RUNTIME_NOT_INITIALIZED);
        };
        let prepared = options::read(&options).and_then(|setup| {
            let transport = transport::read(&options)?;
            let options_json = sanitized::options_json(&options, &setup, &transport);
            Ok((setup, transport, options_json))
        });
        let (setup, transport, options_json) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return DefraNewNodeResult::error(error),
        };

        let result = crate::helpers::block_on(
            rt,
            build_node_state(setup, transport, options_json, rt.clone()),
        )
        .map(|state| NODES.insert(state));

        match result {
            Ok(handle) => DefraNewNodeResult::success(handle),
            Err(error) => DefraNewNodeResult::error(error),
        }
    }
}

/// Builds a node whose network work, P2P included, runs on `edge`.
pub(crate) async fn build_node_state(
    setup: NodeSetup,
    transport: defra_node::TransportConfig,
    options_json: serde_json::Value,
    edge: edge::Edge,
) -> Result<NodeState, String> {
    let NodeSetup {
        store,
        store_file_size,
        store_encryption_key,
        mut config,
        identity,
        signing_enabled,
        searchable_encryption_key,
        peer_key,
        links,
        genesis_readers,
    } = setup;

    let db_path = match store {
        StoreLocation::Memory => None,
        StoreLocation::Path(path) => Some(path),
    };
    config.transport = transport;
    config.edge = Some(edge);
    // Go's P2PPrivateKey is an option of one start: used as given, never
    // checked against or recorded in the store.
    if let Some(key) = peer_key {
        config.start_peer_key = Some(
            defra_node::StartPeerKey::from_ed25519_private_key(&key)
                .map_err(|error| error.to_string())?,
        );
    }

    // A persistent store opens with the server profile. The embedding process
    // is this node's only caller, so its transactions serve whichever identity
    // a call acts as, as in Go.
    let mut builder = defra_node::NodeBuilder::default()
        .with_config(config)
        .with_store_profile(defra_node::StoreProfile::Server)
        .with_txn_ownership(db::TxnOwnership::Embedder);
    if let Some(path) = &db_path {
        builder = builder.data_path(path);
    }
    if let Some(bytes) = store_file_size {
        let mut options = storage::RegolithStoreOptions::default();
        options.engine = options.engine.target_file_size(bytes);
        builder = builder.with_regolith_options(options);
    }
    if let Some(key) = store_encryption_key {
        builder = builder.with_at_rest_encryption_key(*key);
    }
    let follows_genesis_receiver = !genesis_readers.is_empty();
    if follows_genesis_receiver {
        builder = builder.with_document_projector(genesis_readers.into_projector());
    }
    let links = match links {
        Some(setup) => {
            let (installed, links) = setup.install(builder);
            builder = installed;
            Some(links)
        }
        None => None,
    };
    let node = builder.build().await.map_err(|error| error.to_string())?;
    let options_json = sanitized::with_node(options_json, &node);

    let state = NodeState {
        database: node.database().clone(),
        background_tasks: node.background_tasks(),
        query_runner: node.runner().clone(),
        nac_manager: node.nac_manager().clone(),
        document_acp: node.document_acp(),
        event_bus: node.event_bus().clone(),
        local_zanzibar_store: node.local_zanzibar_store().cloned(),
        p2p: node
            .p2p_system()
            .cloned()
            .map(|system| Arc::new(P2PState::new(system))),
        node_identity: Arc::new(Atom::new(
            node.node_identity_did()
                .map(|did| NodeIdentity::hold(did.to_owned())),
        )),
        signing_enabled,
        query_limits: node.query_limits(),
        se_encryption_key: searchable_encryption_key
            .map_or_else(AtomOption::none, AtomOption::some),
        options_json,
        links,
        node: Arc::new(node),
    };
    if follows_genesis_receiver {
        state
            .database
            .follow_genesis_receiver(Arc::new(IdentityReceiver(state.node_identity.clone())));
    }
    // The node holds the key now; the handle's state may go.
    drop(identity);
    if let Err(error) = state.sync_replicator_push_options() {
        // A node that will not be returned is shut down, not just dropped:
        // dropping it would leave its transport and workers running and its
        // store open.
        if let Err(closing) = shut_down(&state).await {
            tracing::warn!(%closing, "shutting down a node that failed to start");
        }
        return Err(error.to_string());
    }
    Ok(state)
}

/// Shuts node `state` down: its own shutdown stops its tasks and transport
/// and closes the database, and the event bus is FFI's to close. The signing
/// store is process-wide and other nodes still use it, so the node gives back
/// only its own hold on its identity's key.
async fn shut_down(state: &NodeState) -> Result<(), String> {
    let closed = state.node.shutdown().await;
    state.event_bus.close();
    if let Some(identity) = &*state.node_identity.swap(None) {
        identity.release();
    }
    closed.map_err(|error| format!("failed to close database: {}", error))
}

/// Closes the node and releases its handle, with every transaction,
/// subscription and blob writer or reader still open on it.
#[no_mangle]
pub extern "C" fn defra_node_close(node_ptr: usize) -> DefraResult {
    ffi_entry! {
        use crate::state::{BLOB_READERS, BLOB_WRITERS, GRAPHQL_SUBSCRIPTIONS};

        let rt = try_ffi!(crate::helpers::get_rt());

        // The node leaves the registry before its transactions and
        // subscriptions are swept, so a concurrent create, subscribe or
        // set_identity that looks it up from here on fails instead of
        // registering something that outlives the node.
        let state = match NODES.remove(node_ptr) {
            Some(state) => state,
            None => return DefraResult::error(ERR_INVALID_HANDLE),
        };
        for sub_state in GRAPHQL_SUBSCRIPTIONS.remove_for_node(node_ptr) {
            sub_state.service.stop();
            state.event_bus.unsubscribe(sub_state.event_sub_id);
        }
        TXNS.remove_for_node(node_ptr);
        BLOB_WRITERS.remove_for_node(node_ptr);
        BLOB_READERS.remove_for_node(node_ptr);

        let result = crate::helpers::block_on(rt, shut_down(&state));
        drop(state);

        match result {
            Ok(()) => DefraResult::ok(),
            Err(error) => DefraResult::error(error),
        }
    }
}

/// Returns the node's configuration options as JSON, with every value that
/// could locate or unlock the node redacted.
#[no_mangle]
pub extern "C" fn defra_node_options(node_ptr: usize) -> DefraResult {
    ffi_entry! {
        try_ffi!(resolve_node(node_ptr));
        match NODES.get(node_ptr, |state| state.options_json.to_string()) {
            Some(json) => DefraResult::success(json),
            None => DefraResult::error(ERR_INVALID_HANDLE),
        }
    }
}
