//! The wizard's tasks, done on the real configuration, keyring and node.

use std::path::Path;

use edge::Edge;
use keyring::{Keyring, KEYRING_SECRET_ENV};

use super::flow::{Answers, Effects};
use super::keys::Existing;
use super::step::{Held, KeyKind, Storage, StoredKeys, Task};
use super::{config_file, env_file, health_check, keys};
use crate::config::{Config, KeyringBackend};
use crate::error::{Error, Result};

pub(super) struct Setup {
    config: Config,
    edge: Edge,
}

impl Setup {
    pub(super) fn new(config: Config, edge: Edge) -> Self {
        Self { config, edge }
    }

    fn keyring(&self) -> Result<Box<dyn Keyring>> {
        crate::commands::open_keyring(&self.config)
    }

    /// Keeps the keys where `storage` says for the rest of this run.
    fn use_keyring(&mut self, storage: Storage) {
        self.config.keyring.backend = match storage {
            Storage::File => KeyringBackend::File,
            Storage::System => KeyringBackend::System,
            Storage::SystemdCreds => KeyringBackend::SystemdCreds,
        };
    }

    /// Makes the keyring this run used the one `start` uses: its backend, and
    /// where it is (a path for files, a namespace for the OS keychain), which
    /// `--keyring-path` or `--keyring-namespace` may have set for this run
    /// only.
    fn save_keyring(&self) -> Result<()> {
        let keyring = &self.config.keyring;
        config_file::set_values(
            &self.config.rootdir.join("config.yaml"),
            "keyring",
            &[
                ("backend", &keyring.backend.to_string()),
                ("path", &saved_keyring_path(&self.config)),
                ("namespace", &keyring.namespace),
            ],
        )
    }

    fn write_secret(&self, secret: &str) -> Result<()> {
        if secret.is_empty() {
            return Err(Error::MissingInput("the keyring secret is empty".into()));
        }
        env_file::set(
            Path::new(&self.config.secret_file),
            KEYRING_SECRET_ENV,
            secret,
        )?;
        std::env::set_var(KEYRING_SECRET_ENV, secret);
        Ok(())
    }
}

/// The keyring path as `config.yaml` holds it, so the next load names the
/// directory this run used. `Config::load` joined a relative path onto the
/// rootdir, and opening the keyring joins it again: saved as loaded, a
/// relative rootdir would gain one more level on every run.
fn saved_keyring_path(config: &Config) -> String {
    match Path::new(&config.keyring.path).strip_prefix(&config.rootdir) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.display().to_string(),
        _ => config.keyring.path.clone(),
    }
}

fn required<'a>(value: Option<&'a str>, what: &str) -> Result<&'a str> {
    value.ok_or_else(|| Error::MissingInput(format!("no {what} was entered")))
}

impl Effects for Setup {
    async fn run(&mut self, task: Task, answers: &Answers) -> Result<()> {
        match task {
            Task::WriteConfig => self.config.create_if_missing(),
            Task::UseKeyring(storage) => {
                self.use_keyring(storage);
                Ok(())
            }
            Task::SaveKeyring => self.save_keyring(),
            Task::WriteSecret => {
                self.write_secret(required(answers.secret.as_deref(), "keyring secret")?)
            }
            Task::InspectKeyring => self.stored_keys().map(drop),
            Task::AddIdentityKey => {
                let key_type = answers
                    .identity_key_type
                    .ok_or_else(|| Error::MissingInput("no identity key type was chosen".into()))?;
                let key = required(answers.key(KeyKind::Identity), KeyKind::Identity.label())?;
                keys::add_identity(
                    self.keyring()?.as_ref(),
                    key_type,
                    key,
                    existing(answers, KeyKind::Identity),
                )
            }
            Task::AddKey(kind) => {
                let key = required(answers.key(kind), kind.label())?;
                keys::add(self.keyring()?.as_ref(), kind, key, existing(answers, kind))
            }
            Task::GenerateKey(kind) => {
                keys::generate(self.keyring()?.as_ref(), kind, existing(answers, kind))
            }
            Task::GenerateSelectedKeys => {
                let keyring = self.keyring()?;
                let mut kinds = Vec::new();
                if !answers.kept(KeyKind::Identity) {
                    kinds.push(KeyKind::Identity);
                }
                kinds.extend(answers.selected_keys.iter().copied());
                // Every key is checked before any is written, so a refusal
                // leaves the keyring as it was.
                ensure_replaceable(keyring.as_ref(), &kinds, answers)?;
                for kind in &kinds {
                    keys::generate(keyring.as_ref(), *kind, existing(answers, *kind))?;
                }
                // A replaced key left unselected goes if start could not use
                // it: kept, it would make start fail.
                for kind in KeyKind::OPTIONAL {
                    if answers.replaces(kind) && !kinds.contains(&kind) {
                        keys::remove_unusable(keyring.as_ref(), kind)?;
                    }
                }
                Ok(())
            }
            Task::HealthCheck => health_check::run(&self.config, &self.edge).await,
        }
    }

    fn stored_keys(&mut self) -> Result<StoredKeys> {
        stored_in(self.keyring()?.as_ref())
    }

    fn secret_set(&mut self) -> bool {
        // A secret file that cannot be read leaves the variable as it was.
        let _ = self.config.load_secret_file();
        std::env::var(KEYRING_SECRET_ENV).is_ok_and(|secret| !secret.is_empty())
    }
}

/// What a write of `kind` may do to a stored key: replace it only if the user
/// chose to, on the screen that warns what replacing costs.
fn existing(answers: &Answers, kind: KeyKind) -> Existing {
    if answers.replaces(kind) {
        Existing::Replace
    } else {
        Existing::Refuse
    }
}

/// Which of the wizard's keys `keyring` holds, and whether it can read them
/// and the keys `start` loads with them.
fn stored_in(keyring: &dyn Keyring) -> Result<StoredKeys> {
    let mut stored = StoredKeys {
        present: Vec::new(),
        readable: true,
        malformed: Vec::new(),
    };
    for kind in KeyKind::ALL {
        match keys::inspect(keyring, kind)? {
            None => continue,
            Some(Held::Usable) => {}
            Some(Held::Malformed) => stored.malformed.push(kind),
            Some(Held::Unreadable) => stored.readable = false,
        }
        stored.present.push(kind);
    }
    Ok(stored)
}

/// Checks every one of `kinds` before a batch writes any, so a key the batch
/// may not overwrite leaves the keyring as it was. Each write checks again.
fn ensure_replaceable(keyring: &dyn Keyring, kinds: &[KeyKind], answers: &Answers) -> Result<()> {
    for kind in kinds {
        keys::ensure_writable(keyring, *kind, existing(answers, *kind))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/wizard/effects.rs"]
mod tests;
