//! TLS over nuclei streams, with rustls on the ring provider.
//!
//! The provider is chosen explicitly everywhere: another part of the binary
//! may enable a different one in the same process.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use regolith::sync::{Lazy, Notify, OnceCell};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};

pub use futures_rustls::{TlsAcceptor, TlsConnector};
pub use rustls::ServerConfig;

/// Why a TLS configuration could not be built.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    #[error("invalid certificate: {0}")]
    Certificate(String),
    #[error("no TLS version satisfies the minimum and maximum asked for")]
    NoVersion,
    #[error("invalid TLS configuration: {0}")]
    Config(String),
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
pub struct Certificate(CertificateDer<'static>);

impl Certificate {
    pub fn from_der(der: &[u8]) -> Result<Self, TlsError> {
        Ok(Self(CertificateDer::from(der.to_vec())))
    }
}

/// The provider every configuration here uses.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// What a client's TLS configuration is built from.
#[derive(Debug, Clone)]
pub(crate) struct ClientTls {
    pub(crate) system_roots: bool,
    pub(crate) roots: Vec<Certificate>,
    pub(crate) min: Option<Version>,
    pub(crate) max: Option<Version>,
    pub(crate) alpn: Vec<Vec<u8>>,
}

impl Default for ClientTls {
    fn default() -> Self {
        Self {
            system_roots: true,
            roots: Vec::new(),
            min: None,
            max: None,
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        }
    }
}

/// The process's system root certificates, loaded off the calling thread at
/// most once across all clients and connections.
static SYSTEM_ROOTS: Lazy<Arc<SystemRootsLoader>> =
    Lazy::new(|| Arc::new(SystemRootsLoader::new()));

/// Single-flight loader for the OS root certificate store.
///
/// At most one `"net-tls-roots"` OS thread is ever spawned for the process:
/// concurrent TLS dials across any number of [`LazyTls`] instances suspend on
/// `changed` rather than spawning per-connection threads. A transient
/// thread-spawn failure releases the slot without caching an error so the next
/// dial retries.
struct SystemRootsLoader {
    roots: OnceCell<Result<Arc<RootCertStore>, Arc<str>>>,
    loading: AtomicBool,
    changed: Notify,
}

impl SystemRootsLoader {
    fn new() -> Self {
        Self {
            roots: OnceCell::new(),
            loading: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }

    async fn get_with<S>(self: &Arc<Self>, mut spawn: S) -> Result<Arc<RootCertStore>, Arc<str>>
    where
        S: FnMut(Arc<Self>) -> Result<(), Arc<str>>,
    {
        loop {
            if let Some(result) = self.roots.get() {
                return result.clone();
            }
            let notified = self.changed.notified();
            if let Some(result) = self.roots.get() {
                return result.clone();
            }
            if self
                .loading
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                if let Err(error) = spawn(Arc::clone(self)) {
                    self.loading.store(false, Ordering::Release);
                    self.changed.notify_waiters();
                    return Err(error);
                }
            }
            if let Some(result) = self.roots.get() {
                return result.clone();
            }
            notified.await;
        }
    }

    fn finish(&self, result: Result<Arc<RootCertStore>, Arc<str>>) {
        let _ = self.roots.set(result);
        // Keep `loading` set once a loader thread completes so a concurrent
        // caller that passed the earlier `roots.get()` check cannot win the
        // CAS and spawn a second loader thread. Only spawn failures clear it.
        self.changed.notify_waiters();
    }
}

fn spawn_system_roots_thread(loader: Arc<SystemRootsLoader>) -> Result<(), Arc<str>> {
    std::thread::Builder::new()
        .name("net-tls-roots".to_string())
        .spawn(move || {
            let loaded = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(system_roots))
            {
                Ok(roots) => Ok(Arc::new(roots)),
                Err(_) => Err(Arc::from("system root certificate loader panicked")),
            };
            loader.finish(loaded);
        })
        .map(|_| ())
        .map_err(|error| Arc::from(format!("spawn TLS root loader: {error}")))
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

impl ClientTls {
    /// Checks version bounds and added certificates without loading the system
    /// root store, so plain HTTP builders fail fast on bad TLS settings while
    /// avoiding OS certificate I/O until an HTTPS connection is opened.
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

struct LazyTlsInner {
    spec: ClientTls,
    built: OnceCell<Result<TlsConnector, Arc<str>>>,
}

/// Builds a client's [`TlsConnector`] on the first TLS dial so plain HTTP
/// clients never pay to load the system root certificates.
#[derive(Clone)]
pub(crate) struct LazyTls(Arc<LazyTlsInner>);

impl LazyTls {
    pub(crate) fn new(spec: ClientTls) -> Self {
        Self(Arc::new(LazyTlsInner {
            spec,
            built: OnceCell::new(),
        }))
    }

    pub(crate) async fn get(&self) -> Result<TlsConnector, Arc<str>> {
        self.get_with(&SYSTEM_ROOTS, spawn_system_roots_thread)
            .await
    }

    async fn get_with<S>(
        &self,
        roots_loader: &Arc<SystemRootsLoader>,
        spawn: S,
    ) -> Result<TlsConnector, Arc<str>>
    where
        S: FnMut(Arc<SystemRootsLoader>) -> Result<(), Arc<str>>,
    {
        if let Some(built) = self.0.built.get() {
            return built.clone();
        }
        // Load OS roots through the single process-wide loader before building
        // the connector. A transient thread-spawn error returns before caching
        // in `self.0.built`, so later dials retry.
        let system_roots = if self.0.spec.system_roots {
            Some(roots_loader.get_with(spawn).await?)
        } else {
            None
        };
        let built = self
            .0
            .spec
            .config_with_system_roots(system_roots)
            .map(TlsConnector::from)
            .map_err(|error| Arc::from(error.to_string()));
        let _ = self.0.built.set(built.clone());
        built
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread::ThreadId;

    use futures::future::join_all;
    use regolith::sync::OnceCell;
    use rustls::RootCertStore;

    use super::{ClientTls, LazyTls, SystemRootsLoader};

    #[test]
    fn system_roots_loader_bounds_concurrent_dials_to_one_thread() {
        let caller = std::thread::current().id();
        let loader = Arc::new(SystemRootsLoader::new());
        let spawns = Arc::new(AtomicUsize::new(0));
        let init_thread: Arc<OnceCell<ThreadId>> = Arc::new(OnceCell::new());
        let release = Arc::new(AtomicBool::new(false));

        let clients: Vec<LazyTls> = (0..8).map(|_| LazyTls::new(ClientTls::default())).collect();

        let results = futures::executor::block_on(async {
            let futs = clients.iter().map(|tls| {
                let loader = Arc::clone(&loader);
                let spawns = Arc::clone(&spawns);
                let init_thread = Arc::clone(&init_thread);
                let release = Arc::clone(&release);
                async move {
                    tls.get_with(&loader, move |loader| {
                        spawns.fetch_add(1, Ordering::SeqCst);
                        let init_thread = Arc::clone(&init_thread);
                        let release = Arc::clone(&release);
                        std::thread::Builder::new()
                            .name("test-tls-roots".to_string())
                            .spawn(move || {
                                let _ = init_thread.set(std::thread::current().id());
                                while !release.load(Ordering::Acquire) {
                                    std::thread::yield_now();
                                }
                                loader.finish(Ok(Arc::new(RootCertStore::empty())));
                            })
                            .map(|_| ())
                            .map_err(|error| Arc::from(error.to_string()))
                    })
                    .await
                }
            });
            // `join!` polls `join_all(futs)` first so all 8 dials enter
            // `get_with` and park on `changed` before the second branch
            // releases the single loader thread.
            let (out, ()) = futures::join!(join_all(futs), async {
                release.store(true, Ordering::Release);
            });
            out
        });

        assert!(results.iter().all(Result::is_ok));
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "concurrent TLS dials across separate connectors must share one loader thread"
        );
        assert_ne!(
            init_thread.get().copied(),
            Some(caller),
            "cold system root load must run off the caller's thread"
        );

        let second = futures::executor::block_on(clients[0].get_with(&loader, |_| {
            panic!("cached fast path must not spawn a loader thread");
        }));
        assert!(second.is_ok());
    }

    #[test]
    fn lazy_tls_retries_after_transient_spawn_failure() {
        let loader = Arc::new(SystemRootsLoader::new());
        let tls = LazyTls::new(ClientTls::default());
        let attempts = Arc::new(AtomicUsize::new(0));

        let first = futures::executor::block_on(tls.get_with(&loader, |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(Arc::from("temporary EAGAIN"))
        }));
        assert!(first.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let second = futures::executor::block_on(tls.get_with(&loader, |loader| {
            attempts.fetch_add(1, Ordering::SeqCst);
            std::thread::Builder::new()
                .name("test-tls-retry".to_string())
                .spawn(move || {
                    loader.finish(Ok(Arc::new(RootCertStore::empty())));
                })
                .map(|_| ())
                .map_err(|error| Arc::from(error.to_string()))
        }));
        assert!(
            second.is_ok(),
            "a later dial on the same LazyTls must retry after a transient spawn failure"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn lazy_tls_without_system_roots_spawns_no_loader_thread() {
        let loader = Arc::new(SystemRootsLoader::new());
        let tls = LazyTls::new(ClientTls {
            system_roots: false,
            ..ClientTls::default()
        });
        let result = futures::executor::block_on(tls.get_with(&loader, |_| {
            panic!("connectors without system roots must not spawn a root loader thread");
        }));
        assert!(result.is_ok());
    }
}
