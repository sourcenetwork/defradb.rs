//! The node's peer seeds: independent 32-byte Ed25519 and ML-DSA-65 seeds.

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use zeroize::Zeroizing;

use super::{Error, Result};

/// The two independent seeds that make up a hybrid pinc identity.
#[derive(Clone, PartialEq, Eq)]
pub struct PeerSeeds {
    ed25519: Zeroizing<[u8; 32]>,
    ml_dsa: Zeroizing<[u8; 32]>,
}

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
/// created with both seeds, owner-only (0o600 on Unix). `None` returns
/// ephemeral seeds without touching disk.
#[cfg(not(target_arch = "wasm32"))]
pub async fn load_or_generate_seeds(path: Option<&Path>) -> Result<PeerSeeds> {
    fn fail(operation: &'static str, path: &Path, source: std::io::Error) -> Error {
        Error::SeedIo {
            operation,
            path: path.to_owned(),
            source,
        }
    }

    match path {
        Some(path) if path.exists() => {
            let bytes = Zeroizing::new(
                nuclei::fs::read(path)
                    .await
                    .map_err(|error| fail("failed to read peer key", path, error))?,
            );
            match bytes.as_slice() {
                bytes if bytes.len() == 32 => {
                    let ed25519 = Zeroizing::new(bytes.try_into().expect("checked length"));
                    let ml_dsa = generate_ml_dsa_seed()?;
                    let seeds = PeerSeeds::new(ed25519, ml_dsa);
                    write_seeds(path, &seeds).await?;
                    Ok(seeds)
                }
                bytes if bytes.len() == 64 => {
                    let (ed, ml) = bytes.split_at(32);
                    Ok(PeerSeeds::new(
                        Zeroizing::new(ed.try_into().expect("checked half length")),
                        Zeroizing::new(ml.try_into().expect("checked half length")),
                    ))
                }
                _ => Err(p2p::Error::SecretKey(
                    "peer key file must contain exactly 32 or 64 bytes".into(),
                )
                .into()),
            }
        }
        Some(path) => {
            let seeds = PeerSeeds::generate()?;
            write_seeds(path, &seeds).await?;
            Ok(seeds)
        }
        None => PeerSeeds::generate(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn write_seeds(path: &Path, seeds: &PeerSeeds) -> Result<()> {
    fn fail(operation: &'static str, path: &Path, source: std::io::Error) -> Error {
        Error::SeedIo {
            operation,
            path: path.to_owned(),
            source,
        }
    }

    if let Some(parent) = path.parent() {
        nuclei::fs::create_dir_all(parent)
            .await
            .map_err(|error| fail("failed to create peer key directory", parent, error))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    match nuclei::fs::remove_file(&tmp).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(fail("failed to remove stale peer key", &tmp, error));
        }
        _ => {}
    }
    let mut options = nuclei::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options
        .open(&tmp)
        .await
        .map_err(|error| fail("failed to create peer key", &tmp, error))?;
    let mut bytes = Zeroizing::new([0u8; 64]);
    bytes[..32].copy_from_slice(seeds.ed25519.as_slice());
    bytes[32..].copy_from_slice(seeds.ml_dsa.as_slice());
    let (written, mut buf) = file.write_owned(bytes.to_vec()).await;
    zeroize::Zeroize::zeroize(&mut buf);
    match written.map_err(|error| fail("failed to write peer key", &tmp, error))? {
        64 => {}
        n => {
            return Err(p2p::Error::SecretKey(format!(
                "short write of peer key '{}': {n} of 64 bytes",
                tmp.display()
            ))
            .into())
        }
    }
    file.sync_all()
        .await
        .map_err(|error| fail("failed to sync peer key", &tmp, error))?;
    drop(file);
    nuclei::fs::rename(&tmp, path)
        .await
        .map_err(|error| fail("failed to write peer key", path, error))?;
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{load_or_generate_seeds, PeerSeeds};

    #[test]
    #[mantra_macros::req_test("defra.cli.hub")]
    fn a_new_key_file_is_owner_only_and_reloads_both_seeds() {
        let dir = std::env::temp_dir().join(format!("pinc-seeds-{}", std::process::id()));
        let path = dir.join("nested").join("peer.key");
        let _ = std::fs::remove_dir_all(&dir);
        let reload = path.clone();
        let (first, again) = workers::block_on(edge::testing::edge().spawn(async move {
            let first = load_or_generate_seeds(Some(&reload)).await.unwrap();
            let again = load_or_generate_seeds(Some(&reload)).await.unwrap();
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
        assert!(!dir.join("nested").join("peer.key.tmp").exists());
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
        let (first, again) = workers::block_on(edge::testing::edge().spawn(async move {
            let first = load_or_generate_seeds(Some(&reload)).await.unwrap();
            let again = load_or_generate_seeds(Some(&reload)).await.unwrap();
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
    fn generated_seeds_have_independent_halves() {
        let seeds = PeerSeeds::generate().unwrap();
        assert_ne!(seeds.ed25519().as_slice(), seeds.ml_dsa().as_slice());
    }
}
