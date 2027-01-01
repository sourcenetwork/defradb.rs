//! A view that was `OnDemand` runs live until a build or a switch completes.

use std::sync::Arc;

use db::DB;
use storage::RegolithStore;
use views::generation::{self, Generation};
use views::role::ViewRole;

const VIEW: u32 = 7;

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn a_completed_switch_ends_live_queries() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let txn = db.new_txn(false).await.unwrap();
        let headstore = txn.headstore().unwrap();
        generation::run_live_until_built(&headstore, VIEW)
            .await
            .unwrap();
        let switch = Generation {
            id: 1,
            version_id: "bafy-a".into(),
            role: ViewRole::ViewOnly,
            sources: Vec::new(),
        };
        generation::start_switch(&headstore, VIEW, switch)
            .await
            .unwrap();
        assert!(generation::runs_live(&headstore, VIEW).await.unwrap());
        assert!(generation::complete_switch(&headstore, VIEW, 1)
            .await
            .unwrap());
        assert!(!generation::runs_live(&headstore, VIEW).await.unwrap());
        assert_eq!(
            generation::serving_generation(&headstore, VIEW)
                .await
                .unwrap(),
            Some(1)
        );
    })
    .unwrap();
}
