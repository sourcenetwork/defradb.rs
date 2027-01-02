//! Client commands for interacting with a running DefraDB node

mod acp;
mod action;
mod backup;
mod block;
mod collection;
mod document;
mod dump;
mod encrypted_index;
pub mod http_client;
pub mod index;
mod index_fields;
mod lens;
mod node_identity;
mod p2p;
mod purge;
mod query;
mod storage;
mod tx;
mod validation;
mod vera_delegation;
pub mod view;

use std::path::PathBuf;

use clap::{Args, Subcommand};

pub use acp::AcpArgs;
pub use action::ActionArgs;
pub use backup::BackupArgs;
pub use block::BlockArgs;
pub use collection::CollectionArgs;
pub use document::DocumentArgs;
pub use dump::DumpArgs;
pub use encrypted_index::EncryptedIndexArgs;
pub use index::IndexArgs;
pub use lens::LensArgs;
pub use node_identity::NodeIdentityArgs;
pub use p2p::P2pArgs;
pub use purge::PurgeArgs;
pub use query::QueryArgs;
pub use storage::StorageArgs;
pub use tx::TxArgs;
pub use view::ViewArgs;

use crate::config::Config;
use crate::error::{Error, Result};

pub use validation::{escape_graphql_string, validate_identifier};

/// Client context passed to all subcommands
#[derive(Debug, Clone)]
pub struct ClientContext {
    /// Server URL
    pub url: String,
    /// Authentication token (generated from identity)
    pub auth_token: Option<String>,
    /// Raw identity private key bytes, when provided by the caller.
    pub identity_key_bytes: Option<Vec<u8>>,
    /// The configured remote ACP account, carried for commands that mint a
    /// controller token after the shared client-token setup has run.
    pub authorized_account: Option<String>,
    /// Transaction ID
    pub tx_id: Option<String>,
    /// Verbose mode
    pub verbose: bool,
    /// The network runtime requests run on
    pub edge: edge::Edge,
}

/// Helper to get data from either inline argument or file
pub fn get_data_from_args(data: &Option<String>, file: &Option<PathBuf>) -> Result<String> {
    if let Some(ref data) = data {
        return Ok(data.clone());
    }

    if let Some(ref path) = file {
        return std::fs::read_to_string(path).map_err(|e| Error::ReadFile {
            path: path.clone(),
            source: e,
        });
    }

    Err(Error::MissingInput(
        "either data or --file must be provided".to_string(),
    ))
}

/// Only definition JSON positionals accept stdin; a dash in a file option is a path.
fn definition_input(data: &Option<String>, file: &Option<PathBuf>) -> Result<String> {
    if data.as_deref() == Some("-") {
        return Ok(std::io::read_to_string(std::io::stdin().lock())?);
    }
    get_data_from_args(data, file)
}

/// Interact with a DefraDB node
#[derive(Args, Debug)]
pub struct ClientArgs {
    /// Private key used to authenticate with ACP: hex, its type read by its
    /// length (32 bytes secp256k1, 64 ed25519), or `<type>:<hex>` for any type
    #[arg(long, short = 'i', global = true)]
    pub identity: Option<String>,

    /// Load identity from keyring by name (alternative to --identity)
    #[arg(long, global = true)]
    pub identity_name: Option<String>,

    /// Transaction ID to execute commands within
    #[arg(long, global = true)]
    pub tx: Option<u64>,

    /// Enable verbose output (show HTTP requests/responses)
    #[arg(long, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: ClientCommand,
}

/// Client subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum ClientCommand {
    /// Inspect long-running database actions
    Action(ActionArgs),
    /// Interact with Access Control Policies
    Acp(AcpArgs),
    /// Manage database backups
    Backup(BackupArgs),
    /// Interact with blocks
    Block(BlockArgs),
    /// Interact with collections
    Collection(CollectionArgs),
    /// Interact with documents
    Document(DocumentArgs),
    /// Dump the database contents
    Dump(DumpArgs),
    /// Manage encrypted indexes
    EncryptedIndex(EncryptedIndexArgs),
    /// Manage database indexes
    Index(IndexArgs),
    /// Manage lens schema migrations
    Lens(LensArgs),
    /// Get the node's identity
    NodeIdentity(NodeIdentityArgs),
    /// Manage P2P network
    P2p(P2pArgs),
    /// Purge all database data
    Purge(PurgeArgs),
    /// Execute a GraphQL query
    Query(QueryArgs),
    /// Inspect the running node's storage
    Storage(StorageArgs),
    /// Manage transactions
    Tx(TxArgs),
    /// Manage views
    View(ViewArgs),
}

impl ClientArgs {
    /// Execute the client command, its requests on `edge`
    pub async fn execute(
        &self,
        config: Config,
        url_override: Option<String>,
        edge: edge::Edge,
    ) -> Result<()> {
        let endpoint = http_client::client_endpoint(
            &get_url(&config, url_override),
            self.identity.is_some() || self.identity_name.is_some(),
        )?;
        let url = endpoint.as_str().trim_end_matches('/').to_owned();

        let yubikey_name = self.identity_name.as_deref().filter(|_| {
            self.identity.is_none()
                && config.keyring.backend == crate::config::KeyringBackend::YubiKey
        });
        let identity_key_bytes = if yubikey_name.is_some() {
            None
        } else if let Some(ref identity_hex) = self.identity {
            Some(decode_identity_hex(identity_hex)?)
        } else if let Some(ref name) = self.identity_name {
            Some(load_identity_bytes_from_keyring(&config, name)?)
        } else {
            None
        };
        let authorized_account =
            (!config.acp.remote_address.is_empty()).then(|| config.acp.remote_address.clone());

        if yubikey_name.is_some()
            && matches!(&self.command, ClientCommand::P2p(args) if args.requires_inline_identity())
        {
            return Err(Error::MissingInput(
                "YubiKey identities cannot mint local P2P actor capabilities; pass --identity with a private key for this command".into(),
            ));
        }

        let auth_token = if let Some(name) = yubikey_name {
            let name = name.to_owned();
            let audience = url.clone();
            let account = authorized_account.clone();
            let token = edge
                .spawn_blocking(move || {
                    super::yubikey::auth_token(
                        super::open_keyring(&config)?,
                        &name,
                        &audience,
                        account.as_deref(),
                        AUTH_TOKEN_LIFETIME,
                    )
                })
                .await
                .map_err(|error| Error::Keyring(error.to_string()))??;
            Some(token)
        } else if let Some(ref key_bytes) = identity_key_bytes {
            let identity_name = self.identity_name.as_deref().unwrap_or("inline identity");
            match vera_delegation::for_node(&url, identity_name, key_bytes, &edge).await? {
                Some(delegation) => Some(delegation),
                None => Some(generate_auth_token_from_key_bytes(
                    identity_name,
                    key_bytes,
                    &url,
                    authorized_account.as_deref(),
                )?),
            }
        } else {
            None
        };

        let ctx = ClientContext {
            url,
            auth_token,
            identity_key_bytes,
            authorized_account,
            tx_id: self.tx.map(|id| id.to_string()),
            verbose: self.verbose,
            edge,
        };

        match &self.command {
            ClientCommand::Action(args) => args.execute(&ctx).await,
            ClientCommand::Acp(args) => args.execute(&ctx).await,
            ClientCommand::Backup(args) => args.execute(&ctx).await,
            ClientCommand::Block(args) => args.execute(&ctx).await,
            ClientCommand::Collection(args) => args.execute(&ctx).await,
            ClientCommand::Document(args) => args.execute(&ctx).await,
            ClientCommand::Dump(args) => args.execute(&ctx).await,
            ClientCommand::EncryptedIndex(args) => args.execute(&ctx).await,
            ClientCommand::Index(args) => args.execute(&ctx).await,
            ClientCommand::Lens(args) => args.execute(&ctx).await,
            ClientCommand::NodeIdentity(args) => args.execute(&ctx).await,
            ClientCommand::P2p(args) => args.execute(&ctx).await,
            ClientCommand::Purge(args) => args.execute(&ctx).await,
            ClientCommand::Query(args) => args.execute(&ctx).await,
            ClientCommand::Storage(args) => args.execute(&ctx).await,
            ClientCommand::Tx(args) => args.execute(&ctx).await,
            ClientCommand::View(args) => args.execute(&ctx).await,
        }
    }
}

/// Generate a JWT auth token from a private key as `--identity` gives it:
/// `<type>:<hex>`, or hex of a bare key (typed by its length) or of a typed
/// key as `keyring get` prints it.
pub fn generate_auth_token(identity_hex: &str, audience: &str) -> Result<String> {
    let key_bytes = decode_identity_hex(identity_hex)?;
    generate_auth_token_from_key_bytes("inline identity", &key_bytes, audience, None)
}

fn load_identity_bytes_from_keyring(config: &Config, name: &str) -> Result<Vec<u8>> {
    let keyring = super::open_keyring(config)?;

    keyring
        .get_private_key(name)
        .map(|bytes| bytes.to_vec())
        .map_err(|e| Error::Keyring(e.to_string()))
}

fn decode_identity_hex(identity_hex: &str) -> Result<Vec<u8>> {
    crate::commands::stored_identity::from_hex(identity_hex)
}

pub(crate) const AUTH_TOKEN_LIFETIME: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// The identity `key_bytes` holds, typed as the keyring keeps it or bare as
/// `--identity` gives it ([`stored_identity`](crate::commands::stored_identity)).
pub(crate) fn raw_identity_from_key_bytes(
    name: &str,
    key_bytes: &[u8],
) -> Result<identity::RawIdentity> {
    let (key_type, key) = crate::commands::stored_identity::decode(name, key_bytes)?;
    identity::RawIdentity::from_identity_key_type(key_type, key)
        .map_err(|e| Error::InvalidIdentity(format!("invalid key '{}': {}", name, e)))
}

pub(crate) fn generate_auth_token_from_key_bytes(
    name: &str,
    key_bytes: &[u8],
    audience: &str,
    authorized_account: Option<&str>,
) -> Result<String> {
    mint_auth_token(
        name,
        key_bytes,
        audience,
        authorized_account,
        AUTH_TOKEN_LIFETIME,
    )
}

/// A bearer token signed by a keyring-held signer, which signs without
/// exporting a private key (a YubiKey's PIV slot).
#[cfg(feature = "yubikey")]
pub(super) fn generate_auth_token_from_identity_with_lifetime<I>(
    identity: &I,
    audience: &str,
    authorized_account: Option<&str>,
    lifetime: std::time::Duration,
) -> Result<String>
where
    I: identity::SigningIdentity,
{
    let audience = defra_http::audience_for_url(audience)
        .ok_or_else(|| Error::InvalidUrl(audience.to_owned(), "it names no host".to_owned()))?;
    // A CLI caller's key is not registered on the target node.
    let token_bytes = identity::new_token_with_format(
        identity,
        lifetime,
        Some(audience),
        authorized_account.map(str::to_string),
        identity::TokenFormat::FullKey,
    )
    .map_err(|e| Error::InvalidIdentity(format!("failed to generate token: {}", e)))?;

    String::from_utf8(token_bytes)
        .map_err(|e| Error::InvalidIdentity(format!("token is not valid UTF-8: {}", e)))
}

/// A bearer token the key `key_bytes` signs for the node at `audience` (a
/// URL or a bare host:port), valid for `lifetime` from now. The token names
/// the host and port the node checks it against.
pub(crate) fn mint_auth_token(
    name: &str,
    key_bytes: &[u8],
    audience: &str,
    authorized_account: Option<&str>,
    lifetime: std::time::Duration,
) -> Result<String> {
    let identity = raw_identity_from_key_bytes(name, key_bytes)?;
    let audience = defra_http::audience_for_url(audience)
        .ok_or_else(|| Error::InvalidUrl(audience.to_owned(), "it names no host".to_owned()))?;
    // A CLI caller's key is not registered on the target node.
    let token_bytes = identity::new_token_with_format(
        &identity,
        lifetime,
        Some(audience),
        authorized_account.map(str::to_string),
        identity::TokenFormat::FullKey,
    )
    .map_err(|e| Error::InvalidIdentity(format!("failed to generate token: {e}")))?;

    String::from_utf8(token_bytes)
        .map_err(|e| Error::InvalidIdentity(format!("token is not valid UTF-8: {e}")))
}

/// Get the URL to connect to, prioritizing command-line override.
///
/// Uses HTTPS if TLS is configured (both pubkey_path and privkey_path are set).
pub fn get_url(config: &Config, url_override: Option<String>) -> String {
    let endpoint = url_override.unwrap_or_else(|| config.api.address.clone());
    if endpoint.contains("://") || has_url_scheme(&endpoint) {
        // `http://` and `http:///` name no host: refuse them as they were typed.
        let trimmed = endpoint.trim_end_matches('/');
        return if trimmed.ends_with(':') {
            endpoint
        } else {
            trimmed.to_string()
        };
    }
    let endpoint = endpoint.trim_end_matches('/');

    let scheme = if config.api.tls_enabled() {
        "https"
    } else {
        "http"
    };
    format!("{}://{}", scheme, endpoint)
}

fn has_url_scheme(endpoint: &str) -> bool {
    let Some((scheme, rest)) = endpoint.split_once(':') else {
        return false;
    };
    let mut bytes = scheme.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return false;
    }
    // A numeric port belongs to a bare host, not a URL scheme.
    let port = rest.split(['/', '?', '#']).next().unwrap_or_default();
    port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit())
}
