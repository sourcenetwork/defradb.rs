//! The Vera worker's file keyring, opened only once every option is read.

use std::path::PathBuf;

use regolith::sync::OnceCell;
use zeroize::Zeroizing;

/// A file keyring at `directory`, unlocked by the `DEFRA_KEYRING_SECRET` read
/// with the options. It opens, creating its directory, the first time the
/// node uses it, which is after every option and the transport are read, so a
/// start refused for one of its options leaves no directory behind. A start
/// that fails later, at the Vera node, keeps it.
pub(crate) struct DeferredFileKeyring {
    directory: PathBuf,
    secret: Zeroizing<Vec<u8>>,
    opened: OnceCell<keyring::FileKeyring>,
}

impl DeferredFileKeyring {
    pub(crate) fn new(directory: PathBuf, secret: Zeroizing<Vec<u8>>) -> Self {
        Self {
            directory,
            secret,
            opened: OnceCell::new(),
        }
    }

    fn file(&self) -> keyring::Result<&keyring::FileKeyring> {
        if let Some(file) = self.opened.get() {
            return Ok(file);
        }
        let file = keyring::FileKeyring::open(&self.directory, &self.secret[..])?;
        let _ = self.opened.set(file);
        self.opened.get().ok_or_else(|| {
            keyring::Error::SystemKeyring("the Vera worker's keyring did not open".to_string())
        })
    }
}

impl keyring::Keyring for DeferredFileKeyring {
    fn set(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.file()?.set(name, key)
    }

    fn create(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.file()?.create(name, key)
    }

    fn get(&self, name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        self.file()?.get(name)
    }

    fn delete(&self, name: &str) -> keyring::Result<()> {
        self.file()?.delete(name)
    }

    fn delete_unreadable(&self, name: &str) -> keyring::Result<bool> {
        self.file()?.delete_unreadable(name)
    }

    fn list(&self) -> keyring::Result<Vec<String>> {
        self.file()?.list()
    }
}

#[cfg(test)]
#[path = "vera_keyring_tests.rs"]
mod tests;
