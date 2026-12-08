//! File-based keyring with JWE encryption
//!
//! Uses raw JWE compact serialization for Go DefraDB compatibility.
//! The Go implementation uses github.com/lestrrat-go/jwx/v2/jwe with
//! PBES2_HS512_A256KW algorithm.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::jwe;
use crate::key_name::KeyName;
use crate::keyring::Keyring;

/// File-based keyring that stores keys in encrypted files using JWE.
///
/// Each key is stored as a separate file in the directory, encrypted using
/// PBES2-HS512-A256KW (Password-Based Encryption Scheme 2 with HMAC-SHA-512
/// and AES-256-KW for key wrapping) with A256GCM content encryption.
///
/// The file format is compatible with Go DefraDB's file keyring.
pub struct FileKeyring {
    dir: PathBuf,
    /// Password is wrapped in Zeroizing to ensure it is cleared from memory on drop
    password: Zeroizing<Vec<u8>>,
}

impl FileKeyring {
    /// Opens or creates a file keyring in the given directory.
    ///
    /// The directory will be created if it does not exist with restrictive
    /// permissions (0700 on Unix) to protect key material.
    pub fn open(dir: impl AsRef<Path>, password: impl Into<Vec<u8>>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;

        // Set restrictive permissions on Unix (owner only)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }

        #[cfg(windows)]
        {
            restrict_owner_access(&dir, WindowsObjectKind::Directory)?;

            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    restrict_owner_access(&entry.path(), WindowsObjectKind::File)?;
                }
            }
        }

        Ok(Self {
            dir,
            password: Zeroizing::new(password.into()),
        })
    }

    /// Open a private keyring directory without creating it or adjusting its permissions.
    #[cfg(unix)]
    pub fn open_existing(dir: impl AsRef<Path>, password: impl Into<Vec<u8>>) -> Result<Self> {
        use std::io::{Error as IoError, ErrorKind};
        use std::os::unix::fs::PermissionsExt;

        let dir = dir.as_ref();
        let metadata = fs::symlink_metadata(dir)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(IoError::new(
                ErrorKind::PermissionDenied,
                "keyring directory is not private",
            )
            .into());
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            password: Zeroizing::new(password.into()),
        })
    }

    fn key_path(&self, name: &str) -> Result<PathBuf> {
        KeyName::validate(name)?;
        Ok(self.dir.join(name))
    }

    fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>> {
        let token = jwe::encrypt(&self.password, data)?;
        Ok(token.into_bytes())
    }

    fn decrypt(&self, cipher: &[u8]) -> Result<Vec<u8>> {
        let token = std::str::from_utf8(cipher)
            .map_err(|e| Error::Decryption(format!("invalid token format: {}", e)))?;
        jwe::decrypt(&self.password, token)
    }

    fn store(&self, name: &str, key: &[u8], placement: Placement) -> Result<()> {
        let path = self.key_path(name)?;
        let cipher = self.encrypt(key)?;

        // Stage in a subdirectory so interrupted writes never appear as keys in list().
        let staging = tempfile::tempdir_in(&self.dir)?;
        #[cfg(windows)]
        restrict_owner_access(staging.path(), WindowsObjectKind::Directory)?;
        let mut file = tempfile::NamedTempFile::new_in(staging.path())?;
        #[cfg(windows)]
        restrict_owner_access(file.path(), WindowsObjectKind::File)?;
        file.write_all(&cipher)?;
        file.as_file().sync_all()?;
        match placement {
            Placement::Replace => file.persist(&path).map(drop),
            Placement::IfAbsent => file.persist_noclobber(&path).map(drop),
        }
        .map_err(|e| match e.error.kind() {
            std::io::ErrorKind::AlreadyExists => Error::AlreadyExists(name.to_string()),
            _ => Error::Io(e.error),
        })?;
        #[cfg(unix)]
        fs::File::open(&self.dir)?.sync_all()?;

        Ok(())
    }
}

pub(crate) trait UnreadableKey: Fn(&[u8]) -> Result<bool> {}

impl<Predicate> UnreadableKey for Predicate where Predicate: Fn(&[u8]) -> Result<bool> {}

/// Removes the file at `path` if `unreadable` says its contents cannot be
/// read, and returns whether it did; `false` if there was none.
///
/// A readable key never leaves `path`: it is read where it is. Only a file
/// found unreadable is taken away, by a rename into a staging directory in
/// `dir`, and removed if what was taken is still unreadable. Should a writer
/// have replaced it in between with a key that can be read, that key goes
/// back without replacing anything stored since; if something was, the
/// taken key is kept in the staging directory and the error names it.
pub(crate) fn take_unreadable<F>(dir: &Path, path: &Path, unreadable: F) -> Result<bool>
where
    F: UnreadableKey,
{
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::Io(error)),
    };
    if !unreadable(&contents)? {
        return Ok(false);
    }
    let staging = tempfile::tempdir_in(dir)?;
    let taken = staging.path().join("taken");
    match fs::rename(path, &taken) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::Io(error)),
    }
    let decided = match fs::read(&taken) {
        Ok(now) if now == contents => Ok(true),
        Ok(now) => unreadable(&now),
        Err(error) => Err(Error::Io(error)),
    };
    if let Ok(true) = decided {
        if let Ok(metadata) = fs::metadata(&taken) {
            let _ = fs::write(&taken, vec![0u8; metadata.len() as usize]);
        }
        return Ok(true);
    }
    // Put back without replacing: a rename would overwrite a key created
    // at `path` meanwhile.
    let restored = tempfile::TempPath::try_from_path(&taken).and_then(|temp| {
        temp.persist_noclobber(path).map_err(|error| {
            // A temporary path deletes its file when dropped.
            let _ = error.path.keep();
            error.error
        })
    });
    if let Err(error) = restored {
        // Never lose a key: the staging directory stays, holding it.
        let kept = staging.keep();
        return Err(Error::Io(std::io::Error::other(format!(
            "could not put the key back at {}: {error}; it is kept at {}",
            path.display(),
            kept.join("taken").display()
        ))));
    }
    decided
}

/// What storing a key does to a key already stored under its name.
#[derive(Clone, Copy)]
enum Placement {
    Replace,
    IfAbsent,
}

impl Keyring for FileKeyring {
    fn set(&self, name: &str, key: &[u8]) -> Result<()> {
        self.store(name, key, Placement::Replace)
    }

    /// Links the new key file in only if the name is free: a key another
    /// process stored meanwhile is never replaced.
    fn create(&self, name: &str, key: &[u8]) -> Result<()> {
        self.store(name, key, Placement::IfAbsent)
    }

    fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let path = self.key_path(name)?;
        let cipher = fs::read(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(name.to_string())
            } else {
                Error::Io(e)
            }
        })?;
        let decrypted = self.decrypt(&cipher)?;
        Ok(Zeroizing::new(decrypted))
    }

    /// Decrypts the key file where it is, and takes it away only once it is
    /// found unreadable; what is removed is the version found unreadable, so
    /// a readable key never leaves its place.
    fn delete_unreadable(&self, name: &str) -> Result<bool> {
        let path = self.key_path(name)?;
        take_unreadable(&self.dir, &path, |cipher: &[u8]| {
            match self.decrypt(cipher) {
                Ok(_) => Ok(false),
                Err(Error::Decryption(_)) => Ok(true),
                Err(error) => Err(error),
            }
        })
    }

    fn delete(&self, name: &str) -> Result<()> {
        let path = self.key_path(name)?;
        // Overwrite file contents with zeros before unlinking.
        // Defense-in-depth: prevents trivial recovery from filesystem journals.
        // (SSD wear-leveling may retain old blocks regardless.)
        if let Ok(metadata) = fs::metadata(&path) {
            let zeros = vec![0u8; metadata.len() as usize];
            let _ = fs::write(&path, &zeros);
        }
        fs::remove_file(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(name.to_string())
            } else {
                Error::Io(e)
            }
        })
    }

    fn list(&self) -> Result<Vec<String>> {
        let entries = fs::read_dir(&self.dir)?;
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                if let Some(name) = entry.file_name().to_str() {
                    if KeyName::validate(name).is_ok() {
                        keys.push(name.to_string());
                    }
                }
            }
        }
        Ok(keys)
    }
}

#[cfg(windows)]
#[derive(Clone, Copy)]
enum WindowsObjectKind {
    Directory,
    File,
}

/// Lets only the owner of the file at `path` open it, dropping the
/// permissions it inherited from its directory, as key files are kept.
#[cfg(windows)]
pub fn restrict_file_to_owner(path: &Path) -> Result<()> {
    restrict_owner_access(path, WindowsObjectKind::File)
}

#[cfg(windows)]
fn restrict_owner_access(path: &Path, kind: WindowsObjectKind) -> Result<()> {
    use std::process::Command;

    let mut grant = String::from("*S-1-3-4:");
    grant.push_str(match kind {
        WindowsObjectKind::Directory => "(OI)(CI)F",
        WindowsObjectKind::File => "F",
    });

    let status = Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(&grant)
        .status()?;

    if status.success() {
        Ok(())
    } else {
        Err(Error::Io(std::io::Error::other(format!(
            "failed to restrict ACLs with icacls for {}",
            path.display()
        ))))
    }
}
