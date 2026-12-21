//! Encrypting a backup file, and reading one back (`defra.backup.car.encrypt`).
//!
//! A backup's encryption is the file owner's: the CLI, the FFI caller, the
//! embedded caller and a test encrypt what they write and decrypt what they
//! read. The node never sees a key, so no key ever crosses a network to it.
//!
//! The whole plaintext file is an ordinary backup: an age file
//! (`age-encryption.org/v1`) whose plaintext is the CAR stream, its seek table
//! and its trailer. Nothing of the archive format changes, so `age -d` yields a
//! file `defradb backup verify` accepts, and a chain's trailer CID names a file
//! whether it is stored encrypted or not.
//!
//! Every key is prepared before the first byte is read or written: an identity
//! file is parsed whole and its keys unwrapped once, and a passphrase is held
//! only in memory (`age::secrecy::SecretString`). Neither is ever logged and
//! neither reaches an error's text.
//!
//! age's work runs on a workers pool's blocking threads (the owner's pool when
//! one is given, else the process default), never on the task that awaits its
//! pieces: each piece is one job there, and the file's reader or writer stays
//! with it between jobs. What an encryption or decryption holds is age's own
//! 64 KiB chunk and the piece the caller asked for, never the file, and the
//! data path takes no runtime of its own to do it.

use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use age::secrecy::{ExposeSecret, SecretString};
use age::stream::{StreamReader, StreamWriter};
use regolith::sync::{OnceCell, SegQueue};

use crate::backup::BackupError;

/// The first bytes of every age file: how a caller tells an encrypted backup
/// from a plaintext one before it chooses what to do with it.
pub const AGE_MAGIC: &[u8] = b"age-encryption.org/";

/// How many plaintext bytes one read of a decrypting file asks for.
const READ_BYTES: usize = 1 << 20;

/// age's STREAM payload chunk: 64 KiB of plaintext and its 16-byte tag. Every
/// chunk but the last is this long, which is what tells a file cut inside its
/// last chunk from one whose ciphertext was altered.
const ENCRYPTED_CHUNK: usize = (64 << 10) + 16;

/// True when `head`, a file's first bytes, begin an age file
/// (`defra.backup.car.encrypt`).
pub fn is_encrypted(head: &[u8]) -> bool {
    head.starts_with(AGE_MAGIC)
}

/// How a file at a path is read: as it is, or through the keys that open it
/// (`defra.backup.car.encrypt`).
#[derive(Debug)]
pub enum Reading {
    /// The file is not encrypted, and is read as its bytes are.
    Plaintext,
    /// The file is encrypted, and its plaintext is its age plaintext.
    Encrypted(Identities),
}

/// How the file whose first bytes are `head` is read, given the `identities`
/// its caller has (`defra.backup.car.encrypt`).
///
/// Access is decided here, from the first bytes alone, before the file's first
/// block is read: an encrypted file with no key, and a plaintext file with a key
/// its command named, are refused. A key is unwrapped once, and only for the
/// file that needs it.
///
/// A key the environment named, when the command named none, is no key its
/// caller asked for: a plaintext file is read as it is rather than refused for
/// one (`defra.backup.car.encrypt.keys`), so setting `DEFRA_BACKUP_IDENTITY`
/// never stops a plaintext backup from being read.
pub fn choose(head: &[u8], identities: Option<Identities>) -> crate::Result<Reading> {
    match (is_encrypted(head), identities) {
        (true, Some(identities)) => Ok(Reading::Encrypted(identities)),
        (true, None) => Err(BackupError::Encrypted.into()),
        (false, Some(identities)) if identities.named_by_environment() => Ok(Reading::Plaintext),
        (false, Some(_)) => Err(BackupError::NotEncrypted.into()),
        (false, None) => Ok(Reading::Plaintext),
    }
}

/// How the file whose first bytes are `head` is read along a chain, whose
/// files may mix encryption: an encrypted one opens with `identities`, and a
/// plaintext one is read as it is, its siblings' key being no key it needs
/// (`defra.backup.car.encrypt`, `defra.backup.car.incremental`).
pub fn choose_chain(head: &[u8], identities: Option<Identities>) -> crate::Result<Reading> {
    match (is_encrypted(head), identities) {
        (true, Some(identities)) => Ok(Reading::Encrypted(identities)),
        (true, None) => Err(BackupError::Encrypted.into()),
        (false, _) => Ok(Reading::Plaintext),
    }
}

/// The passphrase `path` holds, or none when no path is named
/// (`defra.backup.car.encrypt.passphrase`).
///
/// It is read whole, once, before the command reads or writes its first byte,
/// and its text never reaches an error: only the path does. The environment's
/// passphrase is not read here: a caller names its keys through
/// [`identities_for`] or [`keys`], which consult the environment only when it
/// names neither (`defra.backup.car.encrypt.keys`).
pub fn passphrase(path: Option<&Path>) -> crate::Result<Option<SecretString>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let mut contents =
        std::fs::read_to_string(path).map_err(|error| BackupError::PassphraseFile {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    if contents.ends_with('\n') {
        contents.pop();
        if contents.ends_with('\r') {
            contents.pop();
        }
    }
    // An empty file, or one holding only its newline, is refused rather than
    // taken as a passphrase: age would accept it and write a file encrypted
    // with a secret anyone knows, and reading it as no passphrase would let an
    // export fall back to plaintext (`defra.backup.car.encrypt.passphrase`).
    if contents.is_empty() {
        return Err(BackupError::EmptyPassphrase.into());
    }
    Ok(Some(SecretString::from(contents)))
}

/// The `DEFRA_BACKUP_PASSPHRASE` environment's passphrase, when it is set
/// (`defra.backup.car.encrypt.passphrase`). An empty value is refused rather
/// than taken as unset, so an export never falls back to plaintext.
///
/// The environment is read only when the caller named no key of its own
/// (`defra.backup.car.encrypt.keys`): a flag or an FFI option is the
/// caller's, and an export that names no key must not pick a passphrase up.
pub fn environment_passphrase() -> crate::Result<Option<SecretString>> {
    environment_passphrase_with(&ProcessEnvironment)
}

/// The environment a command reads its keys from (`defra.backup.car.encrypt.keys`).
///
/// A named trait, not a closure, so an FFI entry point and a test each hand
/// their own environment down: the process's for a real call, a fixed one for a
/// test, and nothing reads the process's environment under another test's
/// feet.
pub trait KeyEnvironment {
    /// `DEFRA_BACKUP_PASSPHRASE`, when it is set. The value is refused when
    /// it is not valid UTF-8, without echoing it.
    fn passphrase(&self) -> crate::Result<Option<String>>;
    /// `DEFRA_BACKUP_IDENTITY`, when it is set.
    fn identity(&self) -> Option<PathBuf>;
}

/// The process's environment: what a command's entry point reads.
pub struct ProcessEnvironment;

impl KeyEnvironment for ProcessEnvironment {
    fn passphrase(&self) -> crate::Result<Option<String>> {
        let Some(value) = std::env::var_os("DEFRA_BACKUP_PASSPHRASE") else {
            return Ok(None);
        };
        value
            .into_string()
            .map(Some)
            .map_err(|_| BackupError::EnvironmentPassphrase.into())
    }

    fn identity(&self) -> Option<PathBuf> {
        std::env::var_os("DEFRA_BACKUP_IDENTITY").map(PathBuf::from)
    }
}

/// [`environment_passphrase`] over `environment`: a test's own, so no test
/// reads the process's environment under another's feet.
#[doc(hidden)]
pub fn environment_passphrase_with(
    environment: &dyn KeyEnvironment,
) -> crate::Result<Option<SecretString>> {
    match environment.passphrase()? {
        None => Ok(None),
        Some(passphrase) if passphrase.is_empty() => Err(BackupError::EmptyPassphrase.into()),
        Some(passphrase) => Ok(Some(SecretString::from(passphrase))),
    }
}

/// The identity file `flag` names, or the one `DEFRA_BACKUP_IDENTITY` names
/// when the flag names none (`defra.backup.car.encrypt.keys`).
pub fn identity_path(flag: Option<PathBuf>) -> Option<PathBuf> {
    identity_path_with(flag, &ProcessEnvironment)
}

/// [`identity_path`] over `environment`.
#[doc(hidden)]
pub fn identity_path_with(
    flag: Option<PathBuf>,
    environment: &dyn KeyEnvironment,
) -> Option<PathBuf> {
    flag.or_else(|| {
        environment
            .identity()
            .filter(|path| !path.as_os_str().is_empty())
    })
}

/// The identities a caller's own key options name, or the environment's
/// identity and passphrase when it names neither
/// (`defra.backup.car.encrypt.keys`).
///
/// A caller that names either key takes the environment's for neither: its
/// `--passphrase-file` is read here, once.
pub fn identities_for(
    identity: Option<PathBuf>,
    passphrase_file: Option<&Path>,
) -> crate::Result<Option<Identities>> {
    identities_for_with(identity, passphrase_file, &ProcessEnvironment)
}

/// [`identities_for`] over `environment`: an FFI entry point's or a test's, so
/// nothing reads the process's environment unasked.
#[doc(hidden)]
pub fn identities_for_with(
    identity: Option<PathBuf>,
    passphrase_file: Option<&Path>,
    environment: &dyn KeyEnvironment,
) -> crate::Result<Option<Identities>> {
    match (identity, passphrase_file) {
        // A command that names both reads the identity alone: the identity is
        // the credential it reads with, so a passphrase file the identity
        // makes unnecessary is never opened, and one that is missing does not
        // refuse the file the identity opens
        // (`defra.backup.car.encrypt.keys`).
        (Some(identity), _) => Identities::load(Some(&identity), None),
        (None, Some(passphrase_file)) => Identities::load(None, passphrase(Some(passphrase_file))?),
        (None, None) => {
            let identity = identity_path_with(None, environment);
            let passphrase = match identity {
                Some(_) => EnvPassphrase::Unset,
                None => match environment.passphrase() {
                    Ok(Some(passphrase)) if passphrase.is_empty() => EnvPassphrase::Empty,
                    Ok(Some(passphrase)) => EnvPassphrase::Set(SecretString::from(passphrase)),
                    Ok(None) => EnvPassphrase::Unset,
                    Err(_) => EnvPassphrase::Invalid,
                },
            };
            if identity.is_none() && matches!(passphrase, EnvPassphrase::Unset) {
                return Ok(None);
            }
            Ok(Some(Identities::from_environment(identity, passphrase)))
        }
    }
}

/// The keys an export needs: the cipher its file is written with, and the
/// identities its parent files are read with, when it names any
/// (`defra.backup.car.encrypt`).
///
/// The passphrase file is read once, here, and its passphrase shared by the
/// cipher and the parents' keys: a file read twice would hand a FIFO's first
/// reader one secret and its second another.
///
/// The cipher is the key the caller names: recipients, or the passphrase file.
/// The environment's passphrase stands in as the cipher only when the caller
/// names no cipher, and the environment's identity serves the parent files of
/// an export that names no identity of its own. A full export
/// (`has_parents == false`) opens no key, so an environment identity never
/// refuses it (`defra.backup.car.encrypt.keys`).
pub fn keys(
    passphrase_file: Option<&Path>,
    identity: Option<PathBuf>,
    recipients: &[String],
    has_parents: bool,
) -> crate::Result<(Option<Cipher>, Option<Identities>)> {
    keys_with(
        passphrase_file,
        identity,
        recipients,
        has_parents,
        &ProcessEnvironment,
    )
}

/// [`keys`] over `environment`: an FFI entry point's or a test's, so nothing
/// reads the process's environment unasked.
#[doc(hidden)]
pub fn keys_with(
    passphrase_file: Option<&Path>,
    identity: Option<PathBuf>,
    recipients: &[String],
    has_parents: bool,
    environment: &dyn KeyEnvironment,
) -> crate::Result<(Option<Cipher>, Option<Identities>)> {
    let named = identity.is_some() || passphrase_file.is_some();
    // A named recipient or identity is the cipher the caller asked for, so the
    // environment's passphrase does not become one beside it; it stands in
    // only when the caller names no cipher at all
    // (`defra.backup.car.encrypt.keys`).
    let passphrase = match passphrase_file {
        Some(_) => passphrase(passphrase_file)?,
        None if named || !recipients.is_empty() => None,
        None => environment_passphrase_with(environment)?,
    };
    let cipher = Cipher::parse(recipients, passphrase.clone())?;
    if !has_parents {
        return Ok((cipher, None));
    }
    let identities = match named {
        true => Identities::load(identity.as_deref(), passphrase)?,
        false => identities_for_with(None, None, environment)?,
    };
    Ok((cipher, identities))
}

/// What an export encrypts to.
///
/// The recipients are classic X25519 (`age1…`), the format every age tool
/// reads and the one a backup's recipient flag names; age warns that this is
/// not post-quantum, which a backup file's owner decides, not this reader.
#[allow(
    deprecated,
    reason = "a backup's recipients are classic X25519: the format `--encrypt-to` names"
)]
#[derive(Clone)]
pub enum Cipher {
    /// X25519 recipients: the holder of any of their identities opens the file.
    Recipients(Vec<age::x25519::Recipient>),
    /// A passphrase, for a human's file: age's scrypt recipient.
    Passphrase(SecretString),
}

impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Neither a key nor a count that could narrow a guess: only the kind.
        match self {
            Cipher::Recipients(_) => f.write_str("Cipher::Recipients"),
            Cipher::Passphrase(_) => f.write_str("Cipher::Passphrase"),
        }
    }
}

#[allow(
    deprecated,
    reason = "a backup's recipients are classic X25519: the format `--encrypt-to` names"
)]
impl Cipher {
    /// The cipher `recipients` and `passphrase` ask for, or `None` for a
    /// plaintext file. Naming both is refused here, before anything is read or
    /// written (`defra.backup.car.encrypt.recipients`).
    pub fn parse(
        recipients: &[String],
        passphrase: Option<SecretString>,
    ) -> crate::Result<Option<Self>> {
        match (recipients.is_empty(), passphrase) {
            (true, None) => Ok(None),
            (false, Some(_)) => Err(BackupError::CipherBoth.into()),
            (false, None) => {
                let mut parsed = Vec::with_capacity(recipients.len());
                for recipient in recipients {
                    let key = recipient
                        .trim()
                        .parse::<age::x25519::Recipient>()
                        .map_err(|_| BackupError::InvalidRecipient(recipient.clone()))?;
                    parsed.push(key);
                }
                Ok(Some(Cipher::Recipients(parsed)))
            }
            (true, Some(passphrase)) => Ok(Some(Cipher::Passphrase(passphrase))),
        }
    }

    fn encryptor(&self) -> std::result::Result<age::Encryptor, BackupError> {
        match self {
            Cipher::Recipients(recipients) => {
                age::Encryptor::with_recipients(recipients.iter().map(|key| key as _))
                    .map_err(|error| BackupError::Crypt(error.to_string()))
            }
            Cipher::Passphrase(passphrase) => {
                if passphrase.expose_secret().is_empty() {
                    return Err(BackupError::EmptyPassphrase);
                }
                Ok(age::Encryptor::with_user_passphrase(passphrase.clone()))
            }
        }
    }
}

/// The age identities a command reads an encrypted file with.
type AgeIdentities = Vec<std::sync::Arc<dyn age::Identity + Send + Sync>>;

/// What a command reads an encrypted file with: the identities an identity
/// file holds, or a passphrase (`defra.backup.car.encrypt.keys`).
#[derive(Clone)]
pub struct Identities {
    keys: AgeIdentities,
    passphrase: Option<SecretString>,
    /// Whether the environment named these keys because the command named
    /// none (`defra.backup.car.encrypt.keys`): such a key is not the
    /// caller's, so a plaintext file is read as it is rather than refused for
    /// one it did not ask for.
    from_environment: bool,
    /// A key the environment names, resolved only when an encrypted file
    /// needs it: a plaintext file must not fail on a missing environment key.
    environment: Option<std::sync::Arc<EnvironmentKeys>>,
}

/// An environment passphrase read when the environment gave one.
#[derive(Clone)]
enum EnvPassphrase {
    Unset,
    Set(SecretString),
    /// `DEFRA_BACKUP_PASSPHRASE` is set to the empty string, which an
    /// encrypted file refuses as [`BackupError::EmptyPassphrase`].
    Empty,
    Invalid,
}

/// The environment's identity and passphrase, resolved on first need and
/// reused for every encrypted member of a chain.
struct EnvironmentKeys {
    identity: Option<PathBuf>,
    passphrase: EnvPassphrase,
    resolved: OnceCell<std::sync::Arc<Resolved>>,
}

struct Resolved {
    keys: AgeIdentities,
    passphrase: Option<SecretString>,
}

impl EnvironmentKeys {
    fn resolve(&self) -> crate::Result<Option<std::sync::Arc<Resolved>>> {
        if let Some(resolved) = self.resolved.get() {
            return Ok(Some(std::sync::Arc::clone(resolved)));
        }
        let resolved = if let Some(path) = &self.identity {
            let identities = Identities::open_identity_file(path)?;
            Resolved {
                keys: identities.keys,
                passphrase: None,
            }
        } else {
            match &self.passphrase {
                EnvPassphrase::Unset => return Ok(None),
                EnvPassphrase::Set(passphrase) => Resolved {
                    keys: Vec::new(),
                    passphrase: Some(passphrase.clone()),
                },
                EnvPassphrase::Empty => return Err(BackupError::EmptyPassphrase.into()),
                EnvPassphrase::Invalid => return Err(BackupError::EnvironmentPassphrase.into()),
            }
        };
        let resolved = std::sync::Arc::new(resolved);
        let _ = self.resolved.set(std::sync::Arc::clone(&resolved));
        Ok(Some(resolved))
    }
}

impl std::fmt::Debug for Identities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identities")
            .field("keys", &self.keys.len())
            .field("passphrase", &self.passphrase.is_some())
            .field("from_environment", &self.from_environment)
            .finish_non_exhaustive()
    }
}

impl Identities {
    /// The identities `path` holds, an age identity file, or `passphrase`; the
    /// identity file when both are given (`defra.backup.car.encrypt.keys`).
    ///
    /// Everything is parsed and unwrapped here, before the caller reads its
    /// first byte.
    pub fn load(
        path: Option<&Path>,
        passphrase: Option<SecretString>,
    ) -> crate::Result<Option<Self>> {
        if let Some(path) = path {
            return Self::open_identity_file(path).map(Some);
        }
        Ok(passphrase.map(|passphrase| Self {
            keys: Vec::new(),
            passphrase: Some(passphrase),
            from_environment: false,
            environment: None,
        }))
    }

    /// The identities environment variables name, resolved when an encrypted
    /// file needs them; a plaintext file never opens them.
    fn from_environment(identity: Option<PathBuf>, passphrase: EnvPassphrase) -> Self {
        let environment =
            (identity.is_some() || !matches!(passphrase, EnvPassphrase::Unset)).then(|| {
                std::sync::Arc::new(EnvironmentKeys {
                    identity,
                    passphrase,
                    resolved: OnceCell::new(),
                })
            });
        if environment.is_none() {
            return Self {
                keys: Vec::new(),
                passphrase: None,
                from_environment: true,
                environment: None,
            };
        }
        Self {
            keys: Vec::new(),
            passphrase: None,
            from_environment: true,
            environment,
        }
    }

    fn open_identity_file(path: &Path) -> crate::Result<Self> {
        let file = std::fs::File::open(path).map_err(|error| BackupError::IdentityFile {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let file =
            age::IdentityFile::from_buffer(std::io::BufReader::new(file)).map_err(|error| {
                BackupError::IdentityFile {
                    path: path.to_path_buf(),
                    message: error.to_string(),
                }
            })?;
        let keys = file
            .into_identities()
            .map_err(|_| BackupError::IdentityFile {
                path: path.to_path_buf(),
                message: "the file holds an identity this version cannot read".to_owned(),
            })?
            .into_iter()
            .map(std::sync::Arc::from)
            .collect();
        Ok(Self {
            keys,
            passphrase: None,
            from_environment: false,
            environment: None,
        })
    }

    /// Whether the environment named these keys
    /// (`defra.backup.car.encrypt.keys`).
    fn named_by_environment(&self) -> bool {
        self.from_environment
    }

    /// Resolves the environment's keys, if this came from the environment,
    /// once for every encrypted file this handle opens.
    fn keys(&self) -> crate::Result<(AgeIdentities, Option<SecretString>)> {
        let Some(environment) = &self.environment else {
            return Ok((self.keys.clone(), self.passphrase.clone()));
        };
        match environment.resolve()? {
            Some(resolved) => Ok((resolved.keys.clone(), resolved.passphrase.clone())),
            None => Ok((Vec::new(), None)),
        }
    }

    /// A reader over the age file starting at `reader`'s first byte.
    ///
    /// The file's header is opened here, so a key that cannot open it is
    /// refused before the file's first block is read
    /// ([`BackupError::CryptNoIdentity`]).
    pub fn open<R>(&self, reader: R) -> crate::Result<Plain<R>>
    where
        R: Read,
    {
        let (keys, passphrase) = self.keys()?;
        self.open_with(reader, keys, passphrase)
    }

    fn open_with<R>(
        &self,
        reader: R,
        keys: AgeIdentities,
        passphrase: Option<SecretString>,
    ) -> crate::Result<Plain<R>>
    where
        R: Read,
    {
        let uses_passphrase = passphrase.is_some();
        let chunks = Arc::new(ChunkRead::default());
        let reader = ChunkCounter {
            inner: reader,
            chunks: Arc::clone(&chunks),
        };
        let decryptor =
            age::Decryptor::new(reader).map_err(|error| self.map(error, uses_passphrase))?;
        let stream = match passphrase {
            Some(passphrase) => {
                let identity = age::scrypt::Identity::new(passphrase);
                decryptor.decrypt(std::iter::once(&identity as _))
            }
            None => {
                let keys: Vec<&dyn age::Identity> = keys
                    .iter()
                    .map(|key| key.as_ref() as &dyn age::Identity)
                    .collect();
                decryptor.decrypt(keys.into_iter())
            }
        }
        .map_err(|error| self.map(error, uses_passphrase))?;
        Ok(Plain { stream, chunks })
    }

    /// The refusal for an age failure, which never carries key material.
    fn map(&self, error: age::DecryptError, uses_passphrase: bool) -> BackupError {
        use age::DecryptError::*;
        match error {
            // A passphrase that does not open the file fails its stanza's
            // check, as a key that does not match fails the file's: both are
            // the caller's key being wrong, not the file being corrupt.
            NoMatchingKeys | KeyDecryptionFailed | DecryptionFailed if uses_passphrase => {
                BackupError::CryptNoPassphrase
            }
            NoMatchingKeys | KeyDecryptionFailed => BackupError::CryptNoIdentity,
            // The header's scrypt work factor is age's own refusal, which says
            // what it found: it is the file's, never the caller's key's
            // (`defra.backup.car.encrypt.passphrase`).
            ExcessiveWork { .. } => BackupError::Crypt(error.to_string()),
            Io(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                BackupError::CryptTruncated
            }
            // An I/O failure that is not the file ending is the reader's own
            // error, not a header that does not parse
            // (`defra.backup.car.encrypt`).
            Io(error) => BackupError::Crypt(error.to_string()),
            InvalidHeader | InvalidMac | UnknownFormat | DecryptionFailed => {
                BackupError::CryptHeader
            }
            #[allow(unreachable_patterns)]
            other => BackupError::Crypt(other.to_string()),
        }
    }
}

/// A backup file's plaintext, read out of its age encryption.
pub struct Plain<R> {
    stream: StreamReader<ChunkCounter<R>>,
    /// What the reader last took from the ciphertext, which decides whether a
    /// failed chunk is a cut file (`defra.backup.car.encrypt`).
    chunks: Arc<ChunkRead>,
}

impl<R> Read for Plain<R>
where
    R: Read,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf).map_err(|error| self.chunk(error))
    }
}

impl<R> Plain<R>
where
    R: Read,
{
    /// A chunk failure, as the read path names it.
    ///
    /// age reports a chunk whose tag does not check as an invalid data error,
    /// and a file cut inside its last chunk fails its tag the same way. Only
    /// the attempt that ran into the file's end can be the cut one, and it is:
    /// a whole chunk that does not check is altered ciphertext, which keeps
    /// age's own text (`defra.backup.car.encrypt`). The length probe reaches
    /// this through `Plain`'s seek, and the latch `ChunkRead` keeps across
    /// age's seek back is what lets it say which of the two it is.
    fn chunk(&self, error: io::Error) -> io::Error {
        match error.kind() {
            io::ErrorKind::InvalidData if self.chunks.cut() => io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the age file ends inside its last chunk",
            ),
            // A whole chunk that does not check is altered ciphertext: age's
            // read path says "decryption error", and its length probe, which
            // opens the last chunk alone, words the same failure its own way.
            // Both say one thing here (`defra.backup.car.encrypt`).
            io::ErrorKind::InvalidData => {
                io::Error::new(io::ErrorKind::InvalidData, "decryption error")
            }
            _ => error,
        }
    }
}

impl<R> Seek for Plain<R>
where
    R: Read + Seek,
{
    /// Seeking to the end asks age for the plaintext's length, which it learns
    /// by opening the last chunk alone: how an encrypted file's length is
    /// told without a pass of its whole plaintext
    /// (`defra.backup.car.encrypt`).
    ///
    /// That probe cannot tell a file cut between chunks from an altered last
    /// chunk: age opens the last chunk as the final one and both fail its tag.
    /// When the probe fails on a chunk, reading the stream from the start names
    /// the failure the sequential read would have given, and leaves the reader
    /// rewound.
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        match self.stream.seek(position) {
            Ok(offset) => Ok(offset),
            Err(error) => {
                let error = if matches!(position, io::SeekFrom::End(_))
                    && error.kind() == io::ErrorKind::InvalidData
                {
                    classify_probe_failure(&mut self.stream).unwrap_or(error)
                } else {
                    error
                };
                Err(self.chunk(error))
            }
        }
    }
}

/// Reads `stream` from its start to classify a failed length probe: the error
/// the sequential read hits, if any, or `None` when the stream reads to its
/// end. The stream is rewound either way.
fn classify_probe_failure<R>(stream: &mut StreamReader<ChunkCounter<R>>) -> Option<io::Error>
where
    R: Read + Seek,
{
    stream.seek(io::SeekFrom::Start(0)).ok()?;
    let mut buf = vec![0u8; READ_BYTES];
    let outcome = loop {
        match stream.read(&mut buf) {
            Ok(0) => break None,
            Ok(_) => {}
            Err(error) => break Some(error),
        }
    };
    match stream.seek(io::SeekFrom::Start(0)) {
        Ok(_) => outcome,
        Err(error) => Some(error),
    }
}

/// How many ciphertext bytes the chunk attempt now failing took.
#[derive(Default)]
struct ChunkRead {
    /// The bytes taken since the attempt started, reset at its first read.
    attempt: AtomicUsize,
    /// The bytes the last read left the attempt at, which a seek does not
    /// clear: age's length probe seeks back to where it was before it surfaces
    /// its failure, so only a count kept across that seek survives
    /// (`defra.backup.car.encrypt`).
    last: AtomicUsize,
}

impl ChunkRead {
    /// A new chunk attempt starts: nothing has been taken for it yet.
    fn start(&self) {
        self.attempt.store(0, Ordering::Relaxed);
    }

    /// The attempt took `taken` more ciphertext bytes.
    fn took(&self, taken: usize) {
        let total = self.attempt.fetch_add(taken, Ordering::Relaxed) + taken;
        self.last.store(total, Ordering::Relaxed);
    }

    /// The chunk attempt that failed took a short chunk: the file ends inside
    /// it.
    ///
    /// age flags a chunk last only when the writer finishes: a plaintext that
    /// is an exact multiple of 64 KiB is followed by an empty final chunk, and
    /// every other plaintext ends inside its last chunk. A file cut inside
    /// that last chunk takes fewer than a whole chunk too, and the format
    /// cannot tell the two apart: both are "ends inside its plaintext" here. A
    /// full chunk that does not decrypt is altered ciphertext, and keeps age's
    /// own text (`defra.backup.car.encrypt`).
    fn cut(&self) -> bool {
        // The attempt's own count while it holds one; the last read's, which
        // is the probe's chunk when a seek back cleared the attempt.
        let taken = match self.attempt.load(Ordering::Relaxed) {
            0 => self.last.load(Ordering::Relaxed),
            taken => taken,
        };
        taken > 0 && taken < ENCRYPTED_CHUNK
    }
}

/// Where a decryption's ciphertext is counted, so [`Plain`] can tell a cut
/// final chunk from altered ciphertext.
struct ChunkCounter<R> {
    inner: R,
    chunks: Arc<ChunkRead>,
}

impl<R> Seek for ChunkCounter<R>
where
    R: Read + Seek,
{
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        // A seek re-establishes the reader's state: what the last chunk read
        // said no longer holds. The length probe seeks to the last chunk and
        // reads it whole, so its attempt is counted from here.
        self.chunks.start();
        self.inner.seek(position)
    }
}

impl<R> Read for ChunkCounter<R>
where
    R: Read,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // age asks for a whole chunk at its start and never asks for more, so
        // a full-size request starts a new chunk attempt.
        if buf.len() == ENCRYPTED_CHUNK {
            self.chunks.start();
        }
        let read = self.inner.read(buf)?;
        self.chunks.took(read);
        Ok(read)
    }
}

/// A file's plaintext, decrypted on the blocking pool and taken a piece at a
/// time (`defra.backup.car.encrypt`).
///
/// The file is opened and its header unwrapped before its first piece is
/// read: by [`Self::open`] or by the first [`Self::next`], which is where a
/// file no key opens is refused, before its first block is read. The source is
/// kept until an open succeeds, so a refused open can be tried again; an open
/// dropped mid-job leaves the decryption interrupted, as a dropped read does.
/// Once a reader is open, further opens reuse it.
///
/// A read hands its reader to a blocking job, so a future dropped mid-job
/// cannot get it back. Such a reader is never read again: the next call says
/// the decryption was cut short rather than answering the end of a file
/// nobody reached (`defra.backup.car.encrypt`).
pub struct Decrypted {
    /// The pool the owner gave this decryption, when it has one; without it
    /// each job runs on the process default.
    pool: Option<workers::Pool>,
    /// The file and the keys that open it, until the first piece opens them.
    source: Option<Arc<Source>>,
    /// The reader, between jobs: the job that reads a piece hands it back.
    plain: Option<Plain<std::fs::File>>,
    /// The reader is with a job that may still be running: a call that finds
    /// this set is one whose predecessor was dropped at its await.
    in_job: bool,
    /// The plaintext ended: `next` answered `None`.
    ended: bool,
}

/// Where an encrypted backup is opened from: its path, or an already-open
/// handle whose checked header it was found under.
enum Source {
    Path {
        path: PathBuf,
        identities: Identities,
    },
    File {
        path: PathBuf,
        file: std::fs::File,
        identities: Identities,
    },
}

impl Decrypted {
    /// The file's plaintext length, read from its last chunk alone: age opens
    /// that chunk and no other (`defra.backup.car.encrypt`).
    ///
    /// The reader is left at the plaintext's start, so the pieces that follow
    /// are the whole file: the header was unwrapped once and a passphrase was
    /// derived once.
    pub async fn length(&mut self) -> crate::Result<u64> {
        self.ensure_open().await?;
        let plain = self.take()?;
        let (plain, measured) = self.measure(plain).await?;
        self.plain = Some(plain);
        // `Plain`'s seek names the failure, as its read does: the probe opens
        // the last chunk alone, and the latch `ChunkRead` keeps across age's
        // seek back decides whether that chunk was short
        // (`defra.backup.car.encrypt`).
        let measured = measured.map_err(read_failure)?;
        // A successful rewind puts the reader back at the start, so a
        // previously exhausted reader reads again. A failed measure keeps the
        // prior end state.
        self.ended = false;
        Ok(measured)
    }

    /// Opens the file and unwraps its age header, so an identity that cannot
    /// open the archive is refused before the caller starts an import. The
    /// same reader is reused by later reads.
    pub async fn open(&mut self) -> crate::Result<()> {
        self.ensure_open().await
    }

    /// The next plaintext piece, `None` at the file's end.
    pub async fn next(&mut self) -> crate::Result<Option<Vec<u8>>> {
        self.ensure_open().await?;
        if self.ended {
            return Ok(None);
        }
        let plain = self.take()?;
        let (plain, read) = self.read(plain).await?;
        match read {
            // The reader comes back even at the file's end: the plaintext
            // ended, which is not the same as never having had a reader.
            Ok(piece) if piece.is_empty() => {
                self.ended = true;
                self.plain = Some(plain);
                Ok(None)
            }
            Ok(piece) => {
                self.plain = Some(plain);
                Ok(Some(piece))
            }
            Err(error) => Err(read_failure(error)),
        }
    }

    /// The reader for one job, or the refusal of a call whose predecessor was
    /// dropped while its job held it.
    fn take(&mut self) -> crate::Result<Plain<std::fs::File>> {
        if self.in_job {
            return Err(interrupted());
        }
        self.plain.take().ok_or_else(interrupted)
    }

    /// Measures `plain`'s length on the blocking pool, handing the reader back.
    async fn measure(
        &mut self,
        plain: Plain<std::fs::File>,
    ) -> crate::Result<(Plain<std::fs::File>, io::Result<u64>)> {
        self.in_job = true;
        let measured = on_blocking_pool(self.pool.as_ref(), move || {
            let mut plain = plain;
            let measured = plain
                .seek(io::SeekFrom::End(0))
                .and_then(|length| plain.seek(io::SeekFrom::Start(0)).map(|_| length));
            (plain, measured)
        })
        .await;
        match measured {
            Ok(measured) => {
                self.in_job = false;
                Ok(measured)
            }
            // The reader went with the job: it can never be read again, so
            // every later call refuses rather than reporting an end.
            Err(error) => Err(error),
        }
    }

    /// Reads one plaintext piece of `plain` on the blocking pool, handing the
    /// reader back.
    async fn read(
        &mut self,
        plain: Plain<std::fs::File>,
    ) -> crate::Result<(Plain<std::fs::File>, io::Result<Vec<u8>>)> {
        self.in_job = true;
        let read = on_blocking_pool(self.pool.as_ref(), move || {
            let mut plain = plain;
            let mut piece = vec![0; READ_BYTES];
            let read = plain.read(&mut piece);
            let piece = read.map(|read| {
                piece.truncate(read);
                piece
            });
            (plain, piece)
        })
        .await;
        match read {
            Ok(read) => {
                self.in_job = false;
                Ok(read)
            }
            Err(error) => Err(error),
        }
    }

    /// Opens the file and unwraps its header, once: the first piece, the
    /// length, or an explicit [`Self::open`] opens it, and later calls reuse
    /// the reader. A failed or dropped open keeps the source for a later
    /// call, and a decryption with neither a reader nor a source refuses
    /// rather than reporting an open.
    async fn ensure_open(&mut self) -> crate::Result<()> {
        if self.plain.is_some() {
            return Ok(());
        }
        if self.in_job {
            return Err(interrupted());
        }
        let Some(source) = self.source.as_ref() else {
            return Err(interrupted());
        };
        let source = Arc::clone(source);
        self.in_job = true;
        let opened = on_blocking_pool(self.pool.as_ref(), move || match source.as_ref() {
            Source::Path { path, identities } => {
                let file = std::fs::File::open(path).map_err(|error| {
                    BackupError::Corrupt(format!("failed to read {}: {error}", path.display()))
                })?;
                identities.open(file)
            }
            Source::File {
                path,
                file,
                identities,
            } => {
                let mut file = file.try_clone().map_err(|error| {
                    BackupError::Corrupt(format!("failed to read {}: {error}", path.display()))
                })?;
                file.seek(io::SeekFrom::Start(0)).map_err(|error| {
                    BackupError::Corrupt(format!("failed to read {}: {error}", path.display()))
                })?;
                identities.open(file)
            }
        })
        .await;
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.in_job = false;
                return Err(error);
            }
        };
        self.in_job = false;
        let plain = opened?;
        self.plain = Some(plain);
        self.source = None;
        Ok(())
    }
}

/// The job [`on_blocking_pool`] runs: one piece of a file's plaintext or
/// ciphertext, and whatever it hands back.
trait OnBlockingPoolCallback<T>: FnOnce() -> T + Send + 'static {}

impl<F, T> OnBlockingPoolCallback<T> for F where F: FnOnce() -> T + Send + 'static {}

/// Runs `job` on one of `pool`'s blocking threads (or the process default
/// pool's without one), off the task that waits for it, and answers what it
/// made.
///
/// The data path owns no runtime: the work runs on the workspace's pool, the
/// owner's own when it has one.
async fn on_blocking_pool<F, T>(pool: Option<&workers::Pool>, job: F) -> crate::Result<T>
where
    F: OnBlockingPoolCallback<T>,
    T: Send + 'static,
{
    let pool = match pool {
        Some(pool) => pool.clone(),
        None => workers::default_pool().map_err(|error| crypt_failure(&error))?,
    };
    let task = pool
        .spawn_blocking(job)
        .await
        .map_err(|error| crypt_failure(&error))?;
    task.await.map_err(|error| crypt_failure(&error))
}

/// The refusal a decryption gives once a read of it was dropped while its
/// blocking job held the reader: the plaintext was not read to its end, and
/// saying it was would let a truncated file pass as whole
/// (`defra.backup.car.encrypt`).
fn interrupted() -> crate::Error {
    BackupError::CryptInterrupted.into()
}

/// The refusal a read of the file's plaintext gives: a file that ends inside
/// its plaintext is truncated, anything else is age's own text.
fn read_failure(error: io::Error) -> crate::Error {
    let refusal = match error.kind() {
        io::ErrorKind::UnexpectedEof => BackupError::CryptTruncated,
        _ => BackupError::Crypt(error.to_string()),
    };
    refusal.into()
}

/// The refusal a pool that could not run a job gives: its own text, never a
/// key.
fn crypt_failure(error: &workers::Error) -> crate::Error {
    BackupError::Crypt(format!("failed to run the backup's encryption: {error}")).into()
}

/// Decrypts the file at `path` with `identities` on `pool`'s blocking threads
/// (the process default pool without one), a piece at a time.
///
/// Nothing is read here: the first [`Decrypted::next`] opens the file and its
/// header, so a file no identity opens is refused there.
pub fn decrypt(pool: Option<&workers::Pool>, path: PathBuf, identities: Identities) -> Decrypted {
    Decrypted {
        pool: pool.cloned(),
        source: Some(Arc::new(Source::Path { path, identities })),
        plain: None,
        in_job: false,
        ended: false,
    }
}

/// Decrypts an already-open backup file through `identities`, a piece at a
/// time, as [`decrypt`] does for a path: the file is read from its start on
/// the blocking pool and its header unwrapped by the first read.
pub(crate) fn decrypt_file(
    pool: Option<&workers::Pool>,
    path: PathBuf,
    file: std::fs::File,
    identities: Identities,
) -> Decrypted {
    Decrypted {
        pool: pool.cloned(),
        source: Some(Arc::new(Source::File {
            path,
            file,
            identities,
        })),
        plain: None,
        in_job: false,
        ended: false,
    }
}

/// A file's ciphertext, written as its plaintext arrives
/// (`defra.backup.car.encrypt`).
///
/// The caller writes plaintext pieces and takes the ciphertext each write
/// finished: what is held is age's own 64 KiB payload chunk and the piece
/// being written, never the file.
pub struct Encrypted {
    /// The pool the owner gave this encryption, when it has one; without it
    /// each job runs on the process default.
    pool: Option<workers::Pool>,
    /// The age stream, between jobs: the job that writes to it hands it back.
    stream: Option<StreamWriter<ChunkSink>>,
    /// Where its ciphertext waits to be taken, after each job.
    sink: std::sync::Arc<SegQueue<Vec<u8>>>,
}

impl Encrypted {
    /// Encrypts the plaintext written next, and answers the ciphertext it
    /// completed, empty until a payload chunk fills.
    pub async fn write(&mut self, plaintext: Vec<u8>) -> crate::Result<Vec<u8>> {
        let Some(stream) = self.stream.take() else {
            return Err(
                BackupError::Crypt("the encryptor ended before its file did".to_owned()).into(),
            );
        };
        let (stream, written) = on_blocking_pool(self.pool.as_ref(), move || {
            let mut stream = stream;
            let written = stream.write_all(&plaintext);
            (stream, written)
        })
        .await?;
        written.map_err(|error| BackupError::Crypt(error.to_string()))?;
        self.stream = Some(stream);
        Ok(self.drain())
    }

    /// Finishes the file: its last chunk and its final tag.
    pub async fn finish(self) -> crate::Result<Vec<u8>> {
        let Self {
            pool,
            stream: Some(stream),
            sink,
        } = self
        else {
            return Err(
                BackupError::Crypt("the encryptor ended before its file did".to_owned()).into(),
            );
        };
        let finished = on_blocking_pool(pool.as_ref(), move || stream.finish()).await?;
        // As in [`Self::write`], what the job wrote is taken before its
        // failure is answered.
        let bytes = drain(&sink);
        finished.map_err(|error| BackupError::Crypt(error.to_string()))?;
        Ok(bytes)
    }

    /// Every chunk of ciphertext its last job wrote.
    fn drain(&self) -> Vec<u8> {
        drain(&self.sink)
    }
}

/// Every chunk of ciphertext `sink` holds, as one piece.
fn drain(sink: &SegQueue<Vec<u8>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some(piece) = sink.pop() {
        bytes.extend_from_slice(&piece);
    }
    bytes.shrink_to_fit();
    bytes
}

/// Where the encryptor's ciphertext goes: a queue the file's owner drains
/// after each job, so a job writes no more than age's own chunk.
struct ChunkSink(std::sync::Arc<SegQueue<Vec<u8>>>);

impl Write for ChunkSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Encrypts plaintext written to it as `cipher` asks, on `pool`'s blocking
/// threads (the process default pool without one).
///
/// The age header is written by the first job, before this returns, so a
/// cipher age refuses, or a passphrase age cannot take, is refused with
/// nothing written.
pub async fn encrypt(pool: Option<&workers::Pool>, cipher: &Cipher) -> crate::Result<Encrypted> {
    let cipher = cipher.clone();
    let (stream, sink) = on_blocking_pool(pool, move || {
        let sink = std::sync::Arc::new(SegQueue::new());
        let stream = cipher.encryptor().and_then(|encryptor| {
            encryptor
                .wrap_output(ChunkSink(sink.clone()))
                .map_err(|error| BackupError::Crypt(error.to_string()))
        });
        (stream, sink)
    })
    .await?;
    Ok(Encrypted {
        pool: pool.cloned(),
        stream: Some(stream?),
        sink,
    })
}

/// The whole of `plaintext` under `cipher`: for a test or a small file.
pub async fn encrypt_all(
    pool: Option<&workers::Pool>,
    cipher: &Cipher,
    plaintext: Vec<u8>,
) -> crate::Result<Vec<u8>> {
    let mut file = encrypt(pool, cipher).await?;
    let mut bytes = file.write(plaintext).await?;
    bytes.extend_from_slice(&file.finish().await?);
    Ok(bytes)
}

/// The whole of `ciphertext`, held in memory, read back with `identities`.
pub fn decrypt_all(identities: &Identities, ciphertext: &[u8]) -> crate::Result<Vec<u8>> {
    let mut plain = identities.open(io::Cursor::new(ciphertext))?;
    let mut plaintext = Vec::new();
    plain.read_to_end(&mut plaintext).map_err(read_failure)?;
    Ok(plaintext)
}
