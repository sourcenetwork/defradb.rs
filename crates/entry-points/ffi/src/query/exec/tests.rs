//! A one-slot input queue makes an update gap deterministic before the FFI
//! service starts. Read its results through the same poll call as a client.

use std::ffi::CString;
use std::time::Duration;

use events::{Bus, ChannelBus, ChannelBusConfig, Message, Subscription, Update};
use serde_json::json;

use super::{get_node_runner, start_subscription, subscribe_updates};
use crate::subscription::defra_subscription_poll;
use crate::test_support::{add_collection, close, cstr, node, ok, take, wait_for};

fn start(node: usize, updates: Subscription) -> CString {
    let request = query::QueryRequest::new("subscription { User { name } }");
    let result = start_subscription(node, updates, get_node_runner(node).unwrap(), request, None)
        .unwrap_or_else(|error| panic!("subscription failed: {:?}", take(error)));
    cstr(&ok(result))
}

fn next(id: &CString) -> Result<String, String> {
    wait_for(Duration::from_secs(10), || {
        let (status, value) = take(unsafe { defra_subscription_poll(id.as_ptr()) });
        if status == 2 {
            Err("no result yet".to_owned())
        } else {
            Ok(value)
        }
    })
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.loss")]
fn polling_a_gap_reports_resync_before_the_subscription_ends() {
    let node = node();
    add_collection(node, "type User { name: String }");
    for drained in [false, true] {
        let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
        let updates = subscribe_updates(&bus);
        for doc in ["first", "lost"] {
            bus.publish(Message::update(Update::new(
                doc.to_owned(),
                Default::default(),
                "users".to_owned(),
                Vec::<u8>::new(),
                false,
                false,
            )));
        }
        if drained {
            // The reader took the last message before the loss was recorded.
            updates.try_take().unwrap();
        }
        let id = start(node, updates);
        let result: serde_json::Value = serde_json::from_str(&next(&id).unwrap()).unwrap();
        assert_eq!(
            result,
            json!({"data": null, "errors": [{
                "message": "subscription lost updates; resync required",
                "extensions": {"code": "RESYNC_REQUIRED"}
            }]})
        );
        assert_eq!(next(&id).unwrap_err(), "could not retrieve subscription");
    }
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.loss")]
fn polling_a_clean_end_reports_no_gap() {
    let node = node();
    add_collection(node, "type User { name: String }");
    let bus = ChannelBus::new();
    let updates = subscribe_updates(&bus);
    bus.close();
    let id = start(node, updates);
    assert_eq!(next(&id).unwrap_err(), "could not retrieve subscription");
    close(node);
}
