//! The `vera_` fields of [`NodeInitOptions`], read into document ACP on a
//! Vera node.

#[cfg(feature = "vera")]
use std::io::ErrorKind;
#[cfg(feature = "vera")]
use std::path::{Path, PathBuf};
#[cfg(feature = "vera")]
use std::sync::Arc;

#[cfg(feature = "vera")]
use defra_core::SigningKeyType;

#[cfg(feature = "vera")]
use super::options::{key_bytes, StoreLocation};
#[cfg(feature = "vera")]
use crate::state::IdentityState;
use crate::target::non_empty;
use crate::types::NodeInitOptions;

/// The worker directory under a persistent store, as `defradb start` keeps it
/// under its root directory.
#[cfg(feature = "vera")]
const WORKER_DIR: &str = "vera-worker";

/// Whether any `vera_` field this implementation reads is set, so a caller
/// that sets one without choosing Vera is told instead of ignored.
///
/// # Safety
///
/// Every non-null pointer in `options` must be valid.
pub(crate) unsafe fn any_set(options: &NodeInitOptions) -> bool {
    non_empty(options.vera_rpc_address).is_some()
        || non_empty(options.vera_consensus_key).is_some()
        || non_empty(options.vera_genesis_id).is_some()
        || non_empty(options.vera_deployment_id).is_some()
        || non_empty(options.vera_worker_dir).is_some()
        || non_empty(options.vera_home_genesis).is_some()
        || non_empty(options.vera_home_epoch_length).is_some()
        || non_empty(options.vera_home_historical_key).is_some()
        || non_empty(options.vera_home_activation_commitment).is_some()
        || non_empty(options.vera_home_committee).is_some()
        || non_empty(options.vera_home_creator).is_some()
        || !options.vera_signer_key.is_null()
        || options.vera_signer_key_len != 0
}

#[cfg(feature = "vera")]
/// Document ACP on the Vera node the `vera_` fields name.
///
/// # Safety
///
/// Every non-null pointer in `options` must be valid: strings
/// null-terminated, byte buffers at least their stated length.
pub(crate) unsafe fn config(
    options: &NodeInitOptions,
    store: &StoreLocation,
    identity: Option<&IdentityState>,
) -> Result<defra_node::VeraConfig, String> {
    let required = |value: Option<String>, name: &str| {
        value.ok_or_else(|| format!("{name} is required for document_acp_type \"vera\""))
    };
    let rpc_address = required(non_empty(options.vera_rpc_address), "vera_rpc_address")?;
    let home = home_trust(options)?;
    let consensus_key = match home {
        Some(_) => String::new(),
        None => {
            let consensus_key =
                required(non_empty(options.vera_consensus_key), "vera_consensus_key")?;
            vera::vera_rs::decode_consensus_key(&consensus_key).map_err(|error| match error {
                vera::ProviderError::ConsensusKey(cause) => {
                    format!("vera_consensus_key: {cause}")
                }
                other => format!("vera_consensus_key: {other}"),
            })?;
            consensus_key
        }
    };
    let deployment = required(non_empty(options.vera_deployment_id), "vera_deployment_id")?;
    let deployment_id = deployment.trim().parse::<u64>().map_err(|_| {
        format!("vera_deployment_id '{deployment}' is not a deployment number in decimal")
    })?;
    let rpc_address = rpc_url(&rpc_address)?;
    let worker_dir = worker_dir(options, store)?;
    let genesis_id = match home {
        Some(_) => None,
        None => genesis_id(options)?,
    };
    Ok(defra_node::VeraConfig {
        rpc_address,
        consensus_key,
        genesis_id,
        home,
        deployment_id,
        actor: actor(options, identity)?,
        keyring: keyring(options, &worker_dir)?,
        worker_dir,
        tuning: vera::AcpTuning::default(),
    })
}

#[cfg(feature = "vera")]
/// The home trust root the six `vera_home_` fields give, if any of them is
/// set: all six must be set, and each is read in hex where it is bytes.
///
/// # Safety
///
/// As for [`config`].
unsafe fn home_trust(
    options: &NodeInitOptions,
) -> Result<Option<vera::vera_rs::HomeTrust>, String> {
    let genesis = non_empty(options.vera_home_genesis);
    let epoch_length = non_empty(options.vera_home_epoch_length);
    let historical_key = non_empty(options.vera_home_historical_key);
    let activation_commitment = non_empty(options.vera_home_activation_commitment);
    let committee = non_empty(options.vera_home_committee);
    let creator = non_empty(options.vera_home_creator);
    if genesis.is_none()
        && epoch_length.is_none()
        && historical_key.is_none()
        && activation_commitment.is_none()
        && committee.is_none()
        && creator.is_none()
    {
        return Ok(None);
    }
    let get = |name: &str, value: Option<String>| {
        value
            .map(|value| value.trim().to_owned())
            .ok_or_else(|| format!("{name} is required when any vera_home_ option is set"))
    };
    let genesis = fixed_hex_32(&get("vera_home_genesis", genesis)?, "vera_home_genesis")?;
    let epoch_length = get("vera_home_epoch_length", epoch_length)?;
    let epoch_length = epoch_length
        .parse::<u64>()
        .ok()
        .and_then(std::num::NonZeroU64::new)
        .ok_or_else(|| {
            format!("vera_home_epoch_length '{epoch_length}' is not a positive number in decimal")
        })?;
    let historical_key_text = get("vera_home_historical_key", historical_key)?;
    let historical_key = home_hex(&historical_key_text, "vera_home_historical_key")?;
    vera::vera_rs::decode_consensus_key(&historical_key_text).map_err(|error| match error {
        vera::ProviderError::ConsensusKey(cause) => {
            format!("vera_home_historical_key: {cause}")
        }
        other => format!("vera_home_historical_key: {other}"),
    })?;
    let activation_commitment = fixed_hex_32(
        &get("vera_home_activation_commitment", activation_commitment)?,
        "vera_home_activation_commitment",
    )?;
    let committee = home_hex(
        &get("vera_home_committee", committee)?,
        "vera_home_committee",
    )?;
    let creator = fixed_hex_32(&get("vera_home_creator", creator)?, "vera_home_creator")?;
    Ok(Some(vera::vera_rs::HomeTrust {
        genesis,
        epoch_length,
        historical_key,
        activation_commitment,
        committee,
        creator,
    }))
}

#[cfg(feature = "vera")]
/// The bytes a hex field spells, with or without `0x`; the error names the
/// field.
fn home_hex(value: &str, name: &str) -> Result<Vec<u8>, String> {
    hex::decode(value.strip_prefix("0x").unwrap_or(value))
        .map_err(|error| format!("{name}: {error}"))
}

#[cfg(feature = "vera")]
/// The 32 bytes a hex field spells, or an error naming the field and length.
fn fixed_hex_32(value: &str, name: &str) -> Result<[u8; 32], String> {
    let bytes = home_hex(value, name)?;
    let len = bytes.len();
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| format!("{name}: {len} bytes, not 32"))
}

#[cfg(feature = "vera")]
/// The 32-byte genesis identifier `vera_genesis_id` names in hex, if any.
///
/// # Safety
///
/// As for [`config`].
unsafe fn genesis_id(options: &NodeInitOptions) -> Result<Option<[u8; 32]>, String> {
    let Some(configured) = non_empty(options.vera_genesis_id) else {
        return Ok(None);
    };
    let configured = configured.trim();
    let bytes = hex::decode(configured.strip_prefix("0x").unwrap_or(configured))
        .map_err(|error| format!("vera_genesis_id: {error}"))?;
    let id = <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| format!("vera_genesis_id: {} bytes, not 32", bytes.len()))?;
    Ok(Some(id))
}

#[cfg(feature = "vera")]
/// The key that owns the node's Vera policies: `vera_signer_key`, or else the
/// node identity's secp256k1 key.
///
/// # Safety
///
/// As for [`config`].
unsafe fn actor(
    options: &NodeInitOptions,
    identity: Option<&IdentityState>,
) -> Result<defra_node::VeraActor, String> {
    if !options.vera_signer_key.is_null() && options.vera_signer_key_len <= 0 {
        return Err(format!(
            "vera_signer_key must be a 32-byte secp256k1 private key, got {} bytes",
            options.vera_signer_key_len
        ));
    }
    if let Some(key) = key_bytes(
        options.vera_signer_key,
        options.vera_signer_key_len,
        "vera_signer_key",
    )? {
        if key.len() != 32 {
            return Err(format!(
                "vera_signer_key must be a 32-byte secp256k1 private key, got {} bytes",
                key.len()
            ));
        }
        vera::vera_rs::Secp256k1Signer::from_slice(&key)
            .map_err(|error| format!("vera_signer_key is not a secp256k1 private key: {error}"))?;
        return Ok(defra_node::VeraActor::Secp256k1Key(key));
    }
    let Some(identity) = identity else {
        return Err(
            "document_acp_type \"vera\" needs vera_signer_key or a secp256k1 \
                    identity_ptr to own the node's Vera policies"
                .to_string(),
        );
    };
    match (&identity.key_type, &identity.private_key) {
        (Some(SigningKeyType::Secp256k1), Some(key)) => {
            Ok(defra_node::VeraActor::Secp256k1Key(key.clone()))
        }
        (Some(SigningKeyType::Secp256k1), None) => Err(
            "document_acp_type \"vera\" needs the identity's secp256k1 private key, which \
             the host keeps; pass it as vera_signer_key"
                .to_string(),
        ),
        (Some(other), _) => Err(format!(
            "document_acp_type \"vera\" requires a secp256k1 identity or vera_signer_key; \
             the identity's key is {other}"
        )),
        (None, _) => Err(
            "document_acp_type \"vera\" cannot sign with a bearer token identity; pass \
             vera_signer_key"
                .to_string(),
        ),
    }
}

#[cfg(feature = "vera")]
/// `address` with its scheme in lowercase, once it is a URL the Vera client
/// reaches: http or https, the schemes it derives its websocket URL from,
/// written as `<scheme>://`. The address is stored as written, so it may hold
/// nothing the URL parser skips: a space or a control character.
fn rpc_url(address: &str) -> Result<String, String> {
    let address = address.trim();
    if address.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(
            "vera_rpc_address: the address holds a space or a control character".to_string(),
        );
    }
    let url = url::Url::parse(address).map_err(|error| format!("vera_rpc_address: {error}"))?;
    let scheme = url.scheme();
    if !matches!(scheme, "http" | "https") {
        return Err(format!(
            "vera_rpc_address: the scheme is {scheme}, not http or https"
        ));
    }
    let prefix = format!("{scheme}://");
    match address.get(..prefix.len()) {
        Some(written) if written.eq_ignore_ascii_case(&prefix) => {
            Ok(format!("{prefix}{}", &address[prefix.len()..]))
        }
        _ => Err(format!(
            "vera_rpc_address: the address must start with {prefix}"
        )),
    }
}

#[cfg(feature = "vera")]
/// Where the worker journals its submissions: `vera_worker_dir`, or the
/// store's `vera-worker` directory.
///
/// # Safety
///
/// As for [`config`].
unsafe fn worker_dir(options: &NodeInitOptions, store: &StoreLocation) -> Result<PathBuf, String> {
    let directory = match (non_empty(options.vera_worker_dir), store) {
        (Some(directory), _) => PathBuf::from(directory),
        (None, StoreLocation::Path(path)) => PathBuf::from(path).join(WORKER_DIR),
        (None, StoreLocation::Memory) => {
            return Err(
                "vera_worker_dir is required for a node whose store is in memory: the Vera \
                 worker's journal must survive restarts"
                    .to_string(),
            )
        }
    };
    check_worker_dir(&directory)?;
    Ok(directory)
}

#[cfg(feature = "vera")]
/// Refuses a worker directory the worker could not create: the directory, or
/// the nearest of its parents that exists, is not a directory. A directory
/// that does not exist yet is valid, and none is created here.
fn check_worker_dir(directory: &Path) -> Result<(), String> {
    for path in directory.ancestors() {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Ok(_) => {
                return Err(format!(
                    "vera_worker_dir: {} is not a directory",
                    path.display()
                ))
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(error) => return Err(format!("vera_worker_dir: {}: {error}", directory.display())),
        }
    }
    Ok(())
}

#[cfg(feature = "vera")]
/// The keyring the worker keeps its signing key in: the host's, or a file
/// keyring in the worker directory unlocked by `DEFRA_KEYRING_SECRET`.
fn keyring(
    options: &NodeInitOptions,
    worker_dir: &std::path::Path,
) -> Result<Arc<dyn keyring::Keyring>, String> {
    if let Some(host) = crate::peer_keyring::host_keyring(options)? {
        return Ok(host);
    }
    let directory = worker_dir.join("keys");
    match keyring::load_secret_from_env() {
        Ok(secret) => Ok(Arc::new(super::vera_keyring::DeferredFileKeyring::new(
            directory, secret,
        ))),
        Err(keyring::Error::SecretNotSet) => Err(format!(
            "the Vera worker keeps its signing key in a keyring: set peer_keyring_get and \
             peer_keyring_set, or {} to unlock a file keyring at {}",
            keyring::KEYRING_SECRET_ENV,
            directory.display()
        )),
        Err(error) => Err(format!("the Vera worker's keyring: {error}")),
    }
}
