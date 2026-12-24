//! TLS over nuclei streams, with rustls and hybrid key exchange.
//!
//! The provider is chosen explicitly everywhere: another part of the binary
//! may enable a different one in the same process.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use edge::Edge;
use regolith::sync::{Lazy, Notify, OnceCell};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::RootCertStore;
#[cfg(any(test, feature = "connect"))]
use rustls::SupportedProtocolVersion;

pub use futures_rustls::client::TlsStream as ClientTlsStream;
pub use futures_rustls::server::TlsStream as ServerTlsStream;
pub use futures_rustls::{TlsAcceptor, TlsConnector};
pub use rustls::pki_types::ServerName;
pub use rustls::{ClientConfig, ServerConfig};

/// Why a TLS configuration could not be built.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    #[error("invalid certificate: {0}")]
    Certificate(String),
    #[error("invalid PEM certificate: {0}")]
    Pem(#[source] Arc<rustls::pki_types::pem::Error>),
    #[error("no TLS version satisfies the minimum and maximum asked for")]
    NoVersion,
    #[error("invalid TLS configuration: {0}")]
    Config(String),
    #[error("could not start the system root certificate loader: {0}")]
    RootLoaderSpawn(#[source] Arc<std::io::Error>),
    #[error("the system root certificate loader panicked")]
    RootLoaderPanicked,
    #[error("{0}")]
    Io(String),
}

/// A TLS protocol version a client can be held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Version {
    Tls12,
    Tls13,
}

/// A root certificate a client trusts besides the system's.
#[derive(Debug, Clone)]
pub struct Certificate(
    #[cfg_attr(not(any(test, feature = "connect")), allow(dead_code))] CertificateDer<'static>,
);

impl Certificate {
    pub fn from_der(der: &[u8]) -> crate::Result<Self> {
        Ok(Self(CertificateDer::from(der.to_vec())))
    }

    /// Parses every PEM-encoded certificate in `pem` using
    /// `rustls_pki_types::pem::PemObject::pem_slice_iter`.
    ///
    /// Non-PEM text and valid non-certificate PEM sections are skipped; an
    /// empty vector is returned when `pem` contains no certificate blocks.
    /// PEM parsing errors reported by `pem_slice_iter` return [`TlsError::Pem`].
    pub fn from_pem_bundle(pem: &[u8]) -> crate::Result<Vec<Self>> {
        let mut certificates = Vec::new();
        for item in CertificateDer::pem_slice_iter(pem) {
            let der = item.map_err(|error| TlsError::Pem(Arc::new(error)))?;
            certificates.push(Self(der));
        }
        Ok(certificates)
    }
}

/// The provider every configuration here uses. rustls prefers the hybrid
/// X25519MLKEM768 group for TLS 1.3 and still accepts classical peers.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// What a client's TLS configuration is built from.
#[cfg(any(test, feature = "connect"))]
#[derive(Debug, Clone)]
pub(crate) struct ClientTls {
    pub(crate) system_roots: bool,
    pub(crate) roots: Vec<Certificate>,
    pub(crate) min: Option<Version>,
    pub(crate) max: Option<Version>,
    pub(crate) alpn: Vec<Vec<u8>>,
}

#[cfg(any(test, feature = "connect"))]
impl Default for ClientTls {
    fn default() -> Self {
        Self {
            system_roots: true,
            roots: Vec::new(),
            min: None,
            max: None,
            #[cfg(feature = "http2")]
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            #[cfg(not(feature = "http2"))]
            alpn: vec![b"http/1.1".to_vec()],
        }
    }
}

/// The process's system root certificates, loaded off the calling thread by
/// one loader at a time across all clients and connections.
static SYSTEM_ROOTS: Lazy<Arc<SystemRootsLoader>> =
    Lazy::new(|| Arc::new(SystemRootsLoader::new()));

/// Starts the background thread that loads the roots, on behalf of one dial.
/// A dial that wins the loader election calls it once; returning an error
/// fails that dial and frees the slot for the next one.
trait RootLoaderSpawn: FnMut(Arc<SystemRootsLoader>) -> std::io::Result<()> {}

impl<CallbackImplementation> RootLoaderSpawn for CallbackImplementation where
    CallbackImplementation: FnMut(Arc<SystemRootsLoader>) -> std::io::Result<()> + ?Sized
{
}

/// Loads the root store on the loader thread: the OS certificate read in
/// production, a stand-in in a test.
trait RootStoreLoad: FnOnce() -> RootCertStore + Send + 'static {}

impl<CallbackImplementation> RootStoreLoad for CallbackImplementation where
    CallbackImplementation: FnOnce() -> RootCertStore + Send + 'static
{
}

/// Single-flight loader for the OS root certificate store
/// (proofs/tla/SystemRootsLoader.tla, proofs/lean/SystemRootsLoader.lean).
///
/// One `"net-tls-roots"` OS thread loads the store while concurrent TLS dials
/// across any number of [`LazyTls`] instances suspend on `changed`. Only a
/// loaded store is cached. A panicking loader releases `loading` and wakes
/// its waiters, which fail with [`TlsError::RootLoaderPanicked`] unless a
/// later load stored the roots before they woke, in which case they return
/// those. A thread-spawn failure fails only the dial that tried to spawn;
/// it releases `loading` and wakes the waiters, and one of them starts the
/// next load. Each dial starts at most one load, so a loader that keeps
/// panicking cannot make its waiters spawn thread after thread.
struct SystemRootsLoader {
    roots: OnceCell<Arc<RootCertStore>>,
    loading: AtomicBool,
    /// How many loader threads have panicked, so a waiter can tell the load
    /// it waited on ended without roots.
    panics: AtomicUsize,
    changed: Notify,
}

impl SystemRootsLoader {
    fn new() -> Self {
        Self {
            roots: OnceCell::new(),
            loading: AtomicBool::new(false),
            panics: AtomicUsize::new(0),
            changed: Notify::new(),
        }
    }

    async fn get_with<S>(self: &Arc<Self>, mut spawn: S) -> Result<Arc<RootCertStore>, TlsError>
    where
        S: RootLoaderSpawn,
    {
        let panics = self.panics.load(Ordering::Acquire);
        loop {
            if let Some(roots) = self.roots.get() {
                return Ok(Arc::clone(roots));
            }
            let notified = self.changed.notified();
            if let Some(roots) = self.roots.get() {
                return Ok(Arc::clone(roots));
            }
            // A load panicked since this call began: fail with it.
            if self.panics.load(Ordering::Acquire) != panics {
                return Err(TlsError::RootLoaderPanicked);
            }
            if self
                .loading
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                // A load that panicked after the check above is what freed
                // `loading` for this CAS (`fail` counts before it releases):
                // fail with it and hand the slot back rather than load again.
                if self.panics.load(Ordering::Acquire) != panics {
                    self.loading.store(false, Ordering::Release);
                    self.changed.notify_waiters();
                    return Err(TlsError::RootLoaderPanicked);
                }
                if let Err(error) = spawn(Arc::clone(self)) {
                    self.loading.store(false, Ordering::Release);
                    self.changed.notify_waiters();
                    return Err(TlsError::RootLoaderSpawn(Arc::new(error)));
                }
            }
            if let Some(roots) = self.roots.get() {
                return Ok(Arc::clone(roots));
            }
            notified.await;
        }
    }

    fn finish(&self, roots: RootCertStore) {
        let _ = self.roots.set(Arc::new(roots));
        // Keep `loading` set once a loader thread completes so a concurrent
        // caller that passed the earlier `roots.get()` check cannot win the
        // CAS and spawn a second loader thread.
        self.changed.notify_waiters();
    }

    /// The loader thread panicked: count it before releasing `loading`, so
    /// every waiter woken here returns the failure instead of loading again.
    fn fail(&self) {
        self.panics.fetch_add(1, Ordering::AcqRel);
        self.loading.store(false, Ordering::Release);
        self.changed.notify_waiters();
    }
}

/// Starts the thread that runs `load` and hands its store, or its panic, to
/// `loader`.
fn spawn_loader_thread<L>(loader: Arc<SystemRootsLoader>, load: L) -> std::io::Result<()>
where
    L: RootStoreLoad,
{
    std::thread::Builder::new()
        .name("net-tls-roots".to_string())
        .spawn(
            move || match std::panic::catch_unwind(std::panic::AssertUnwindSafe(load)) {
                Ok(roots) => loader.finish(roots),
                Err(_) => loader.fail(),
            },
        )
        .map(drop)
}

/// The system's roots through the process-wide single-flight loader, off
/// this thread: one loader at a time, as every dial in this module does.
async fn system_roots_async() -> Result<RootCertStore, TlsError> {
    let roots = SYSTEM_ROOTS
        .get_with(|loader| spawn_loader_thread(loader, system_roots))
        .await?;
    Ok((*roots).clone())
}

fn system_roots() -> RootCertStore {
    let found = rustls_native_certs::load_native_certs();
    if let Some(error) = found.errors.first() {
        tracing::warn!(
            unreadable = found.errors.len(),
            %error,
            "some system root certificates could not be read"
        );
    }
    let mut roots = RootCertStore::empty();
    let (added, ignored) = roots.add_parsable_certificates(found.certs);
    tracing::debug!(added, ignored, "system root certificates loaded");
    roots
}

/// A server's TLS certificate chain and key, read from PEM files.
///
/// Invalid or mismatched keys are rejected rather than falling back to
/// plaintext, and the files are read on a blocking thread of `edge` so no
/// network task waits on the disk.
pub async fn server_config_from_pem(
    cert: impl AsRef<Path>,
    key: impl AsRef<Path>,
    edge: &Edge,
) -> crate::Result<Arc<ServerConfig>> {
    let cert = cert.as_ref().to_path_buf();
    let key = key.as_ref().to_path_buf();
    edge.spawn_blocking(move || {
        let certificates = CertificateDer::pem_file_iter(&cert)
            .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>)
            .map_err(|e| TlsError::Io(format!("certificate {}: {e}", cert.display())))?;
        let key = PrivateKeyDer::from_pem_file(&key)
            .map_err(|e| TlsError::Io(format!("private key {}: {e}", key.display())))?;
        ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| TlsError::Config(e.to_string()))
            .and_then(|builder| {
                builder
                    .with_no_client_auth()
                    .with_single_cert(certificates, key)
                    .map_err(|e| TlsError::Config(e.to_string()))
            })
            .map(Arc::new)
    })
    .await
    .map_err(|e| TlsError::Io(e.to_string()))?
    .map_err(Into::into)
}

/// A server's root certificates: the system's, plus `extra` when given.
///
/// The system's roots come from the process-wide loader off this thread, so
/// a caller with a TLS dial in flight never reads the OS store itself.
pub async fn server_roots_with(extra: Option<&Path>) -> crate::Result<RootCertStore> {
    let mut roots = system_roots_async().await?;
    if let Some(path) = extra {
        let certificates = CertificateDer::pem_file_iter(path)
            .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>)
            .map_err(|e| TlsError::Io(format!("certificate {}: {e}", path.display())))?;
        for certificate in certificates {
            roots
                .add(certificate)
                .map_err(|e| TlsError::Certificate(e.to_string()))?;
        }
    }
    Ok(roots)
}

/// A client's TLS configuration for a protocol spoken over a socket
/// directly (`wss://`): the system's roots plus the certificates in
/// `extra_ca`, HTTP/1.1 by ALPN and no proxy.
///
/// As [`server_roots_with`], the system's roots load off this thread.
pub async fn client_config_with(extra_ca: Option<&Path>) -> crate::Result<Arc<ClientConfig>> {
    let mut roots = system_roots_async().await?;
    if let Some(path) = extra_ca {
        let certificates = CertificateDer::pem_file_iter(path)
            .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>)
            .map_err(|e| TlsError::Io(format!("certificate {}: {e}", path.display())))?;
        for certificate in certificates {
            roots
                .add(certificate)
                .map_err(|e| TlsError::Certificate(e.to_string()))?;
        }
    }
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsError::Config(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

#[cfg(any(test, feature = "connect"))]
impl ClientTls {
    /// Checks version bounds and added certificates without loading the system
    /// root store, so plain HTTP builders fail fast on bad TLS settings while
    /// avoiding OS certificate I/O until an HTTPS connection is opened.
    #[cfg(feature = "client")]
    pub(crate) fn validate(&self) -> Result<(), TlsError> {
        if self.versions().is_empty() {
            return Err(TlsError::NoVersion);
        }
        let mut roots = RootCertStore::empty();
        for root in &self.roots {
            roots
                .add(root.0.clone())
                .map_err(|error| TlsError::Certificate(error.to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn config_with_system_roots(
        &self,
        system_roots: Option<Arc<RootCertStore>>,
    ) -> Result<Arc<ClientConfig>, TlsError> {
        let roots: Arc<RootCertStore> = match (system_roots, self.roots.is_empty()) {
            (Some(roots), true) => roots,
            (system_roots, _) => {
                let mut roots = system_roots
                    .map(|store| (*store).clone())
                    .unwrap_or_else(RootCertStore::empty);
                for root in &self.roots {
                    roots
                        .add(root.0.clone())
                        .map_err(|error| TlsError::Certificate(error.to_string()))?;
                }
                Arc::new(roots)
            }
        };
        let versions = self.versions();
        if versions.is_empty() {
            return Err(TlsError::NoVersion);
        }
        let mut config = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&versions)
            .map_err(|error| TlsError::Config(error.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = self.alpn.clone();
        Ok(Arc::new(config))
    }

    fn versions(&self) -> Vec<&'static SupportedProtocolVersion> {
        [
            (Version::Tls12, &rustls::version::TLS12),
            (Version::Tls13, &rustls::version::TLS13),
        ]
        .into_iter()
        .filter(|(version, _)| self.min.is_none_or(|min| *version >= min))
        .filter(|(version, _)| self.max.is_none_or(|max| *version <= max))
        .map(|(_, supported)| supported)
        .collect()
    }
}

#[cfg(any(test, feature = "connect"))]
struct LazyTlsInner {
    spec: ClientTls,
    built: OnceCell<Result<TlsConnector, TlsError>>,
}

/// Builds a client's [`TlsConnector`] on the first TLS dial so plain HTTP
/// clients never pay to load the system root certificates.
#[cfg(any(test, feature = "connect"))]
#[derive(Clone)]
pub(crate) struct LazyTls(Arc<LazyTlsInner>);

#[cfg(any(test, feature = "connect"))]
impl LazyTls {
    pub(crate) fn new(spec: ClientTls) -> Self {
        Self(Arc::new(LazyTlsInner {
            spec,
            built: OnceCell::new(),
        }))
    }

    #[cfg(feature = "connect")]
    pub(crate) async fn get(&self) -> Result<TlsConnector, TlsError> {
        self.get_with(&SYSTEM_ROOTS, |loader| {
            spawn_loader_thread(loader, system_roots)
        })
        .await
    }

    async fn get_with<S>(
        &self,
        roots_loader: &Arc<SystemRootsLoader>,
        spawn: S,
    ) -> Result<TlsConnector, TlsError>
    where
        S: RootLoaderSpawn,
    {
        if let Some(built) = self.0.built.get() {
            return built.clone();
        }
        // Load OS roots through the single process-wide loader before building
        // the connector. A failed load returns before caching in
        // `self.0.built`, so a later dial loads again.
        let system_roots = if self.0.spec.system_roots {
            Some(roots_loader.get_with(spawn).await?)
        } else {
            None
        };
        // One connector per client: concurrent first dials share the one
        // built here instead of each building and parsing its own.
        self.0
            .built
            .get_or_init(async {
                self.0
                    .spec
                    .config_with_system_roots(system_roots)
                    .map(TlsConnector::from)
            })
            .await
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread::ThreadId;
    use std::time::Duration;

    use futures::executor::block_on;
    use futures::future::join_all;
    use regolith::sync::{Event, OnceCell};
    use rustls::{NamedGroup, RootCertStore};

    use super::{spawn_loader_thread, ClientTls, LazyTls, SystemRootsLoader, TlsError};

    const DEADLINE: Duration = Duration::from_secs(10);

    #[test]
    fn provider_prefers_hybrid_key_exchange() {
        let provider = super::provider();
        assert_eq!(
            provider.kx_groups.first().map(|group| group.name()),
            Some(NamedGroup::X25519MLKEM768)
        );
    }

    /// What a stand-in loader waits on before it returns. Dropping the gate
    /// opens it, so a test that fails first never leaves a loader parked.
    struct Gate(Arc<Event>);

    impl Gate {
        fn new() -> Self {
            Self(Arc::new(Event::new()))
        }

        fn event(&self) -> Arc<Event> {
            Arc::clone(&self.0)
        }

        fn open(&self) {
            self.0.set();
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            self.0.set();
        }
    }

    #[test]
    fn system_roots_loader_bounds_concurrent_dials_to_one_thread() {
        let caller = std::thread::current().id();
        let loader = Arc::new(SystemRootsLoader::new());
        let spawns = AtomicUsize::new(0);
        let load_thread: Arc<OnceCell<ThreadId>> = Arc::new(OnceCell::new());
        let gate = Gate::new();
        let clients: Vec<LazyTls> = (0..8).map(|_| LazyTls::new(ClientTls::default())).collect();

        let results = block_on(async {
            let dials = clients.iter().map(|tls| {
                tls.get_with(&loader, |loader| {
                    spawns.fetch_add(1, Ordering::SeqCst);
                    let opened = gate.event();
                    let load_thread = Arc::clone(&load_thread);
                    spawn_loader_thread(loader, move || {
                        let _ = load_thread.set(std::thread::current().id());
                        block_on(opened.wait());
                        RootCertStore::empty()
                    })
                })
            });
            // `join!` polls `join_all(dials)` first, so all 8 dials enter
            // `get_with` and park on `changed` before the second branch
            // opens the gate the single loader thread waits on.
            let (out, ()) = futures::join!(join_all(dials), async { gate.open() });
            out
        });

        assert!(results.iter().all(Result::is_ok));
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "concurrent TLS dials across separate connectors must share one loader thread"
        );
        assert_ne!(
            load_thread.get().copied(),
            Some(caller),
            "cold system root load must run off the caller's thread"
        );

        let second = block_on(clients[0].get_with(&loader, |_| {
            panic!("cached fast path must not spawn a loader thread");
        }));
        assert!(second.is_ok());
    }

    #[test]
    fn lazy_tls_retries_after_transient_spawn_failure() {
        let loader = Arc::new(SystemRootsLoader::new());
        let tls = LazyTls::new(ClientTls::default());
        let attempts = AtomicUsize::new(0);

        let first = block_on(tls.get_with(&loader, |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
        }));
        assert!(matches!(first, Err(TlsError::RootLoaderSpawn(_))));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let second = block_on(tls.get_with(&loader, |loader| {
            attempts.fetch_add(1, Ordering::SeqCst);
            spawn_loader_thread(loader, RootCertStore::empty)
        }));
        assert!(
            second.is_ok(),
            "a later dial on the same LazyTls must retry after a transient spawn failure"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_spawn_failure_wakes_a_waiting_dial_to_start_the_next_load() {
        let loader = Arc::new(SystemRootsLoader::new());
        let spawns = AtomicUsize::new(0);
        let spawning = Event::new();
        let gate = Gate::new();
        let (first, second) = (
            LazyTls::new(ClientTls::default()),
            LazyTls::new(ClientTls::default()),
        );
        // The first spawn holds `loading` until the gate opens, then fails;
        // the next one loads.
        let spawn = |loader: Arc<SystemRootsLoader>| {
            if spawns.fetch_add(1, Ordering::SeqCst) == 0 {
                spawning.set();
                block_on(gate.event().wait());
                return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
            }
            spawn_loader_thread(loader, RootCertStore::empty)
        };

        let (failed, waited) = std::thread::scope(|scope| {
            let dial_a = scope.spawn(|| {
                workers::block_on_timeout(first.get_with(&loader, spawn), DEADLINE)
                    .expect("dial A must return once its spawn fails")
            });
            let waited = workers::block_on_timeout(
                async {
                    spawning.wait().await;
                    // `join!` polls dial B first, so it loses the CAS to A
                    // and parks on `changed` before the gate opens.
                    let (out, ()) =
                        futures::join!(second.get_with(&loader, spawn), async { gate.open() });
                    out
                },
                DEADLINE,
            )
            .expect("a spawn failure must wake the dial waiting on `changed`");
            (dial_a.join().expect("dial A thread"), waited)
        });

        assert!(
            matches!(failed, Err(TlsError::RootLoaderSpawn(_))),
            "only the dial that tried to spawn fails with the spawn error"
        );
        assert!(
            waited.is_ok(),
            "the dial that waited on the failed spawn loads the roots"
        );
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "the waiting dial starts the next load"
        );
    }

    #[test]
    fn a_panicked_root_load_fails_its_waiters_and_a_later_dial_loads_again() {
        let loader = Arc::new(SystemRootsLoader::new());
        let spawns = AtomicUsize::new(0);
        let gate = Gate::new();
        let clients: Vec<LazyTls> = (0..4).map(|_| LazyTls::new(ClientTls::default())).collect();

        let results = block_on(async {
            let dials = clients.iter().map(|tls| {
                tls.get_with(&loader, |loader| {
                    let attempt = spawns.fetch_add(1, Ordering::SeqCst);
                    let opened = gate.event();
                    spawn_loader_thread(loader, move || {
                        block_on(opened.wait());
                        assert_ne!(attempt, 0, "planted system root loader panic");
                        RootCertStore::empty()
                    })
                })
            });
            let (out, ()) = futures::join!(join_all(dials), async { gate.open() });
            out
        });

        assert!(
            results
                .iter()
                .all(|result| matches!(result, Err(TlsError::RootLoaderPanicked))),
            "every dial that waited on the panicked load fails with it"
        );
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "dials that waited on a panicked load must not start another"
        );

        let retried = block_on(clients[0].get_with(&loader, |loader| {
            spawns.fetch_add(1, Ordering::SeqCst);
            spawn_loader_thread(loader, RootCertStore::empty)
        }));
        assert!(
            retried.is_ok(),
            "a panicked load is not cached: a later dial loads the roots"
        );
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn lazy_tls_without_system_roots_spawns_no_loader_thread() {
        let loader = Arc::new(SystemRootsLoader::new());
        let tls = LazyTls::new(ClientTls {
            system_roots: false,
            ..ClientTls::default()
        });
        let result = block_on(tls.get_with(&loader, |_| {
            panic!("connectors without system roots must not spawn a root loader thread");
        }));
        assert!(result.is_ok());
    }
}
