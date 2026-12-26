//! The news a NAC manager tells: a wake-up for each committed change, and the
//! count of how often NAC went off.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use db::nac::{NacCaller, NacConfig, NacManager, NacWatch};
use identity::Did;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

fn caller(did: &str) -> NacCaller {
    NacCaller {
        identity: Some(Did::new(did).unwrap()),
        ..Default::default()
    }
}

/// How a manager is configured, asked once for each manager a test builds.
trait Configured: Fn() -> NacConfig {}

impl<Config> Configured for Config where Config: Fn() -> NacConfig {}

/// A manager over a store that writes in a scope of its own, and one over a
/// store that does not: the two commit paths of every change.
fn managers(config: impl Configured) -> Vec<(&'static str, NacManager)> {
    let scoped = NacManager::new(
        Arc::new(acp::PersistentZanzibarStore::from_store(Arc::new(
            storage::RegolithStore::in_memory().unwrap(),
        ))),
        config(),
    );
    let unscoped = db::nac::create_memory_nac_manager(config());
    vec![("scoped", scoped), ("unscoped", unscoped)]
}

fn woke(listener: &mut (impl Future<Output = ()> + Unpin)) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    matches!(Pin::new(listener).poll(&mut cx), Poll::Ready(()))
}

fn watch_of(manager: &NacManager) -> NacWatch {
    manager.watch().expect("the outer manager can watch")
}

#[test]
fn a_change_between_registering_and_waiting_is_not_lost() {
    workers::block_on(async {
        for (kind, manager) in managers(|| NacConfig::new().with_enabled()) {
            manager
                .initialize(Some(&Did::new(OWNER).unwrap()))
                .await
                .unwrap();
            let watch = watch_of(&manager);
            let mut listener = watch.listener();
            let opened_at = listener.off_count();
            manager.disable_as(&caller(OWNER)).await.unwrap();
            assert!(
                woke(&mut listener),
                "{kind}: the wake-up came before the first poll"
            );
            assert_eq!(opened_at, 0, "{kind}");
            assert_eq!(watch.listener().off_count(), 1, "{kind}");
        }
    })
    .unwrap()
}

#[test]
fn a_refused_disable_neither_counts_nor_wakes() {
    workers::block_on(async {
        for (kind, manager) in managers(|| NacConfig::new().with_enabled()) {
            manager
                .initialize(Some(&Did::new(OWNER).unwrap()))
                .await
                .unwrap();
            let watch = watch_of(&manager);
            let mut listener = watch.listener();
            manager.disable_as(&caller(STRANGER)).await.unwrap_err();
            assert!(
                !woke(&mut listener),
                "{kind}: a refused change wakes nobody"
            );
            assert_eq!(watch.listener().off_count(), 0, "{kind}");
        }
    })
    .unwrap()
}

#[test]
fn enabling_and_re_enabling_wake_without_counting() {
    workers::block_on(async {
        for (kind, manager) in managers(NacConfig::new) {
            let watch = watch_of(&manager);
            let mut listener = watch.listener();
            manager.enable(&Did::new(OWNER).unwrap()).await.unwrap();
            assert!(woke(&mut listener), "{kind}: enable wakes");
            assert_eq!(
                watch.listener().off_count(),
                0,
                "{kind}: enable is not an off"
            );

            manager.disable_as(&caller(OWNER)).await.unwrap();
            let mut listener = watch.listener();
            assert_eq!(listener.off_count(), 1, "{kind}");
            manager.re_enable_as(&caller(OWNER)).await.unwrap();
            assert!(woke(&mut listener), "{kind}: re-enable wakes");
            assert_eq!(
                watch.listener().off_count(),
                1,
                "{kind}: re-enable is not an off"
            );
        }
    })
    .unwrap()
}

#[test]
fn a_purge_counts_as_off() {
    workers::block_on(async {
        for (kind, manager) in managers(|| NacConfig::new().with_enabled().with_dev_mode()) {
            let owner = Did::new(OWNER).unwrap();
            manager.initialize(Some(&owner)).await.unwrap();
            let watch = watch_of(&manager);
            let mut listener = watch.listener();
            manager.purge(&owner).await.unwrap();
            assert!(woke(&mut listener), "{kind}: purge wakes");
            assert_eq!(watch.listener().off_count(), 1, "{kind}: purge counts");
        }
    })
    .unwrap()
}

#[test]
fn a_refused_purge_neither_counts_nor_wakes() {
    workers::block_on(async {
        for (kind, manager) in managers(|| NacConfig::new().with_enabled()) {
            let owner = Did::new(OWNER).unwrap();
            manager.initialize(Some(&owner)).await.unwrap();
            let watch = watch_of(&manager);
            let mut listener = watch.listener();
            manager.purge(&owner).await.unwrap_err();
            assert!(!woke(&mut listener), "{kind}");
            assert_eq!(watch.listener().off_count(), 0, "{kind}");
        }
    })
    .unwrap()
}
