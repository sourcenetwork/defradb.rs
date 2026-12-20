//! A C caller's [`NodeInitOptions`], read into what builds the node.

use std::ffi::c_int;
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::state::{IdentityState, IDENTITIES};
use crate::target::{go_string, non_empty};
use crate::types::NodeInitOptions;

/// Maximum length for private key byte slices passed via FFI.
pub(crate) const MAX_PRIVATE_KEY_LEN: usize = 128;

/// Where the node's store lives.
pub(crate) enum StoreLocation {
    Memory,
    Path(String),
}

/// Everything [`NodeInitOptions`] decides, read before the node is built.
pub(crate) struct NodeSetup {
    pub(crate) store: StoreLocation,
    pub(crate) store_file_size: Option<u64>,
    pub(crate) store_encryption_key: Option<Zeroizing<[u8; 32]>>,
    pub(crate) config: defra_node::NodeConfig,
    /// The identity `identity_ptr` names, kept until the node holds its key,
    /// so freeing the handle while the node starts cannot take the key away.
    pub(crate) identity: Option<Arc<IdentityState>>,
    pub(crate) signing_enabled: bool,
    pub(crate) searchable_encryption_key: Option<Zeroizing<Vec<u8>>>,
    pub(crate) peer_key: Option<Zeroizing<Vec<u8>>>,
    /// The local links the host's radio reports to, and the configuration
    /// the node starts them with, when `options` names a link host.
    pub(crate) links: Option<crate::p2p::link::Setup>,
    /// The field of a document's genesis that names its initial reader, per
    /// collection.
    pub(crate) genesis_readers: defra_node::GenesisReaders,
}

/// Reads `options`.
///
/// # Safety
///
/// Every non-null pointer in `options` must be valid: strings
/// null-terminated, byte buffers at least their stated length.
pub(crate) unsafe fn read(options: &NodeInitOptions) -> Result<NodeSetup, String> {
    reject_unsupported(options)?;

    let store_type = go_string(options.store_type).to_lowercase();
    let db_path = non_empty(options.db_path);
    let store = match (store_type.as_str(), db_path) {
        ("memory", _) | (_, None) => StoreLocation::Memory,
        _ if options.in_memory != 0 => StoreLocation::Memory,
        ("", Some(path)) => StoreLocation::Path(path),
        (other, Some(path)) => match defra_core::parse_store_backend(other) {
            Some(defra_core::StoreBackend::Memory) => StoreLocation::Memory,
            Some(defra_core::StoreBackend::Regolith) => StoreLocation::Path(path),
            None => {
                return Err(format!(
                    "unknown store type '{}'. Supported: regolith, memory",
                    other
                ))
            }
        },
    };

    let identity = match options.identity_ptr {
        0 => None,
        handle => Some(
            IDENTITIES
                .get(handle)
                .ok_or_else(|| "identity_ptr is not an identity handle".to_string())?,
        ),
    };
    let signing = match &identity {
        Some(identity) => defra_node::NodeSigning::RegisteredIdentity {
            did: identity.did.clone(),
        },
        None if options.disable_signing == 0 => defra_node::NodeSigning::Enabled { key: None },
        None => defra_node::NodeSigning::Disabled,
    };

    // An owner enables node ACP, as `NodeBuilder::with_node_acp_owner` does.
    let node_acp_owner = non_empty(options.node_acp_owner);
    let config = defra_node::NodeConfig {
        signing,
        document_acp: document_acp(options, &store, identity.as_deref())?,
        max_txn_retries: positive_int(options.max_transaction_retries)
            .map(|retries| retries as u32),
        chunk_size: positive_int(options.chunk_size).map(|size| size as usize),
        node_acp_enabled: options.enable_node_acp != 0 || node_acp_owner.is_some(),
        node_acp_owner,
        development: options.enable_development != 0,
        replication_filter: crate::replication_filter::from_options(options),
        peer_keyring: crate::peer_keyring::from_options(options)?,
        query_timeout: query_timeout(options.query_timeout_secs),
        backup_dir: non_empty(options.backup_dir).map(Into::into),
        ..Default::default()
    };

    let links = crate::p2p::link::from_options(options)?;
    let genesis_readers = defra_node::GenesisReaders::parse(&go_string(options.genesis_readers))
        .map_err(|error| error.to_string())?;
    if !genesis_readers.is_empty() && identity.is_none() && options.disable_signing != 0 {
        return Err(
            "genesis_readers needs a node identity this node keeps: signing is disabled and \
             identity_ptr is unset, so no document can name this node"
                .to_string(),
        );
    }
    // A Vera node signs every block whatever `disable_signing` asks, so the
    // options report and a call that leaves `enable_signing` unset follow it.
    let signing_enabled = options.disable_signing == 0 || config.document_acp.is_vera();
    Ok(NodeSetup {
        links,
        genesis_readers,
        store,
        store_file_size: (options.store_file_size > 0).then_some(options.store_file_size as u64),
        store_encryption_key: key_bytes(
            options.store_encryption_key,
            options.store_encryption_key_len,
            "store_encryption_key",
        )?
        .map(|key| {
            let key: [u8; 32] = key
                .as_slice()
                .try_into()
                .map_err(|_| format!("store_encryption_key must be 32 bytes, got {}", key.len()))?;
            Ok::<_, String>(Zeroizing::new(key))
        })
        .transpose()?,
        config,
        identity,
        signing_enabled,
        searchable_encryption_key: key_bytes(
            options.searchable_encryption_key,
            options.searchable_encryption_key_len,
            "searchable_encryption_key",
        )?,
        peer_key: key_bytes(
            options.p2p_private_key,
            options.p2p_private_key_len,
            "p2p_private_key",
        )?,
    })
}

/// `None` keeps the engine default; a zero duration turns the limit off.
fn query_timeout(secs: i64) -> Option<std::time::Duration> {
    match secs {
        0 => None,
        secs if secs < 0 => Some(std::time::Duration::ZERO),
        secs => Some(std::time::Duration::from_secs(secs as u64)),
    }
}

/// Go options this implementation does not support yet: set, they fail the
/// call rather than leave the caller believing they took effect.
///
/// # Safety
///
/// As for [`read`].
unsafe fn reject_unsupported(options: &NodeInitOptions) -> Result<(), String> {
    let http_set = non_empty(options.http_address).is_some()
        || non_empty(options.http_allowed_origins).is_some()
        || non_empty(options.tls_cert_path).is_some()
        || non_empty(options.tls_key_path).is_some()
        || options.http_read_timeout_ms != 0
        || options.http_write_timeout_ms != 0
        || options.http_idle_timeout_ms != 0;
    let unsupported = [
        (
            http_set,
            "the HTTP API options: an embedded node does not serve the HTTP API yet",
        ),
        (options.lens_pool_size != 0, "lens_pool_size"),
        (
            options.enable_clear_backoff_on_retry != 0,
            "enable_clear_backoff_on_retry",
        ),
        (
            non_empty(options.document_acp_path).is_some(),
            "document_acp_path: document ACP lives in the node's store",
        ),
        (
            non_empty(options.node_acp_path).is_some(),
            "node_acp_path: node ACP lives in the node's store",
        ),
        (
            // Older callers can still pass empty C strings in these slots.
            non_empty(options.remote_dac_log_id).is_some()
                || non_empty(options.remote_dac_grpc_address).is_some()
                || non_empty(options.remote_dac_comet_rpc_address).is_some()
                || non_empty(options.vera_chain_id).is_some(),
            GO_CHAIN_ACP,
        ),
    ];
    match unsupported.iter().find(|(set, _)| *set) {
        Some((_, what)) => Err(format!("not supported yet: {}", what)),
        None => Ok(()),
    }
}

/// The document ACP `document_acp_type` names: local, or a Vera node the
/// `vera_` fields configure ("remote" is Go's name for it).
///
/// # Safety
///
/// As for [`read`].
#[cfg_attr(not(feature = "vera"), allow(unused_variables))]
unsafe fn document_acp(
    options: &NodeInitOptions,
    store: &StoreLocation,
    identity: Option<&IdentityState>,
) -> Result<defra_node::DocumentAcpConfig, String> {
    match go_string(options.document_acp_type).to_lowercase().as_str() {
        "" | "local" if super::vera::any_set(options) => Err(
            "the vera_ options are set but document_acp_type is \"local\"; set it to \"vera\""
                .to_string(),
        ),
        "" | "local" => Ok(defra_node::DocumentAcpConfig::Local),
        #[cfg(feature = "vera")]
        "vera" | "remote" => Ok(defra_node::DocumentAcpConfig::Vera(super::vera::config(
            options, store, identity,
        )?)),
        #[cfg(not(feature = "vera"))]
        "vera" | "remote" => {
            Err("this build does not include Vera ACP; rebuild with the vera feature".to_string())
        }
        "none" => Err("not supported yet: document_acp_type \"none\"".to_string()),
        other => Err(format!(
            "unknown document_acp_type '{}'. Supported: local, vera",
            other
        )),
    }
}

/// Go's remote document ACP runs on its chain, which this implementation has
/// no client for; its remote document ACP is a Vera node.
const GO_CHAIN_ACP: &str = "Go's chain ACP options (remote_dac_ and vera_chain_id); \
     for remote document ACP set document_acp_type \"vera\" and the vera_ options";

/// A key the caller passed as a buffer and its length, or `None` for none.
///
/// # Safety
///
/// `ptr` must be null or valid for `len` bytes.
pub(crate) unsafe fn key_bytes(
    ptr: *const u8,
    len: c_int,
    name: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    if ptr.is_null() || len <= 0 {
        return Ok(None);
    }
    let len = len as usize;
    if len > MAX_PRIVATE_KEY_LEN {
        return Err(format!(
            "{}_len {} exceeds maximum {}",
            name, len, MAX_PRIVATE_KEY_LEN
        ));
    }
    // SAFETY: non-null and bounded above; the caller guarantees the buffer
    // is valid for its stated length.
    Ok(Some(Zeroizing::new(
        std::slice::from_raw_parts(ptr, len).to_vec(),
    )))
}

fn positive_int(value: c_int) -> Option<c_int> {
    (value > 0).then_some(value)
}
