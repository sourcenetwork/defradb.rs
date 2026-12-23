use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use acp::{DocumentACP as _, DocumentPermission, Identity};
use defra_node::Node;
use identity::Did;
use integration_test::scenario::identity::{did, node_private_key};
use integration_test::shared_vera::SharedVera;
use integration_test::USER_ACP_POLICY;
use vera::VeraDocumentACP;

const RESOURCE: &str = "users";
const DOC: &str = "revocation-visibility";
const SAMPLE_INTERVAL: Duration = Duration::from_millis(2);

async fn can_read(vera: &VeraDocumentACP, policy: &str, reader: &Identity) -> bool {
    vera.check_doc_access(reader, DocumentPermission::Read, policy, RESOURCE, DOC)
        .await
        .expect("verified permission")
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_header_catchup")]
fn revocation_is_visible_on_a_subscription_opened_after_finalization() {
    let edge = edge::testing::edge();
    let hosted = SharedVera::start(&edge).expect("Vera");
    let writer_dir = tempfile::tempdir().unwrap();
    let observer_dir = tempfile::tempdir().unwrap();
    let connect = |seed, directory: &std::path::Path| {
        Node::builder()
            .with_edge(edge.clone())
            .with_vera(hosted.config(&node_private_key(seed), directory).unwrap())
            .build()
    };
    workers::block_on(async {
        let writer = connect(1, writer_dir.path()).await.expect("writer");
        let writer_acp = writer.vera_acp().unwrap();
        let owner = Did::new(writer_acp.self_did().unwrap()).unwrap();
        let reader = Did::new(did(3)).unwrap();
        let identity = Identity::Authenticated(reader.clone());
        let policy = writer_acp
            .add_policy(owner.as_str(), USER_ACP_POLICY, None)
            .await
            .expect("policy");
        writer_acp
            .register_doc_object(&owner, &policy, RESOURCE, DOC, &[])
            .await
            .expect("register");
        writer_acp
            .add_actor_relationship(&owner, &reader, &policy, RESOURCE, DOC, "reader", &[])
            .await
            .expect("grant");

        let observer = connect(2, observer_dir.path()).await.expect("observer");
        let observer_acp = observer.vera_acp().unwrap();
        assert!(can_read(observer_acp, &policy, &identity).await);
        let hits = &observer_acp.decision_stats().cache_hits;
        let before = hits.load(Ordering::Relaxed);
        assert!(can_read(observer_acp, &policy, &identity).await);
        assert!(
            hits.load(Ordering::Relaxed) > before,
            "warm reader decision"
        );
        let grant = observer_acp.acp_light_client_status().unwrap();

        let submitted = Instant::now();
        writer_acp
            .delete_actor_relationship(&owner, &reader, &policy, RESOURCE, DOC, "reader", &[])
            .await
            .expect("revoke");
        let acknowledged = Instant::now();
        let revoked = writer_acp.acp_light_client_status().unwrap();
        assert!(revoked.height > grant.height);
        assert_ne!(revoked.module_state_root, grant.module_state_root);

        edge.timeout(Duration::from_secs(10), async {
            while observer_acp
                .acp_light_client_status()
                .unwrap()
                .module_state_root
                != revoked.module_state_root
            {
                edge.sleep(SAMPLE_INTERVAL).await;
            }
        })
        .await
        .expect("connected observer verifies the revocation root");
        let root_seen = acknowledged.elapsed();
        assert!(!can_read(observer_acp, &policy, &identity).await);
        let denied = acknowledged.elapsed();

        observer.shutdown().await.expect("observer shutdown");
        drop(observer);
        let reconnect = Instant::now();
        let observer = connect(2, observer_dir.path()).await.expect("reconnect");
        let observer_acp = observer.vera_acp().unwrap();
        let caught_up = observer_acp.acp_light_client_status().unwrap();
        assert!(!can_read(observer_acp, &policy, &identity).await);
        eprintln!(
            "Vera revocation at height {}: submit to acknowledgement {:?}, \
             acknowledgement to observed root {:?}, acknowledgement to denial {:?}, \
             reconnect to denial {:?} (observed height {})",
            revoked.height,
            acknowledged.duration_since(submitted),
            root_seen,
            denied,
            reconnect.elapsed(),
            caught_up.height,
        );
        assert_eq!(
            caught_up.height, revoked.height,
            "caught up before another block"
        );
        assert_eq!(caught_up.module_state_root, revoked.module_state_root);
        observer.shutdown().await.expect("observer shutdown");
        writer.shutdown().await.expect("writer shutdown");
    })
    .unwrap();
}
