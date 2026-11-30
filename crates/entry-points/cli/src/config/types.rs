//! Configuration type enums

use serde::{Deserialize, Serialize};

use crate::error::Error;

/// Log level options
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Error,
    Fatal,
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogLevel::Debug => write!(f, "debug"),
            LogLevel::Info => write!(f, "info"),
            LogLevel::Error => write!(f, "error"),
            LogLevel::Fatal => write!(f, "fatal"),
        }
    }
}

impl std::str::FromStr for LogLevel {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "debug" => Ok(LogLevel::Debug),
            "info" => Ok(LogLevel::Info),
            "error" => Ok(LogLevel::Error),
            "fatal" => Ok(LogLevel::Fatal),
            _ => Err(Error::InvalidLogLevel(s.to_string())),
        }
    }
}

/// Log format options
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

impl std::fmt::Display for LogFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogFormat::Text => write!(f, "text"),
            LogFormat::Json => write!(f, "json"),
        }
    }
}

impl std::str::FromStr for LogFormat {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "text" => Ok(LogFormat::Text),
            "json" => Ok(LogFormat::Json),
            _ => Err(Error::InvalidLogFormat(s.to_string())),
        }
    }
}

/// Log output options
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum LogOutput {
    #[default]
    Stderr,
    Stdout,
}

impl std::fmt::Display for LogOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogOutput::Stderr => write!(f, "stderr"),
            LogOutput::Stdout => write!(f, "stdout"),
        }
    }
}

impl std::str::FromStr for LogOutput {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "stderr" => Ok(LogOutput::Stderr),
            "stdout" => Ok(LogOutput::Stdout),
            _ => Err(Error::InvalidLogOutput(s.to_string())),
        }
    }
}

/// Keyring backend options
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum KeyringBackend {
    #[default]
    File,
    System,
    SystemdCreds,
}

impl std::fmt::Display for KeyringBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyringBackend::File => write!(f, "file"),
            KeyringBackend::System => write!(f, "system"),
            KeyringBackend::SystemdCreds => write!(f, "systemd-creds"),
        }
    }
}

impl std::str::FromStr for KeyringBackend {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "file" => Ok(KeyringBackend::File),
            "system" => Ok(KeyringBackend::System),
            "systemd-creds" => Ok(KeyringBackend::SystemdCreds),
            _ => Err(Error::InvalidKeyringBackend(s.to_string())),
        }
    }
}

/// Datastore backend options
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", try_from = "String")]
#[non_exhaustive]
pub enum DatastoreType {
    /// A regolith database on disk.
    ///
    /// `badger` names the same thing. Not compatibility with a backend this
    /// tree ever had, which is gone: it is what Go calls its persistent store,
    /// and the cross-runtime tests hand one `--store` string to both binaries.
    /// Accepting it here is cheaper than teaching the harness to pick a name
    /// per runtime, and it is the only foreign name accepted.
    #[default]
    Regolith,
    /// A regolith database kept in memory, which nothing outlives.
    Memory,
}

/// Store sizing profile options.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum StoreProfile {
    #[default]
    Server,
    Embedded,
    Wasm,
}

impl std::fmt::Display for StoreProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreProfile::Server => write!(f, "server"),
            StoreProfile::Embedded => write!(f, "embedded"),
            StoreProfile::Wasm => write!(f, "wasm"),
        }
    }
}

impl std::str::FromStr for StoreProfile {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "server" => Ok(StoreProfile::Server),
            "embedded" => Ok(StoreProfile::Embedded),
            "wasm" => Ok(StoreProfile::Wasm),
            _ => Err(Error::InvalidConfig(format!(
                "invalid store profile '{s}': expected 'server', 'embedded', or 'wasm'"
            ))),
        }
    }
}

impl From<StoreProfile> for storage::StoreProfile {
    fn from(profile: StoreProfile) -> Self {
        match profile {
            StoreProfile::Server => storage::StoreProfile::Server,
            StoreProfile::Embedded => storage::StoreProfile::Embedded,
            StoreProfile::Wasm => storage::StoreProfile::Wasm,
        }
    }
}

/// P2P transport backend options.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum TransportType {
    #[default]
    Libp2p,
    Iroh,
    /// Needs a binary built with the `pinc` feature.
    Pinc,
}

impl std::fmt::Display for TransportType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportType::Libp2p => write!(f, "libp2p"),
            TransportType::Iroh => write!(f, "iroh"),
            TransportType::Pinc => write!(f, "pinc"),
        }
    }
}

impl std::str::FromStr for TransportType {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "libp2p" => Ok(TransportType::Libp2p),
            "iroh" => Ok(TransportType::Iroh),
            "pinc" => Ok(TransportType::Pinc),
            _ => Err(Error::InvalidTransport(s.to_string())),
        }
    }
}

/// Document ACP (Access Control Policy) type options.
///
/// - `None`: No document-level access control (default)
/// - `Local`: Local Zanzibar-based ACP
/// - `Vera`: Vera ACP
/// - `VeraEmbedded`: Native Vera ACP from a Vera node this process runs
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum AcpDocumentType {
    #[default]
    None,
    Local,
    #[cfg(feature = "vera")]
    Vera,
    #[cfg(feature = "embedded-vera")]
    #[serde(rename = "vera-embedded")]
    VeraEmbedded,
}

impl AcpDocumentType {
    /// Whether document ACP is decided by vera.rs, by a node reached over
    /// the network or by one this process runs.
    pub fn is_vera(self) -> bool {
        match self {
            #[cfg(feature = "vera")]
            AcpDocumentType::Vera => true,
            #[cfg(feature = "embedded-vera")]
            AcpDocumentType::VeraEmbedded => true,
            _ => false,
        }
    }
}

impl std::fmt::Display for AcpDocumentType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AcpDocumentType::None => write!(f, "none"),
            AcpDocumentType::Local => write!(f, "local"),
            #[cfg(feature = "vera")]
            AcpDocumentType::Vera => write!(f, "vera"),
            #[cfg(feature = "embedded-vera")]
            AcpDocumentType::VeraEmbedded => write!(f, "vera-embedded"),
        }
    }
}

impl std::str::FromStr for AcpDocumentType {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().replace('-', "").as_str() {
            "none" | "" => Ok(AcpDocumentType::None),
            "local" => Ok(AcpDocumentType::Local),
            #[cfg(feature = "vera")]
            "vera" => Ok(AcpDocumentType::Vera),
            #[cfg(feature = "embedded-vera")]
            "veraembedded" => Ok(AcpDocumentType::VeraEmbedded),
            _ => Err(Error::InvalidAcpType(s.to_string())),
        }
    }
}

impl std::fmt::Display for DatastoreType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DatastoreType::Regolith => write!(f, "regolith"),
            DatastoreType::Memory => write!(f, "memory"),
        }
    }
}

impl std::str::FromStr for DatastoreType {
    type Err = Error;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match defra_core::parse_store_backend(s) {
            Some(defra_core::StoreBackend::Regolith) => Ok(DatastoreType::Regolith),
            Some(defra_core::StoreBackend::Memory) => Ok(DatastoreType::Memory),
            None => Err(Error::InvalidDatastore(s.to_string())),
        }
    }
}

impl TryFrom<String> for DatastoreType {
    type Error = Error;

    fn try_from(s: String) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }
}
