//! A create's update event is published only once the policy's log holds
//! its create, so a subscriber that decides access on receipt sees the
//! document as its owner's, alone or in a batch.

use std::sync::Arc;

use events::{Bus, ChannelBus, EventName};
use rapidhash::{HashSetExt, RapidHashSet};

use super::relationships::node_announcing;
use crate::common::logged::{request, runner, Path, OWNER};

const SDL: &str = r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#;

#[test]
fn a_create_is_in_the_log_when_its_event_arrives() {
    workers::block_on(async {
        for count in [1, 3] {
            let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
            let node = node_announcing(db::DbOptions::default(), SDL, Some(bus.clone())).await;
            let mut updates = bus.subscribe(&[EventName::Update]);
            let inputs: Vec<String> = (0..count)
                .map(|at| format!(r#"{{name: "d{at}"}}"#))
                .collect();
            let query = format!(
                "mutation {{ add_Users(input: [{}]) {{ _docID }} }}",
                inputs.join(", ")
            );
            let (db, acp) = (node.db.clone(), node.acp.clone());
            let create = workers::spawn(
                Some(crate::common::worker_io::pool()),
                "create",
                move || async move {
                    runner(&db, Path::Registry, acp)
                        .execute(request(&query, Some(OWNER)))
                        .await
                },
            )
            .unwrap();
            let mut seen = RapidHashSet::new();
            while seen.len() < count {
                let message = workers::timeout(std::time::Duration::from_secs(5), updates.recv())
                    .await
                    .expect("the event arrives")
                    .expect("the subscription stays open");
                let doc = message.as_update().expect("an update").doc_id.clone();
                assert!(
                    node.acp
                        .is_doc_registered(&node.policy, "doc", &doc)
                        .await
                        .unwrap(),
                    "{doc} is in the log when its event arrives"
                );
                seen.insert(doc);
            }
            let response = create.await.unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
        }
    })
    .unwrap()
}
