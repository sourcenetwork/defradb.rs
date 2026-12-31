//! The places a peer's backups take on a node: how many one peer may run, that
//! a freed place serves again, and that a store backup create takes a place as
//! an export does. A gate holds each export where it begins, so the places are
//! held by what the test lets go of; every wait has a deadline and none
//! sleeps.

use std::sync::Arc;

use defra_p2p_adapter::rpc::{BackupExportRequest, CallError, RpcClient, RpcExport, RpcLimits};
use futures::channel::mpsc;
use futures::future::select;
use futures::StreamExt;
use query::txn::WriteOutcome;
use regolith::sync::Event;

use super::peer_backup::{export, read_all, users};
use super::peer_streams::{owner, plain, refused, within, Owner};
use super::*;
use crate::{ExportGate, ExportStep, GateWait};

/// Holds every export where it begins until the test lets them go, and says
/// when one has reached it.
struct Holds {
    release: Event,
    reached: mpsc::UnboundedSender<()>,
}

impl ExportGate for Holds {
    fn enter<'gate>(&'gate self, _step: ExportStep, gone: GateWait<'gate>) -> GateWait<'gate> {
        self.reached.unbounded_send(()).unwrap();
        Box::pin(async move {
            select(Box::pin(self.release.wait()), gone).await;
        })
    }

    fn ended(&self) {}
}

/// A node under node access control, owned by `owner`, with a store and a
/// backup directory on disk, some documents, and every export of it held by
/// the returned gate.
pub(super) struct Target {
    owner: Owner,
    pub(super) node: Node,
    address: String,
    gate: Arc<Holds>,
    reached: mpsc::UnboundedReceiver<()>,
    _root: tempfile::TempDir,
}

pub(super) async fn target(limits: RpcLimits) -> Target {
    let root = tempfile::tempdir().unwrap();
    let (reached, receiver) = mpsc::unbounded();
    let gate = Arc::new(Holds {
        release: Event::new(),
        reached,
    });
    let owner = owner();
    let node = Node::builder()
        .data_path(root.path().join("data"))
        .with_backup_dir(root.path().join("backups"))
        .with_node_identity_did(&owner.did)
        .with_node_acp_owner(&owner.did)
        .with_backup_export_gate(Arc::clone(&gate) as Arc<dyn ExportGate>)
        .with_pinc(PincConfig {
            rpc_limits: limits,
            ..test_p2p_config()
        })
        .build()
        .await
        .unwrap();
    node.add_collection("type Users { name: String }")
        .await
        .unwrap();
    for name in users(0..3) {
        let added = node
            .execute_request(query::QueryRequest::new(format!(
                r#"mutation {{ add_Users(input: {{name: "{name}"}}) {{ _docID }} }}"#
            )))
            .await;
        assert!(added.errors.is_empty(), "{:?}", added.errors);
    }
    let address = wait_for_listen_addr(&node).await;
    Target {
        owner,
        node,
        address,
        gate,
        reached: receiver,
        _root: root,
    }
}

impl Target {
    /// A client of the owner, who may do everything.
    pub(super) fn client(&self, from: &Node) -> RpcClient {
        let token = self.owner.token(&self.address, 600);
        from.peer_client(&self.address, Some(token)).unwrap()
    }

    /// Starts an export of `client` and waits until it holds its place.
    async fn hold(&mut self, client: &RpcClient) -> RpcExport {
        let held = client
            .export_backup(BackupExportRequest::default())
            .await
            .unwrap();
        within("the export reaches its gate", self.reached.next()).await;
        held
    }

    /// A client of someone the node granted nothing.
    fn client_of_a_stranger(&self, from: &Node) -> RpcClient {
        let token = owner().token(&self.address, 600);
        from.peer_client(&self.address, Some(token)).unwrap()
    }

    pub(super) fn release(&self) {
        self.gate.release.set();
    }
}

/// What an export or a create past the places of its peer is refused with.
async fn full(refusal: CallError, per_peer: usize) {
    let failure = refused(refusal);
    assert_eq!(
        (failure.status, failure.message.as_str()),
        (
            503,
            format!("too many backups running over P2P: at most {per_peer} per peer and 8 in all")
                .as_str()
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_node_serves_a_peer_two_backups_and_serves_it_again_when_one_ends() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let mut target = target(RpcLimits::default()).await;
            let (caller, other) = (plain(true).await, plain(true).await);
            let client = target.client(&caller);
            let mut held = vec![target.hold(&client).await, target.hold(&client).await];
            let before = telemetry::p2p_rpc_streams_refused_count();
            let mut third = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            let refusal = within("the refusal", third.next()).await;
            full(refusal.unwrap().unwrap_err(), 2).await;
            assert!(telemetry::p2p_rpc_streams_refused_count() > before);

            // Another peer has places of its own.
            let _of_another = target.hold(&target.client(&other)).await;

            // A place comes back when its backup ends, however it ends: one
            // held export finishes, and the peer is served again.
            target.release();
            let mut first = held.remove(0);
            assert!(!read_all(&mut first).await.is_empty());
            assert!(!export(&client, BackupExportRequest::default())
                .await
                .is_empty());
            for rest in &mut held {
                read_all(rest).await;
            }
            caller.shutdown().await.unwrap();
            other.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_backup_limit_an_operator_sets_is_what_a_peer_meets_and_a_store_backup_takes_a_place() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let mut target = target(RpcLimits {
                backups_per_peer: 1,
                ..RpcLimits::default()
            })
            .await;
            let caller = plain(true).await;
            let client = target.client(&caller);
            let mut held = target.hold(&client).await;

            let mut second = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            let refusal = within("the refusal", second.next()).await;
            full(refusal.unwrap().unwrap_err(), 1).await;

            // The place comes before the permission is asked, so a stranger
            // who would be refused for its permission is refused for the place.
            let stranger = target.client_of_a_stranger(&caller);
            let mut export = stranger
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            let refusal = within("the refusal", export.next()).await;
            full(refusal.unwrap().unwrap_err(), 1).await;
            let create = within("the refusal", stranger.create_store_backup()).await;
            full(create.unwrap_err(), 1).await;

            // The token comes before the place: a token no one holds is refused
            // as such, and a place is not spent on it.
            let token = Some("not a token".to_owned());
            let nobody = caller.peer_client(&target.address, token).unwrap();
            let create = within("the refusal", nobody.create_store_backup()).await;
            let failure = refused(create.unwrap_err());
            assert_ne!(failure.status, 503, "{failure:?}");
            assert!(!failure.message.contains("too many backups"), "{failure:?}");

            // A create is a backup too: refused before it reads the store, and
            // said not to have happened. Listing takes no place.
            let create = within("the refusal", client.create_store_backup()).await;
            let failure = refused(create.unwrap_err());
            assert_eq!(failure.status, 503);
            assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
            assert!(within("the list", client.list_store_backups())
                .await
                .unwrap()
                .is_empty());

            target.release();
            read_all(&mut held).await;
            within("the backup", client.create_store_backup())
                .await
                .unwrap();
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn a_backup_call_with_a_list_past_the_limit_is_refused_for_the_list_before_any_place() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let mut target = target(RpcLimits {
                backups_per_peer: 1,
                max_list_items: 2,
                ..RpcLimits::default()
            })
            .await;
            let caller = plain(true).await;
            let client = target.client(&caller);
            let mut held = target.hold(&client).await;

            // Every place is taken, and the list is what the call is refused for.
            let mut long = client
                .export_backup(BackupExportRequest {
                    collections: vec!["A".into(), "B".into(), "C".into()],
                    ..Default::default()
                })
                .await
                .unwrap();
            let refusal = within("the refusal", long.next()).await;
            let failure = refused(refusal.unwrap().unwrap_err());
            assert_eq!(
                (failure.status, failure.message.as_str()),
                (
                    400,
                    "a list of 3 items is past the limit of 2 items a call may list \
                     (net.p2p_rpc_max_list_items)"
                )
            );
            target.release();
            read_all(&mut held).await;
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
fn a_node_given_limits_it_cannot_run_refuses_to_build_before_it_creates_anything() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            for (limits, key) in [
                (
                    RpcLimits {
                        calls_per_peer: 0,
                        ..RpcLimits::default()
                    },
                    "p2p_rpc_max_calls_per_peer",
                ),
                (
                    RpcLimits {
                        backups_per_peer: 9,
                        ..RpcLimits::default()
                    },
                    "p2p_rpc_max_backups_per_peer",
                ),
            ] {
                let root = tempfile::tempdir().unwrap();
                let built = Node::builder()
                    .data_path(root.path().join("data"))
                    .with_backup_dir(root.path().join("backups"))
                    .with_pinc(PincConfig {
                        rpc_limits: limits,
                        ..test_p2p_config()
                    })
                    .build()
                    .await;
                let error = built.err().expect("limits a node cannot run");
                assert!(
                    matches!(error, crate::Error::InvalidRpcLimits(_))
                        && error.to_string().contains(key),
                    "{error}"
                );
                assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
            }
        })
        .unwrap()
}
