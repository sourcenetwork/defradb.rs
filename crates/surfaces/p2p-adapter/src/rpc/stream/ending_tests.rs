//! What ends a quiet stream: nothing changes in any document, and it still
//! ends. Each wait has a deadline, never a sleep.

use std::time::Duration;

use db::nac::{NacCaller, NacConfig, NacManager};
use futures::FutureExt;
use identity::Did;

use super::*;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const DEADLINE: Duration = Duration::from_secs(20);

fn owner() -> NacCaller {
    NacCaller {
        identity: Some(Did::new(OWNER).unwrap()),
        ..Default::default()
    }
}

async fn manager(config: NacConfig) -> NacManager {
    let manager = db::nac::create_memory_nac_manager(config);
    manager
        .initialize(Some(&Did::new(OWNER).unwrap()))
        .await
        .unwrap();
    manager
}

fn refused() -> Failure {
    Failure::new(403, P2P_API_REFUSED)
}

/// What `ends` gives once `change` ran: the stream opened before it.
async fn after<F>(
    watch: &NacWatch,
    context: &RequestContext,
    development: bool,
    change: F,
) -> Option<Failure>
where
    F: std::future::Future<Output = ()>,
{
    let edge = edge::testing::edge();
    let first = watch.listener();
    change.await;
    let ended = ends(&edge, context, Some(watch), Some(first), development);
    edge.timeout(DEADLINE, ended)
        .await
        .expect("the stream never ended")
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_quiet_stream_ends_when_access_control_is_disabled() {
    edge::testing::edge()
        .block_on(async {
            let nac = manager(NacConfig::new().with_enabled()).await;
            let watch = nac.watch().unwrap();
            let context = RequestContext::default();
            let ended = after(&watch, &context, false, async {
                nac.disable_as(&owner()).await.unwrap();
            })
            .await;
            assert_eq!(ended, Some(refused()));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_stream_ends_when_access_control_is_on_again_by_the_time_it_looks() {
    edge::testing::edge()
        .block_on(async {
            let nac = manager(NacConfig::new().with_enabled()).await;
            let watch = nac.watch().unwrap();
            let context = RequestContext::default();
            let ended = after(&watch, &context, false, async {
                nac.disable_as(&owner()).await.unwrap();
                nac.re_enable_as(&owner()).await.unwrap();
            })
            .await;
            assert_eq!(ended, Some(refused()));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_quiet_stream_ends_when_access_control_is_purged() {
    edge::testing::edge()
        .block_on(async {
            let nac = manager(NacConfig::new().with_enabled().with_dev_mode()).await;
            let watch = nac.watch().unwrap();
            let context = RequestContext::default();
            let ended = after(&watch, &context, false, async {
                nac.purge(&Did::new(OWNER).unwrap()).await.unwrap();
            })
            .await;
            assert_eq!(ended, Some(refused()));
        })
        .unwrap()
}

#[test]
fn a_stream_goes_on_while_access_control_never_went_off_or_the_node_is_in_development() {
    edge::testing::edge()
        .block_on(async {
            let nac = manager(NacConfig::new().with_enabled()).await;
            let watch = nac.watch().unwrap();
            let context = RequestContext::default();
            let edge = edge::testing::edge();

            // An enable the stream has not seen is not an off.
            let first = watch.listener();
            nac.disable_as(&owner()).await.unwrap();
            let mut quiet = Box::pin(ends(&edge, &context, Some(&watch), Some(first), true));
            assert!(
                quiet.as_mut().now_or_never().is_none(),
                "development serves with it off"
            );

            let first = watch.listener();
            nac.re_enable_as(&owner()).await.unwrap();
            let mut quiet = Box::pin(ends(&edge, &context, Some(&watch), Some(first), false));
            assert!(
                quiet.as_mut().now_or_never().is_none(),
                "a re-enable ends nothing"
            );
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_stream_ends_with_the_error_of_its_tokens_end_and_never_before() {
    edge::testing::edge()
        .block_on(async {
            let edge = edge::testing::edge();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let expires =
                |at: u64| RequestContext::default().with_authorization_expiration(Some(at));

            let live = expires(now + 3600);
            let mut idle = Box::pin(ends(&edge, &live, None, None, false));
            assert!(idle.as_mut().now_or_never().is_none());

            let soon = expires(now + 2);
            let ended = edge
                .timeout(DEADLINE, ends(&edge, &soon, None, None, false))
                .await
                .expect("the token's end never ended the stream");
            assert_eq!(ended, Some(Failure::new(403, TOKEN_EXPIRED)));

            let past = expires(now.saturating_sub(1));
            assert_eq!(
                ends(&edge, &past, None, None, false).await,
                Some(Failure::new(403, TOKEN_EXPIRED))
            );
        })
        .unwrap()
}

#[test]
fn a_stopping_node_ends_a_stream_without_a_reason() {
    edge::testing::edge()
        .block_on(async {
            let scope = edge::testing::edge().scope();
            let nac = manager(NacConfig::new().with_enabled()).await;
            let watch = nac.watch().unwrap();
            let context = RequestContext::default().with_authorization_expiration(Some(u64::MAX));
            let first = watch.listener();
            nac.disable_as(&owner()).await.unwrap();
            scope.close();
            let ended = ends(scope.edge(), &context, Some(&watch), Some(first), false).await;
            assert_eq!(ended, None, "shutdown wins over every reason");
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn the_wait_for_a_tokens_end_counts_the_fraction_of_the_second() {
    let now = Duration::from_millis(10_950);
    assert_eq!(left(12, now), Duration::from_millis(1_050));
    assert_eq!(left(10, now), Duration::ZERO);
}
