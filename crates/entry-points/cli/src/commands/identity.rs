//! Identity command implementation

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use clap::{Args, Subcommand};

use crate::config::Config;
use crate::error::{Error, Result};

/// Manage identities
#[derive(Args, Debug)]
pub struct IdentityArgs {
    #[command(subcommand)]
    pub command: IdentityCommand,
}

/// Identity subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum IdentityCommand {
    /// Generate a new identity
    New(IdentityNewArgs),
    /// Export a named identity as JWK or a YubiKey public identity
    Export(IdentityExportArgs),
    /// Import a JWK identity into the keyring
    Import(IdentityImportArgs),
    /// Delete a named identity from the keyring
    Delete(IdentityDeleteArgs),
    /// Print a bearer token signed by an identity, for a client that sends
    /// one itself, such as psql's password
    Token(IdentityTokenArgs),
}

/// Arguments for identity new command
#[derive(Args, Debug)]
pub struct IdentityNewArgs {
    /// Key type to generate (secp256k1, ed25519, secp256r1, mldsa65, or ed25519-mldsa65).
    /// File, system, and systemd-creds default to secp256k1; YubiKey accepts only secp256r1.
    #[arg(long = "type")]
    pub key_type: Option<String>,

    /// Store the key in the keyring under this name (outputs only DID)
    #[arg(long)]
    pub name: Option<String>,

    /// Also output the private key as JWK (only meaningful with --name)
    #[arg(long = "output-key")]
    pub output_key: bool,

    /// Output format: json (default, Go-compatible) or text (Rust extension)
    #[arg(long, default_value = "json")]
    pub output: String,
}

/// Arguments for identity export command
#[derive(Args, Debug)]
pub struct IdentityExportArgs {
    /// Name of the key in the keyring
    #[arg(long)]
    pub name: String,

    /// Output format: text or json
    #[arg(long, default_value = "text")]
    pub output: String,
}

/// Arguments for identity import command
#[derive(Args, Debug)]
pub struct IdentityImportArgs {
    /// Name to store the key under in the keyring
    #[arg(long)]
    pub name: String,

    /// Read JWK from stdin
    #[arg(long)]
    pub stdin: bool,

    /// Read JWK from a file
    #[arg(long)]
    pub file: Option<String>,

    /// Output format: text or json
    #[arg(long, default_value = "text")]
    pub output: String,
}

/// Arguments for identity delete command
#[derive(Args, Debug)]
pub struct IdentityDeleteArgs {
    /// Name of the key to delete from the keyring
    #[arg(long)]
    pub name: String,

    /// Output format: text or json
    #[arg(long, default_value = "text")]
    pub output: String,
}

/// Lifetimes above this are allowed but warned about: whoever holds the
/// token acts as its identity until it expires.
const LONG_TOKEN_LIFETIME: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Arguments for identity token command
#[derive(Args, Debug)]
pub struct IdentityTokenArgs {
    /// The node the token is for, as its clients reach it: host:port, or a
    /// URL. A Postgres-wire server's audience is its listen address.
    #[arg(long)]
    pub audience: String,

    /// Name of the signing key in the keyring
    #[arg(
        long,
        conflicts_with = "identity",
        required_unless_present = "identity"
    )]
    pub name: Option<String>,

    /// Private key to sign with: hex, its type read by its length (32 bytes
    /// secp256k1, 64 ed25519), or `<type>:<hex>` for any type
    /// (`secp256r1:<hex>`)
    #[arg(long)]
    pub identity: Option<String>,

    /// How long the token stays valid: seconds, or a number with s, m, h or
    /// d (15m, 12h, 30d). A session or request using it ends when it expires.
    #[arg(long, default_value = "15m", value_parser = parse_token_lifetime)]
    pub token_lifetime: std::time::Duration,
}

impl IdentityArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        match &self.command {
            IdentityCommand::New(args) => args.execute(config),
            IdentityCommand::Export(args) => args.execute(config),
            IdentityCommand::Import(args) => args.execute(config),
            IdentityCommand::Delete(args) => args.execute(config),
            IdentityCommand::Token(args) => args.execute(config),
        }
    }
}

impl IdentityNewArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        use identity::{Identity, RawIdentity};

        if config.keyring.backend == crate::config::KeyringBackend::YubiKey {
            return super::yubikey::generate(&config, self);
        }
        let key_type = self.key_type.as_deref().unwrap_or("secp256k1");
        let identity = match key_type.to_lowercase().as_str() {
            "secp256k1" => {
                let private_key = crypto::generate_secp256k1().map_err(|e| {
                    Error::Keyring(format!("failed to generate secp256k1 key: {}", e))
                })?;
                RawIdentity::from_secp256k1(private_key)?
            }
            "ed25519" => {
                let private_key = crypto::generate_ed25519().map_err(|e| {
                    Error::Keyring(format!("failed to generate ed25519 key: {}", e))
                })?;
                RawIdentity::from_ed25519(private_key)?
            }
            "secp256r1" | "p256" | "p-256" => {
                let private_key = crypto::generate_secp256r1().map_err(|e| {
                    Error::Keyring(format!("failed to generate secp256r1 key: {}", e))
                })?;
                RawIdentity::from_secp256r1(private_key)?
            }
            "mldsa65" => {
                let key = crypto::generate_key(crypto::KeyType::MlDsa65)?;
                RawIdentity::from_bytes(crypto::KeyType::MlDsa65, key.raw())?
            }
            "ed25519-mldsa65" => {
                let key = crypto::generate_key(crypto::KeyType::Ed25519MlDsa65)?;
                RawIdentity::from_bytes(crypto::KeyType::Ed25519MlDsa65, key.raw())?
            }
            _ => {
                return Err(Error::InvalidIdentity(format!(
                    "unknown key type: '{}'. Valid types: secp256k1, ed25519, secp256r1, mldsa65, ed25519-mldsa65",
                    key_type
                )));
            }
        };

        let did = identity.did()?;
        let raw_bytes = zeroize::Zeroizing::new(identity.private_key_bytes());

        if let Some(ref name) = self.name {
            let keyring = super::open_keyring(&config)?;
            keyring
                .set(name, &super::stored_identity::encode(&identity))
                .map_err(|e| Error::Keyring(e.to_string()))?;

            if self.output_key {
                let jwk = build_jwk(identity.identity_key_type(), &raw_bytes)?;
                print_jwk(&jwk, &self.output);
            } else {
                match self.output.to_lowercase().as_str() {
                    "json" => {
                        let output = serde_json::json!({
                            "did": did.to_string(),
                            "name": name,
                        });
                        println!("{}", serde_json::to_string_pretty(&output)?);
                    }
                    _ => {
                        println!("DID: {}", did);
                    }
                }
            }
        } else {
            let mut private_key = hex::encode(&raw_bytes);
            match identity.key_type() {
                crypto::KeyType::MlDsa65 => private_key.insert_str(0, keyring::ML_DSA_SEED_PREFIX),
                crypto::KeyType::Ed25519MlDsa65 => {
                    private_key.insert_str(0, keyring::ED25519_ML_DSA_65_SEED_PREFIX);
                }
                _ => {}
            }
            let public_key_hex = hex::encode(identity.public_key_bytes());
            let key_type_str = identity.identity_key_type().to_string();
            match self.output.to_lowercase().as_str() {
                "text" => {
                    println!("Private key: {}", private_key);
                    println!("DID: {}", did);
                }
                _ => {
                    let output = serde_json::json!({
                        "PrivateKey": private_key,
                        "PublicKey": public_key_hex,
                        "DID": did.to_string(),
                        "KeyType": key_type_str,
                    });
                    println!("{}", serde_json::to_string_pretty(&output)?);
                }
            }
        }

        Ok(())
    }
}

impl IdentityExportArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        let keyring = open_keyring(&config)?;
        if config.keyring.backend == crate::config::KeyringBackend::YubiKey {
            return super::yubikey::export(keyring, &self.name, &self.output);
        }
        let stored = keyring
            .get(&self.name)
            .map_err(|e| Error::Keyring(e.to_string()))?;
        let (key_type, raw_bytes) = super::stored_identity::decode(&self.name, &stored)?;
        let jwk = build_jwk(key_type, raw_bytes)?;
        print_jwk(&jwk, &self.output);
        Ok(())
    }
}

impl IdentityImportArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        use identity::{Identity, RawIdentity};

        if config.keyring.backend == crate::config::KeyringBackend::YubiKey {
            return Err(Error::Keyring(
                keyring::Error::YubiKeyPrivateOperation.to_string(),
            ));
        }
        let jwk_text = if self.stdin {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| Error::Keyring(format!("failed to read stdin: {}", e)))?;
            buf
        } else if let Some(ref path) = self.file {
            std::fs::read_to_string(path).map_err(|e| Error::ReadFile {
                path: path.into(),
                source: e,
            })?
        } else {
            return Err(Error::MissingInput(
                "one of --stdin or --file is required".to_string(),
            ));
        };

        let (key_type, raw_bytes) = parse_jwk(&jwk_text)?;
        let raw_bytes = zeroize::Zeroizing::new(raw_bytes);

        // Validate the key by constructing a RawIdentity
        let identity = RawIdentity::from_identity_key_type(key_type, &raw_bytes)?;
        let did = identity.did()?;

        let keyring = open_keyring(&config)?;
        keyring
            .set(&self.name, &super::stored_identity::encode(&identity))
            .map_err(|e| Error::Keyring(e.to_string()))?;

        match self.output.to_lowercase().as_str() {
            "json" => {
                let output = serde_json::json!({
                    "did": did.to_string(),
                    "name": &self.name,
                });
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
            _ => {
                println!("DID: {}", did);
            }
        }

        Ok(())
    }
}

impl IdentityDeleteArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        let keyring = open_keyring(&config)?;
        keyring
            .delete(&self.name)
            .map_err(|e| Error::Keyring(e.to_string()))?;

        match self.output.to_lowercase().as_str() {
            "json" => {
                let output = serde_json::json!({
                    "deleted": true,
                    "name": &self.name,
                });
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
            _ => {
                println!("Deleted: {}", self.name);
            }
        }

        Ok(())
    }
}

/// Opens the keyring a token is minted from; a test supplies its own.
pub(super) trait OpenKeyring: FnOnce() -> Result<Box<dyn keyring::Keyring>> {}

impl<CallbackImplementation> OpenKeyring for CallbackImplementation where
    CallbackImplementation: FnOnce() -> Result<Box<dyn keyring::Keyring>>
{
}

impl IdentityTokenArgs {
    pub fn execute(&self, config: Config) -> Result<()> {
        if self.token_lifetime > LONG_TOKEN_LIFETIME {
            eprintln!(
                "warning: this token is valid for {} hours; anyone who holds it acts as this \
                 identity on {} until it expires",
                self.token_lifetime.as_secs() / 3600,
                self.audience
            );
        }
        let token = self.token(|| open_keyring(&config), config.keyring.backend)?;
        println!("{token}");
        Ok(())
    }

    /// Mint the token the command prints. Split from [`Self::execute`] so a
    /// test can supply its own keyring and backend.
    pub(super) fn token(
        &self,
        open_keyring: impl OpenKeyring,
        backend: crate::config::KeyringBackend,
    ) -> Result<String> {
        match self.name.as_deref() {
            Some(name) if backend == crate::config::KeyringBackend::YubiKey => {
                super::yubikey::auth_token(
                    open_keyring()?,
                    name,
                    &self.audience,
                    None,
                    self.token_lifetime,
                )
            }
            Some(name) => {
                let key = open_keyring()?
                    .get(name)
                    .map_err(|e| Error::Keyring(e.to_string()))?;
                super::client::mint_auth_token(
                    name,
                    &key,
                    &self.audience,
                    None,
                    self.token_lifetime,
                )
            }
            None => {
                let key =
                    super::stored_identity::from_hex(self.identity.as_deref().unwrap_or_default())?;
                super::client::mint_auth_token(
                    "inline identity",
                    &key,
                    &self.audience,
                    None,
                    self.token_lifetime,
                )
            }
        }
    }
}

/// Parses a token lifetime: whole seconds, or a whole number followed by
/// `s`, `m`, `h` or `d`. Zero is refused, a token must outlive its minting.
fn parse_token_lifetime(text: &str) -> std::result::Result<std::time::Duration, String> {
    let (digits, unit) = match text.char_indices().last() {
        Some((at, unit)) if unit.is_ascii_alphabetic() => (&text[..at], unit),
        _ => (text, 's'),
    };
    let scale = match unit {
        's' => 1,
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        _ => return Err(format!("unknown unit '{unit}': use s, m, h or d")),
    };
    let count: u64 = digits
        .parse()
        .map_err(|_| format!("'{text}' is not a whole number of s, m, h or d"))?;
    match count.checked_mul(scale) {
        Some(0) => Err("a token lifetime must be longer than zero".to_string()),
        Some(secs) => Ok(std::time::Duration::from_secs(secs)),
        None => Err(format!("'{text}' is too long")),
    }
}

// --- JWK helpers ---

/// Build a JWK JSON value from raw key bytes.
fn build_jwk(key_type: identity::IdentityKeyType, raw_bytes: &[u8]) -> Result<serde_json::Value> {
    use identity::{Identity, RawIdentity};

    let identity = RawIdentity::from_identity_key_type(key_type, raw_bytes)?;
    let did = identity.did()?;

    match key_type {
        identity::IdentityKeyType::MlDsa65 => Ok(serde_json::json!({
            "kty": "AKP",
            "alg": "ML-DSA-65",
            "pub": URL_SAFE_NO_PAD.encode(identity.public_key_bytes()),
            "priv": URL_SAFE_NO_PAD.encode(raw_bytes),
            "did": did.to_string(),
        })),
        identity::IdentityKeyType::Ed25519MlDsa65 => Ok(serde_json::json!({
            "kty": "AKP",
            "alg": "EdDSA-MLDSA65",
            "pub": URL_SAFE_NO_PAD.encode(identity.public_key_bytes()),
            "priv": URL_SAFE_NO_PAD.encode(raw_bytes),
            "did": did.to_string(),
        })),
        identity::IdentityKeyType::Secp256k1 => {
            let (x, y) = crypto::secp256k1_private_key_to_xy(raw_bytes).map_err(|e| {
                Error::Keyring(format!("failed to extract secp256k1 coordinates: {}", e))
            })?;
            Ok(serde_json::json!({
                "kty": "EC",
                "crv": "secp256k1",
                "d": URL_SAFE_NO_PAD.encode(raw_bytes),
                "x": URL_SAFE_NO_PAD.encode(&x),
                "y": URL_SAFE_NO_PAD.encode(&y),
                "did": did.to_string(),
            }))
        }
        identity::IdentityKeyType::Secp256r1 => {
            let (x, y) = crypto::secp256r1_private_key_to_xy(raw_bytes).map_err(|e| {
                Error::Keyring(format!("failed to extract secp256r1 coordinates: {}", e))
            })?;
            Ok(serde_json::json!({
                "kty": "EC",
                "crv": "P-256",
                "d": URL_SAFE_NO_PAD.encode(raw_bytes),
                "x": URL_SAFE_NO_PAD.encode(&x),
                "y": URL_SAFE_NO_PAD.encode(&y),
                "did": did.to_string(),
            }))
        }
        identity::IdentityKeyType::Ed25519 => {
            let seed = &raw_bytes[..32];
            let pubkey = &raw_bytes[32..64];
            Ok(serde_json::json!({
                "kty": "OKP",
                "crv": "Ed25519",
                "d": URL_SAFE_NO_PAD.encode(seed),
                "x": URL_SAFE_NO_PAD.encode(pubkey),
                "did": did.to_string(),
            }))
        }
        _ => Err(Error::InvalidIdentity(
            "unsupported key type for JWK export".to_string(),
        )),
    }
}

/// Print a JWK value to stdout. Text mode = compact, json mode = pretty.
fn print_jwk(jwk: &serde_json::Value, output_mode: &str) {
    match output_mode.to_lowercase().as_str() {
        "json" => {
            println!("{}", serde_json::to_string_pretty(jwk).unwrap());
        }
        _ => {
            println!("{}", serde_json::to_string(jwk).unwrap());
        }
    }
}

/// Parse a JWK JSON string and return (key_type, raw private key bytes).
fn parse_jwk(text: &str) -> Result<(identity::IdentityKeyType, Vec<u8>)> {
    let jwk: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|e| Error::InvalidIdentity(format!("invalid JWK JSON: {}", e)))?;

    let kty = jwk
        .get("kty")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::InvalidIdentity("JWK missing 'kty' field".to_string()))?;

    if kty == "AKP" && matches!(jwk["alg"].as_str(), Some("ML-DSA-65" | "EdDSA-MLDSA65")) {
        let key_type = match jwk["alg"].as_str() {
            Some("ML-DSA-65") => identity::IdentityKeyType::MlDsa65,
            Some("EdDSA-MLDSA65") => identity::IdentityKeyType::Ed25519MlDsa65,
            _ => unreachable!("the AKP algorithm was matched above"),
        };
        let decode = |field: &str| {
            let value = jwk[field]
                .as_str()
                .ok_or_else(|| Error::InvalidIdentity(format!("JWK missing '{field}' field")))?;
            URL_SAFE_NO_PAD.decode(value).map_err(|error| {
                Error::InvalidIdentity(format!("invalid base64url in '{field}': {error}"))
            })
        };
        let private = zeroize::Zeroizing::new(decode("priv")?);
        let key = identity::RawIdentity::from_identity_key_type(key_type, &private)?;
        if decode("pub")? != key.public_key_bytes() {
            return Err(Error::InvalidIdentity(
                "AKP JWK public key does not match its private key".into(),
            ));
        }
        return Ok((key_type, private.to_vec()));
    }

    let crv = jwk
        .get("crv")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::InvalidIdentity("JWK missing 'crv' field".to_string()))?;

    let d_b64 = jwk
        .get("d")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::InvalidIdentity("JWK missing 'd' field".to_string()))?;

    let d_bytes = URL_SAFE_NO_PAD
        .decode(d_b64)
        .map_err(|e| Error::InvalidIdentity(format!("invalid base64url in 'd': {}", e)))?;

    match (kty, crv) {
        ("EC", "secp256k1") => {
            if d_bytes.len() != 32 {
                return Err(Error::InvalidIdentity(format!(
                    "secp256k1 'd' must be 32 bytes, got {}",
                    d_bytes.len()
                )));
            }
            Ok((identity::IdentityKeyType::Secp256k1, d_bytes))
        }
        ("EC", "P-256") => {
            if d_bytes.len() != 32 {
                return Err(Error::InvalidIdentity(format!(
                    "P-256 'd' must be 32 bytes, got {}",
                    d_bytes.len()
                )));
            }
            Ok((identity::IdentityKeyType::Secp256r1, d_bytes))
        }
        ("OKP", "Ed25519") => {
            if d_bytes.len() != 32 {
                return Err(Error::InvalidIdentity(format!(
                    "Ed25519 'd' (seed) must be 32 bytes, got {}",
                    d_bytes.len()
                )));
            }
            // Reconstruct 64-byte key from 32-byte seed
            let full_key = crypto::ed25519_key_from_seed(&d_bytes).map_err(|e| {
                Error::InvalidIdentity(format!("failed to reconstruct Ed25519 key: {}", e))
            })?;
            Ok((identity::IdentityKeyType::Ed25519, full_key))
        }
        _ => Err(Error::InvalidIdentity(format!(
            "unsupported JWK curve: kty={}, crv={}",
            kty, crv
        ))),
    }
}

fn open_keyring(config: &Config) -> Result<Box<dyn keyring::Keyring>> {
    super::open_keyring(config)
}
