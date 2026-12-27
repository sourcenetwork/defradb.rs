//! The node's peer seeds: independent 32-byte Ed25519 and ML-DSA-65 seeds.

#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::{Error, Result};

/// The two independent seeds that make up a hybrid pinc identity.
#[derive(Clone)]
pub struct PeerSeeds {
    ed25519: Zeroizing<[u8; 32]>,
    ml_dsa: Zeroizing<[u8; 32]>,
}

/// Compares both secret halves in constant time.
impl PartialEq for PeerSeeds {
    fn eq(&self, other: &Self) -> bool {
        (self.ed25519.ct_eq(&*other.ed25519) & self.ml_dsa.ct_eq(&*other.ml_dsa)).into()
    }
}

impl Eq for PeerSeeds {}

impl PeerSeeds {
    /// Pair two independently generated zeroizing seed buffers.
    pub fn new(ed25519: Zeroizing<[u8; 32]>, ml_dsa: Zeroizing<[u8; 32]>) -> Self {
        Self { ed25519, ml_dsa }
    }

    /// Generate two independent random seeds.
    pub fn generate() -> Result<Self> {
        Ok(Self {
            ed25519: generate_ed25519_seed()?,
            ml_dsa: generate_ml_dsa_seed()?,
        })
    }

    /// Pair two independently generated seed arrays.
    pub fn from_arrays(ed25519: [u8; 32], ml_dsa: [u8; 32]) -> Self {
        Self::new(Zeroizing::new(ed25519), Zeroizing::new(ml_dsa))
    }

    /// The Ed25519 seed half.
    pub fn ed25519(&self) -> &Zeroizing<[u8; 32]> {
        &self.ed25519
    }

    /// The ML-DSA-65 seed half.
    pub fn ml_dsa(&self) -> &Zeroizing<[u8; 32]> {
        &self.ml_dsa
    }
}

impl std::fmt::Debug for PeerSeeds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PeerSeeds(<redacted>)")
    }
}

/// A fresh Ed25519 seed.
pub fn generate_ed25519_seed() -> Result<Zeroizing<[u8; 32]>> {
    let key = crypto::generate_ed25519().map_err(Error::GenerateSeed)?;
    Ok(Zeroizing::new(key.underlying().to_bytes()))
}

/// A fresh ML-DSA-65 signing seed.
pub fn generate_ml_dsa_seed() -> Result<Zeroizing<[u8; 32]>> {
    use crypto::KeyType;

    let key = crypto::generate_key(KeyType::MlDsa65).map_err(Error::GenerateSeed)?;
    let seed: [u8; 32] = key.raw().try_into().map_err(|_| {
        Error::GenerateSeed(crypto::error::crypto_error(
            "ML-DSA-65 private key did not expose a 32-byte seed",
        ))
    })?;
    Ok(Zeroizing::new(seed))
}

/// Load both seeds from the file at `path`, or generate and persist them.
///
/// A 64-byte file holds the Ed25519 seed followed by the ML-DSA-65 seed. A
/// legacy 32-byte file is read as its Ed25519 seed, gets a new independent
/// ML-DSA-65 seed, and is atomically rewritten as 64 bytes. A missing file is
/// created with both seeds. A file this writes is owner-only (0o600 on Unix),
/// and a symbolic link is followed, never replaced. `None` returns ephemeral
/// seeds without touching disk.
///
/// Starts racing on one path all return the pair the file ends up holding
/// (`proofs/tla/PeerKeyFileUpgrade.tla`).
#[cfg(not(target_arch = "wasm32"))]
pub async fn load_or_generate_seeds(edge: &edge::Edge, path: Option<&Path>) -> Result<PeerSeeds> {
    let Some(path) = path else {
        return PeerSeeds::generate();
    };
    let named = path.to_owned();
    // Another start may hold the lock, so the wait is on a blocking thread.
    edge.spawn_blocking(move || load_or_generate_file(&named))
        .await
        .map_err(Error::SeedTask)?
}

#[cfg(not(target_arch = "wasm32"))]
fn seed_io(operation: &'static str, path: &Path, source: std::io::Error) -> Error {
    Error::SeedIo {
        operation,
        path: path.to_owned(),
        source,
    }
}

/// What a peer key file holds.
#[cfg(not(target_arch = "wasm32"))]
enum KeyFile {
    Pair(PeerSeeds),
    LegacyEd25519(Zeroizing<[u8; 32]>),
    Missing,
}

#[cfg(not(target_arch = "wasm32"))]
fn load_or_generate_file(path: &Path) -> Result<PeerSeeds> {
    let path = &match std::fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(seed_io("failed to read peer key", path, error)),
    };
    if let KeyFile::Pair(seeds) = read_key_file(path)? {
        return Ok(seeds);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| seed_io("failed to create peer key directory", parent, error))?;
    }
    // The lock file stays: removing it would let a waiter and a newcomer hold
    // locks on two different files. The read before it decided nothing.
    let _lock = lock_beside(path)?;
    let seeds = match read_key_file(path)? {
        KeyFile::Pair(seeds) => return Ok(seeds),
        KeyFile::LegacyEd25519(ed25519) => PeerSeeds::new(ed25519, generate_ml_dsa_seed()?),
        KeyFile::Missing => PeerSeeds::generate()?,
    };
    write_key_file(path, &seeds)?;
    Ok(seeds)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_key_file(path: &Path) -> Result<KeyFile> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(KeyFile::Missing),
        Err(error) => return Err(seed_io("failed to read peer key", path, error)),
    };
    let half = |range: std::ops::Range<usize>| {
        let mut half = Zeroizing::new([0u8; 32]);
        half.copy_from_slice(&bytes[range]);
        half
    };
    match bytes.len() {
        32 => Ok(KeyFile::LegacyEd25519(half(0..32))),
        64 => Ok(KeyFile::Pair(PeerSeeds::new(half(0..32), half(32..64)))),
        _ => Err(
            p2p::Error::SecretKey("peer key file must contain exactly 32 or 64 bytes".into())
                .into(),
        ),
    }
}

/// `path` with `suffix` after its whole file name.
#[cfg(not(target_arch = "wasm32"))]
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The exclusive lock that starts creating or upgrading `path` take in turn,
/// held until the file is dropped.
#[cfg(not(target_arch = "wasm32"))]
fn lock_beside(path: &Path) -> Result<File> {
    let lock = beside(path, ".lock");
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|error| seed_io("failed to lock peer key", &lock, error))
}

/// Put the 64-byte file at `path` in one rename, from a temporary file only
/// this call names.
#[cfg(not(target_arch = "wasm32"))]
fn write_key_file(path: &Path, seeds: &PeerSeeds) -> Result<()> {
    let tmp = beside(path, &format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut bytes = Zeroizing::new([0u8; 64]);
    bytes[..32].copy_from_slice(seeds.ed25519.as_slice());
    bytes[32..].copy_from_slice(seeds.ml_dsa.as_slice());

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&tmp)
        .map_err(|error| seed_io("failed to create peer key", &tmp, error))?;
    let written = (|| {
        // The umask may have taken the owner's bits from the mode above.
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        file.write_all(bytes.as_slice())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    written.map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        seed_io("failed to write peer key", path, error)
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{load_or_generate_seeds, PeerSeeds};
    use std::path::{Path, PathBuf};

    fn fresh_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Loads `path` from `starts` tasks at once.
    fn load(path: &Path, starts: usize) -> Vec<crate::Result<PeerSeeds>> {
        let path = path.to_owned();
        let edge = edge::testing::edge();
        workers::block_on(edge.clone().spawn(async move {
            let loads = (0..starts).map(|_| load_or_generate_seeds(&edge, Some(&path)));
            futures::future::join_all(loads).await
        }))
        .expect("the test thread waits")
        .expect("the test body runs to its end")
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub")]
    fn a_new_key_file_is_owner_only_and_reloads_both_seeds() {
        let dir = std::env::temp_dir().join(format!("pinc-seeds-{}", std::process::id()));
        let path = dir.join("nested").join("peer.key");
        let _ = std::fs::remove_dir_all(&dir);
        let reload = path.clone();
        let edge = edge::testing::edge();
        let (first, again) = workers::block_on(edge.clone().spawn(async move {
            let first = load_or_generate_seeds(&edge, Some(&reload)).await.unwrap();
            let again = load_or_generate_seeds(&edge, Some(&reload)).await.unwrap();
            (first, again)
        }))
        .expect("the test thread waits")
        .expect("the test body runs to its end");
        assert_eq!(first, again);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[..32], first.ed25519().as_slice());
        assert_eq!(&bytes[32..], first.ml_dsa().as_slice());
        assert_ne!(first.ed25519().as_slice(), first.ml_dsa().as_slice());
        assert_eq!(
            leftovers(&dir.join("nested")),
            ["peer.key", "peer.key.lock"]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub")]
    fn a_legacy_ed25519_file_gets_one_independent_ml_dsa_seed() {
        let dir = std::env::temp_dir().join(format!("pinc-legacy-seeds-{}", std::process::id()));
        let path = dir.join("hub.key");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, [7u8; 32]).unwrap();
        let reload = path.clone();
        let edge = edge::testing::edge();
        let (first, again) = workers::block_on(edge.clone().spawn(async move {
            let first = load_or_generate_seeds(&edge, Some(&reload)).await.unwrap();
            let again = load_or_generate_seeds(&edge, Some(&reload)).await.unwrap();
            (first, again)
        }))
        .expect("the test thread waits")
        .expect("the test body runs to its end");
        assert_eq!(first.ed25519().as_slice(), &[7u8; 32]);
        assert_eq!(first, again);
        assert_eq!(std::fs::read(&path).unwrap().len(), 64);
        assert_ne!(first.ml_dsa().as_slice(), first.ed25519().as_slice());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
    fn racing_starts_all_return_the_pair_the_file_keeps() {
        for legacy in [true, false] {
            let dir = fresh_dir(&format!("pinc-racing-seeds-{legacy}"));
            let path = dir.join("hub.key");
            if legacy {
                std::fs::write(&path, [7u8; 32]).unwrap();
            }
            let loaded = load(&path, 16);
            let stored = std::fs::read(&path).unwrap();
            assert_eq!(stored.len(), 64);
            for seeds in loaded {
                let seeds = seeds.unwrap();
                assert_eq!(seeds.ed25519().as_slice(), &stored[..32]);
                assert_eq!(seeds.ml_dsa().as_slice(), &stored[32..]);
            }
            assert_eq!(leftovers(&dir), ["hub.key", "hub.key.lock"]);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    #[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
    fn a_legacy_file_behind_a_symbolic_link_is_upgraded_in_place() {
        let dir = fresh_dir("pinc-linked-seeds");
        let (target, link) = (dir.join("real.key"), dir.join("hub.key"));
        std::fs::write(&target, [7u8; 32]).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let through_link = load(&link, 1).remove(0).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(&target).unwrap().len(), 64);
        assert_eq!(load(&target, 1).remove(0).unwrap(), through_link);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_upgrade_leaves_other_files_alone() {
        let dir = fresh_dir("pinc-neighbour-seeds");
        let path = dir.join("hub.key");
        std::fs::write(&path, [7u8; 32]).unwrap();
        for neighbour in ["hub.key.tmp", "hub.key.lock"] {
            std::fs::write(dir.join(neighbour), b"someone else's").unwrap();
        }
        load(&path, 1).remove(0).unwrap();
        for neighbour in ["hub.key.tmp", "hub.key.lock"] {
            assert_eq!(
                std::fs::read(dir.join(neighbour)).unwrap(),
                b"someone else's"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_key_file_of_another_length_is_refused_and_kept() {
        let dir = fresh_dir("pinc-wrong-length-seeds");
        let path = dir.join("hub.key");
        for length in [0, 31, 33, 63, 65] {
            std::fs::write(&path, vec![7u8; length]).unwrap();
            let error = load(&path, 1).remove(0).unwrap_err().to_string();
            assert!(
                error.contains("peer key file must contain exactly 32 or 64 bytes"),
                "{length} bytes: {error}"
            );
            assert_eq!(std::fs::read(&path).unwrap().len(), length);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn seeds_are_equal_only_when_both_halves_are() {
        let seeds = PeerSeeds::from_arrays([1; 32], [2; 32]);
        assert_eq!(seeds, PeerSeeds::from_arrays([1; 32], [2; 32]));
        assert_ne!(seeds, PeerSeeds::from_arrays([1; 32], [3; 32]));
        assert_ne!(seeds, PeerSeeds::from_arrays([3; 32], [2; 32]));
    }

    #[test]
    fn generated_seeds_have_independent_halves() {
        let seeds = PeerSeeds::generate().unwrap();
        assert_ne!(seeds.ed25519().as_slice(), seeds.ml_dsa().as_slice());
    }
}
