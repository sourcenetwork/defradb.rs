//! CLI subcommands

use std::path::PathBuf;

mod backup;
pub mod client;
mod hub;
pub mod identity;
mod keyring_cmd;
mod sdl;
mod server_dump;
pub mod start;
mod storage;
mod stored_identity;
mod version;
pub(crate) mod wizard;
pub mod yubikey;

pub use backup::BackupFileArgs;
pub use client::ClientArgs;
pub use hub::HubArgs;
pub use identity::IdentityArgs;
pub use keyring_cmd::KeyringArgs;
pub use sdl::SdlArgs;
pub use server_dump::ServerDumpArgs;
pub use start::{Node, StartArgs, StartCommand, WorkerArgs};
pub use storage::StorageArgs;
pub use version::VersionArgs;
pub use wizard::WizardArgs;

use crate::config::Config;
use crate::error::{Error, Result};

/// Node-owned keys stay in the file keyring when a YubiKey owns NAC.
pub(crate) fn node_keyring_config(config: &Config) -> Config {
    let mut config = config.clone();
    if config.keyring.backend == crate::config::KeyringBackend::YubiKey {
        config.keyring.backend = crate::config::KeyringBackend::File;
    }
    config
}

/// The keyring backend [`open_keyring`] opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenedBackend {
    File,
    System,
    SystemdCreds,
    YubiKey,
}

/// Which backend `config` opens: the configured one, except that on Linux
/// the System backend falls back to systemd-creds when no D-Bus session is
/// available.
fn opened_backend(config: &Config) -> Result<OpenedBackend> {
    use crate::config::KeyringBackend;

    if config.keyring.disabled {
        return Err(Error::Keyring("keyring is disabled".to_string()));
    }

    match config.keyring.backend {
        KeyringBackend::YubiKey => Ok(OpenedBackend::YubiKey),
        KeyringBackend::File => Ok(OpenedBackend::File),
        KeyringBackend::System => {
            #[cfg(target_os = "linux")]
            {
                linux_system_backend(
                    std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|v| !v.is_empty()),
                    keyring::systemd_creds_available,
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                Ok(OpenedBackend::System)
            }
        }
        KeyringBackend::SystemdCreds => Ok(OpenedBackend::SystemdCreds),
    }
}

/// The Linux System backend: secret-service over a D-Bus session, else
/// systemd-creds when it is installed.
#[cfg(any(target_os = "linux", test))]
fn linux_system_backend(
    dbus_session: bool,
    systemd_creds_available: impl SystemdCredsProbe,
) -> Result<OpenedBackend> {
    if dbus_session {
        Ok(OpenedBackend::System)
    } else if systemd_creds_available() {
        Ok(OpenedBackend::SystemdCreds)
    } else {
        Err(Error::Keyring(
            "no system keyring available: no D-Bus session for secret-service \
             and systemd-creds not found; use --keyring-backend file"
                .to_string(),
        ))
    }
}

/// Whether systemd-creds is installed, asked only without a D-Bus session.
#[cfg(any(target_os = "linux", test))]
trait SystemdCredsProbe: FnOnce() -> bool {}

#[cfg(any(target_os = "linux", test))]
impl<CallbackImplementation> SystemdCredsProbe for CallbackImplementation where
    CallbackImplementation: FnOnce() -> bool
{
}

/// Where the keyring [`open_keyring`] opens keeps its keys on disk: the
/// keyring path for the file and systemd-creds backends, `None` for a system
/// keyring, a disabled keyring or one that cannot open.
pub(crate) fn keyring_on_disk(config: &Config) -> Option<PathBuf> {
    match opened_backend(config) {
        Ok(OpenedBackend::File | OpenedBackend::SystemdCreds) => Some(config.keyring_path()),
        Ok(OpenedBackend::System | OpenedBackend::YubiKey) | Err(_) => None,
    }
}

/// Open the appropriate keyring based on config.
///
/// On Linux, the System backend falls back to systemd-creds
/// when no D-Bus session is available.
pub(crate) fn open_keyring(config: &Config) -> Result<Box<dyn keyring::Keyring>> {
    match opened_backend(config)? {
        OpenedBackend::YubiKey => yubikey::open(),
        OpenedBackend::File => {
            let path = resolve_keyring_path(config)?;
            let secret =
                keyring::load_secret_from_env().map_err(|e| Error::Keyring(e.to_string()))?;
            let kr = keyring::FileKeyring::open(&path, &secret[..])
                .map_err(|e| Error::Keyring(e.to_string()))?;
            Ok(Box::new(kr))
        }
        OpenedBackend::System => Ok(Box::new(keyring::SystemKeyring::open(
            &config.keyring.namespace,
        ))),
        OpenedBackend::SystemdCreds => {
            #[cfg(target_os = "linux")]
            {
                if config.keyring.backend == crate::config::KeyringBackend::System {
                    eprintln!(
                        "WARNING: no D-Bus session available; using systemd-creds keyring \
                         instead of secret-service. Keys are stored as .cred files in {:?}.",
                        resolve_keyring_path(config).unwrap_or_default()
                    );
                    tracing::warn!(
                        "no D-Bus session available; falling back to systemd-creds keyring"
                    );
                }
                open_systemd_creds(config)
            }
            #[cfg(not(target_os = "linux"))]
            {
                Err(Error::Keyring(
                    "systemd-creds backend is only available on Linux".to_string(),
                ))
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn open_systemd_creds(config: &Config) -> Result<Box<dyn keyring::Keyring>> {
    let path = resolve_keyring_path(config)?;
    let kr =
        keyring::SystemdCredsKeyring::open(&path).map_err(|e| Error::Keyring(e.to_string()))?;
    Ok(Box::new(kr))
}

fn resolve_keyring_path(config: &Config) -> Result<PathBuf> {
    let path = PathBuf::from(&config.keyring.path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(config.rootdir.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyringBackend;

    #[test]
    fn linux_system_keyring_uses_its_path_only_on_the_systemd_creds_fallback() {
        assert_eq!(
            linux_system_backend(true, || panic!("a D-Bus session needs no fallback")).ok(),
            Some(OpenedBackend::System)
        );
        assert_eq!(
            linux_system_backend(false, || true).ok(),
            Some(OpenedBackend::SystemdCreds)
        );
        assert!(linux_system_backend(false, || false).is_err());
    }

    #[test]
    fn only_a_keyring_kept_in_files_is_on_disk() {
        let mut config = Config {
            rootdir: "/rootdir".into(),
            ..Default::default()
        };
        config.keyring.path = "vera/keys".into();
        let on_disk = Some(PathBuf::from("/rootdir/vera/keys"));

        config.keyring.backend = KeyringBackend::File;
        assert_eq!(keyring_on_disk(&config), on_disk);
        config.keyring.backend = KeyringBackend::SystemdCreds;
        assert_eq!(keyring_on_disk(&config), on_disk);
        #[cfg(not(target_os = "linux"))]
        {
            config.keyring.backend = KeyringBackend::System;
            assert_eq!(keyring_on_disk(&config), None);
        }
        config.keyring.backend = KeyringBackend::File;
        config.keyring.disabled = true;
        assert_eq!(keyring_on_disk(&config), None);
    }
}
