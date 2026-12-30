//! Configuration system for DefraDB CLI
//!
//! Configuration is loaded in the following priority order (highest to lowest):
//! 1. CLI flags
//! 2. Environment variables (prefix: DEFRA_)
//! 3. Config file (config.yaml in rootdir)
//! 4. Default values

mod go_layout;
mod removed_keys;
mod secret_file;
mod sections;
mod signing;
mod types;
mod workers;
pub(crate) mod yaml_value;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cli::{Cli, Command};
use crate::error::{Error, Result};

// Re-export types and sections for external use
pub use removed_keys::PendingNetError;
pub use sections::{
    AcpConfig, ApiConfig, DatastoreConfig, EmbeddingConfig, KeyringConfig, LogConfig, NetConfig,
};
pub use types::{AcpDocumentType, DatastoreType, LogFormat, LogLevel, LogOutput, StoreProfile};
pub use workers::WorkersConfig;
pub use yaml_value::{ConfigSerializeError, ConfigYamlError};
// KeyringBackend is available but not currently used externally
#[allow(unused_imports)]
pub use types::KeyringBackend;

/// Complete configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(skip)]
    pub rootdir: PathBuf,
    pub log: LogConfig,
    pub api: ApiConfig,
    #[serde(default)]
    pub embedding: EmbeddingConfig,
    pub datastore: DatastoreConfig,
    pub net: NetConfig,
    pub keyring: KeyringConfig,
    #[serde(default)]
    pub acp: AcpConfig,
    pub development: bool,
    pub secret_file: String,
    pub telemetry_disabled: bool,
    #[serde(default = "default_replicator_retry_intervals")]
    pub replicator_retry_intervals: Vec<u32>,
    /// The worker pool the data path runs on.
    #[serde(default)]
    pub workers: WorkersConfig,
    /// Warnings about ignored or migrated config keys, logged once logging is up.
    #[serde(skip)]
    pub ignored_keys: Vec<String>,
    /// A `net` setting the file's legacy migration could not read, kept until
    /// a start flag has had its say (`defra.cli.config.legacy_rust_net`).
    #[serde(skip)]
    pub pending_net_errors: Vec<PendingNetError>,
}

/// A `net` setting a `defradb start` flag can replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetSetting {
    /// `net.pinc_allowed_peers` (`--pinc-allowed-peers`).
    Allowlist,
    /// `net.pinc_bind_addr` (`--pinc-bind-addr`).
    BindAddr,
    /// `net.pinc_bind_port` (`--pinc-bind-port`).
    BindPort,
}

fn default_replicator_retry_intervals() -> Vec<u32> {
    vec![30, 60, 120, 240, 480, 960, 1920]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rootdir: PathBuf::new(),
            log: LogConfig::default(),
            api: ApiConfig::default(),
            embedding: EmbeddingConfig::default(),
            datastore: DatastoreConfig::default(),
            net: NetConfig::default(),
            keyring: KeyringConfig::default(),
            acp: AcpConfig::default(),
            development: false,
            secret_file: ".env".to_string(),
            telemetry_disabled: false,
            replicator_retry_intervals: default_replicator_retry_intervals(),
            workers: WorkersConfig::default(),
            ignored_keys: Vec::new(),
            pending_net_errors: Vec::new(),
        }
    }
}

/// Whether a `config.yaml` body sets `section.key`, whatever its value: the
/// loaded config cannot tell a key written as its default from one left out.
pub fn config_names(body: &str, section: &str, key: &str) -> bool {
    yaml_value::parse_yaml_value(body)
        .ok()
        .is_some_and(|file| file.get(section).and_then(|s| s.get(key)).is_some())
}

type StageConfig<'writer> = dyn FnMut(&mut fs::File) -> io::Result<()> + 'writer;

/// Only a completed write may claim the final name. Losing a race to a
/// completed config is success, but staging failures must still be reported.
fn install_defaults(root: &Path, path: &Path, write: &mut StageConfig<'_>) -> Result<()> {
    let failure = |source| Error::WriteConfig {
        path: path.to_path_buf(),
        source,
    };
    let mut staged = tempfile::NamedTempFile::new_in(root).map_err(failure)?;
    write(staged.as_file_mut()).map_err(failure)?;
    staged.as_file().sync_all().map_err(failure)?;
    match staged.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(failure(error.error)),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/default_config.rs"]
mod default_config;

impl Config {
    /// Load configuration from CLI args, environment, and config file
    pub fn load(cli: &Cli) -> Result<Self> {
        // Determine rootdir
        let rootdir = Self::resolve_rootdir(cli.rootdir.as_deref())?;

        // Load from config file if it exists, otherwise use defaults
        let config_path = rootdir.join("config.yaml");
        let mut config = if config_path.exists() {
            Self::load_from_file(&config_path)?
        } else {
            Self::default()
        };
        config.rootdir = rootdir;

        // Override with CLI flags (environment variables are handled by clap)
        // This now returns an error if any flag value is invalid
        config.apply_cli_flags(cli)?;

        // Make relative paths absolute
        config.resolve_paths();

        config.load_secret_file()?;

        // `defradb start` applies its own network flags next and checks the
        // whole config they leave (`StartArgs::apply_to_config`), so the
        // file's network settings are checked there: a flag that replaces
        // one, or `--no-p2p`, starts the node. A legacy `net` value the
        // loader could not read is checked there for the same reason.
        match cli.command {
            crate::cli::Command::Start(_) => config.validate_all_but_net()?,
            _ => config.validate()?,
        }

        Ok(config)
    }

    /// Validate the complete configuration. Store sizing is checked where a
    /// command opens the store, after `start` has applied its own flags, so a
    /// valid flag can replace an invalid value in `config.yaml`.
    pub fn validate(&self) -> Result<()> {
        self.validate_all_but_net()?;
        // A value the file's migration could not read is reported with the
        // migration's words, before the endpoint check reads the effective
        // one: a flag replaces it rather than re-describing it.
        self.check_pending_net()?;
        self.net.validate()
    }

    /// Report a `net` setting the file's legacy migration could not read.
    ///
    /// The check happens here, on the config the flags leave, so a flag for
    /// the same setting starts the node anyway
    /// (`defra.cli.config.legacy_rust_net`).
    fn check_pending_net(&self) -> Result<()> {
        // With P2P off no `net` setting is in effect, as `NetConfig::validate`
        // holds.
        if self.net.p2p_disabled {
            return Ok(());
        }
        match self.pending_net_errors.first() {
            Some(pending) => Err(Error::ParseConfig {
                path: pending.path.clone(),
                source: ConfigYamlError::Invalid(pending.message.clone()),
            }),
            None => Ok(()),
        }
    }

    /// Take `setting` from a flag, so the file's value no longer decides: a
    /// failure the loader kept for it does not fail the start.
    pub(crate) fn net_setting_replaced(&mut self, setting: NetSetting) {
        self.pending_net_errors
            .retain(|pending| pending.key != setting);
    }

    /// Validate every section but `net`.
    fn validate_all_but_net(&self) -> Result<()> {
        self.api.validate()?;
        self.acp.validate()?;
        self.retry_schedule()?;
        self.workers.validate()?;
        Ok(())
    }

    /// Runtime policy shared by head registration and persisted retry dispatch.
    pub fn retry_schedule(&self) -> Result<storage::stores::RetrySchedule> {
        storage::stores::RetrySchedule::new(
            self.replicator_retry_intervals
                .iter()
                .copied()
                .map(u64::from)
                .collect(),
        )
        .map_err(Error::InvalidRetrySchedule)
    }

    /// Anchor the root before resolving children, even on the first run
    /// when there is no directory to canonicalize.
    fn resolve_rootdir(cli_rootdir: Option<&str>) -> Result<PathBuf> {
        let root = if let Some(dir) = cli_rootdir {
            PathBuf::from(dir)
        } else if let Ok(dir) = std::env::var("DEFRA_ROOTDIR") {
            PathBuf::from(dir)
        } else {
            dirs::home_dir()
                .ok_or(Error::HomeDirectory)?
                .join(".defradb")
        };

        if root.is_absolute() {
            Ok(root)
        } else {
            Ok(std::env::current_dir()?.join(root))
        }
    }

    /// Load configuration from a YAML file
    fn load_from_file(path: &Path) -> Result<Self> {
        let contents = fs::read_to_string(path).map_err(|e| Error::ReadConfig {
            path: path.to_path_buf(),
            source: e,
        })?;

        let mut value =
            yaml_value::parse_yaml_value(&contents).map_err(|source| Error::ParseConfig {
                path: path.to_path_buf(),
                source: ConfigYamlError::from(source),
            })?;
        let mut ignored_keys = go_layout::apply(&mut value);
        let mut pending_net_errors = Vec::new();
        removed_keys::apply(&mut value, path, &mut ignored_keys, &mut pending_net_errors);
        let config: Self = value.into_typed().map_err(|source| Error::ParseConfig {
            path: path.to_path_buf(),
            source: ConfigYamlError::from(source),
        })?;
        Ok(Self {
            ignored_keys,
            pending_net_errors,
            ..config
        })
    }

    pub(crate) fn load_secret_file(&self) -> Result<()> {
        secret_file::load(Path::new(&self.secret_file))
    }

    /// Apply CLI flags to config
    ///
    /// Returns an error if any flag value fails to parse.
    pub fn apply_cli_flags(&mut self, cli: &Cli) -> Result<()> {
        // Logging
        if let Some(ref level) = cli.log_level {
            self.log.level = level.parse()?;
        }
        if let Some(ref output) = cli.log_output {
            self.log.output = output.parse()?;
        }
        if let Some(ref format) = cli.log_format {
            self.log.format = format.parse()?;
        }
        if let Some(stacktrace) = cli.log_stacktrace {
            self.log.stacktrace = stacktrace;
        }
        if let Some(source) = cli.log_source {
            self.log.source = source;
        }
        if let Some(ref overrides) = cli.log_overrides {
            self.log.overrides = overrides.clone();
        }
        if let Some(no_color) = cli.no_log_color {
            self.log.color_disabled = no_color;
        }

        // API. Client commands connect to --url, so the configured address goes unused.
        if let Some(ref url) = cli.url {
            self.api.address = match &cli.command {
                Command::Client(_) => ApiConfig::default().address,
                _ => url.clone(),
            };
        }

        // Keyring
        if let Some(ref namespace) = cli.keyring_namespace {
            self.keyring.namespace = namespace.clone();
        }
        if let Some(ref backend) = cli.keyring_backend {
            self.keyring.backend = backend.parse()?;
        }
        if let Some(ref path) = cli.keyring_path {
            self.keyring.path = path.clone();
        }
        if let Some(no_keyring) = cli.no_keyring {
            self.keyring.disabled = no_keyring;
        }

        // Other
        if let Some(ref secret_file) = cli.secret_file {
            self.secret_file = secret_file.clone();
        }
        if let Some(development) = cli.development {
            self.development = development;
        }
        if let Some(no_telemetry) = cli.no_telemetry {
            self.telemetry_disabled = no_telemetry;
        }

        // ACP
        if let Some(node_enable) = cli.acp_node_enable {
            self.acp.node_enable = node_enable;
        }
        if let Some(doc_type) = cli.acp_document_type {
            self.acp.document_type = doc_type;
        }

        if let Some(ref addr) = cli.remote_dac_address {
            self.acp.remote_address = addr.clone();
        }

        // vera.rs
        #[cfg(feature = "vera")]
        if let Some(ref addr) = cli.vera_address {
            self.acp.vera_address = addr.clone();
        }
        #[cfg(feature = "vera")]
        if let Some(seconds) = cli.vera_trust_period {
            self.acp.vera_trust_period = seconds;
        }
        #[cfg(feature = "vera")]
        if let Some(ref key) = cli.vera_consensus_key {
            self.acp.vera_consensus_key = key.clone();
        }
        #[cfg(feature = "vera")]
        if let Some(ref id) = cli.vera_genesis_id {
            self.acp.vera_genesis_id = id.clone();
        }
        #[cfg(feature = "vera")]
        if let Some(id) = cli.vera_deployment_id {
            self.acp.vera_deployment_id = Some(id);
        }
        #[cfg(feature = "embedded-vera")]
        {
            if !cli.vera_embedded_operators.is_empty() {
                self.acp.vera_embedded_operators = cli.vera_embedded_operators.clone();
            }
            if let Some(threshold) = cli.vera_embedded_threshold {
                self.acp.vera_embedded_threshold = Some(threshold);
            }
            if let Some(ref listen) = cli.vera_embedded_listen {
                self.acp.vera_embedded_listen = listen.clone();
            }
        }

        Ok(())
    }

    /// Make relative paths absolute (relative to rootdir)
    pub fn resolve_paths(&mut self) {
        let rootdir = &self.rootdir;

        // A non-UTF-8 working directory cannot go into a String. Leave the
        // child relative in that case so the getters join it losslessly.
        for path in [&mut self.datastore.path, &mut self.keyring.path] {
            if path.is_empty() || Path::new(path).is_absolute() {
                continue;
            }
            if let Ok(full) = rootdir.join(path.as_str()).into_os_string().into_string() {
                *path = full;
            }
        }

        // The hub CA a `wss://` carrier is trusted with
        if let Some(ca) = &self.net.pinc_hub_ca {
            if !ca.is_absolute() {
                self.net.pinc_hub_ca = Some(rootdir.join(ca));
            }
        }

        // API key paths
        if !self.api.pubkey_path.is_empty() && !Path::new(&self.api.pubkey_path).is_absolute() {
            self.api.pubkey_path = rootdir.join(&self.api.pubkey_path).display().to_string();
        }
        if !self.api.privkey_path.is_empty() && !Path::new(&self.api.privkey_path).is_absolute() {
            self.api.privkey_path = rootdir.join(&self.api.privkey_path).display().to_string();
        }
    }

    /// Create the config file with defaults if it doesn't exist
    pub fn create_if_missing(&self) -> Result<()> {
        // Create rootdir if it doesn't exist
        if !self.rootdir.exists() {
            fs::create_dir_all(&self.rootdir).map_err(|e| Error::CreateDirectory {
                path: self.rootdir.clone(),
                source: e,
            })?;
        }

        let config_path = self.rootdir.join("config.yaml");
        if !config_path.exists() {
            let yaml = yaml_value::serialize_yaml(&Self::default())?;
            install_defaults(&self.rootdir, &config_path, &mut |file| {
                file.write_all(yaml.as_bytes())
            })?;
        }
        Ok(())
    }

    /// Get the full data path
    pub fn data_path(&self) -> PathBuf {
        if Path::new(&self.datastore.path).is_absolute() {
            PathBuf::from(&self.datastore.path)
        } else {
            self.rootdir.join(&self.datastore.path)
        }
    }

    /// The full path of the store backup directory; none when
    /// `datastore.backup_path` is empty (`defra.backup.store`).
    pub fn backup_path(&self) -> Option<PathBuf> {
        let path = Path::new(&self.datastore.backup_path);
        match path.as_os_str().is_empty() {
            true => None,
            false => Some(self.rootdir.join(path)),
        }
    }

    /// Get the full keyring path
    pub fn keyring_path(&self) -> PathBuf {
        if Path::new(&self.keyring.path).is_absolute() {
            PathBuf::from(&self.keyring.path)
        } else {
            self.rootdir.join(&self.keyring.path)
        }
    }

    /// Serves the API over TLS with `certs/server.crt` and `certs/server.key`
    /// under the rootdir when no certificate is configured, as `start` does.
    /// Whatever talks to this node chooses its scheme after this.
    pub(crate) fn discover_api_certificates(&mut self) {
        if !self.api.pubkey_path.is_empty() || !self.api.privkey_path.is_empty() {
            return;
        }
        let cert = self.rootdir.join("certs/server.crt");
        let key = self.rootdir.join("certs/server.key");
        if cert.is_file() {
            self.api.pubkey_path = cert.display().to_string();
        }
        if key.is_file() {
            self.api.privkey_path = key.display().to_string();
        }
    }
}
