use super::*;
use std::time::Duration;

const PUBLISHER: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const STRANGER: &str = "0000000000000000000000000000000000000000000000000000000000000002";

fn registry() -> Registry {
    Arc::new(Atom::new(Subscribers::default()))
}

fn peer(id: &str) -> PeerId {
    defra_pinc::parse_canonical_peer_id(id).unwrap()
}

/// Register a subscriber of `capacity` on `wire_topic` admitting `allowed`.
fn subscribe(
    registry: &Registry,
    wire_topic: &str,
    capacity: usize,
    allowed: Allowed,
) -> (
    mpsc::Receiver<ApplicationTopicMessage>,
    Arc<Losses>,
    Registration,
) {
    let (messages, receiver) = mpsc::channel(capacity);
    let losses = Arc::new(Losses::default());
    let id = registry.load().values().map(Vec::len).sum::<usize>() as u64;
    let subscriber = Arc::new(Subscriber {
        id,
        messages,
        allowed,
        losses: Arc::clone(&losses),
    });
    registry.rcu(|subscribers| {
        let mut next = subscribers.clone();
        next.entry(wire_topic.to_owned())
            .or_default()
            .push(Arc::clone(&subscriber));
        next
    });
    let registration = Registration {
        registry: Arc::clone(registry),
        wire_topic: wire_topic.to_owned(),
        id,
    };
    (receiver, losses, registration)
}

fn subscribers_of(registry: &Registry, wire_topic: &str) -> usize {
    registry.load().get(wire_topic).map_or(0, Vec::len)
}

#[test]
fn application_topics_are_namespaced_away_from_defradb_topics() {
    assert_eq!(wire_topic("station/up").unwrap(), "/defra-app/station/up");
    assert_ne!(wire_topic("encryption").unwrap(), p2p::ENCRYPTION_TOPIC);
    assert_ne!(
        wire_topic("doc/1").unwrap(),
        p2p::DefraTopic::document("1").to_string()
    );
}

#[test]
fn empty_topic_segments_are_refused() {
    assert_eq!(
        wire_topic("station//up").unwrap_err().to_string(),
        "invalid request: application topic name must be non-empty and must not start, end, or repeat '/'"
    );
    assert!(wire_topic("").is_err());
    assert!(wire_topic("/station").is_err());
    assert!(wire_topic("station/").is_err());
}

/// pinc refuses a topic over 255 bytes, so a longer wire topic is refused
/// before it reaches the transport.
#[test]
fn a_name_whose_wire_topic_is_over_255_bytes_is_refused() {
    let longest = "a".repeat(MAX_APPLICATION_TOPIC_NAME);
    assert_eq!(wire_topic(&longest).unwrap().len(), 255);
    assert_eq!(
        wire_topic(&format!("{longest}a")).unwrap_err().to_string(),
        "invalid request: application topic name is 245 bytes, over the 244 byte limit"
    );
}

#[test]
fn delivery_attributes_the_publisher_and_strips_the_prefix() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (mut messages, _losses, _registration) = subscribe(&registry, &wire, 1, None);
    deliver(&registry, &wire, &peer(PUBLISHER), b"here".to_vec());
    let message = messages.try_recv().expect("message delivered");
    assert_eq!(message.topic, "station/up");
    assert_eq!(message.publisher, PUBLISHER);
    assert_eq!(message.payload, b"here");
}

/// A message from a peer the subscription's allow-list does not name is
/// dropped and counted; an empty list admits no peer at all.
#[test]
fn a_publisher_off_the_allow_list_is_refused_and_counted() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let listed = TopicPublishers::Only(vec![PUBLISHER.to_uppercase()])
        .resolve()
        .unwrap();
    let (mut listed_messages, listed_losses, _a) = subscribe(&registry, &wire, 4, listed);
    let (mut closed_messages, closed_losses, _b) = subscribe(
        &registry,
        &wire,
        4,
        TopicPublishers::Only(Vec::new()).resolve().unwrap(),
    );

    deliver(&registry, &wire, &peer(STRANGER), b"no".to_vec());
    deliver(&registry, &wire, &peer(PUBLISHER), b"yes".to_vec());

    assert_eq!(listed_messages.try_recv().unwrap().payload, b"yes");
    assert!(listed_messages.try_recv().is_err());
    assert_eq!(listed_losses.refused.load(Ordering::Relaxed), 1);
    assert!(closed_messages.try_recv().is_err());
    assert_eq!(closed_losses.refused.load(Ordering::Relaxed), 2);
}

#[test]
fn a_publisher_that_is_not_a_peer_id_is_refused_at_subscribe() {
    assert!(matches!(
        TopicPublishers::Only(vec!["not-a-peer".into()]).resolve(),
        Err(P2PError::InvalidInput(_))
    ));
}

/// A full subscription keeps its 64 messages and counts the rest.
#[test]
fn a_full_subscription_drops_further_messages_and_counts_them() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (mut messages, losses, _registration) =
        subscribe(&registry, &wire, SUBSCRIPTION_CAPACITY, None);
    for n in 0..=SUBSCRIPTION_CAPACITY {
        deliver(&registry, &wire, &peer(PUBLISHER), vec![n as u8]);
    }
    let mut received = 0;
    while messages.try_recv().is_ok() {
        received += 1;
    }
    assert_eq!(received, SUBSCRIPTION_CAPACITY);
    assert_eq!(losses.full.load(Ordering::Relaxed), 1);
}

/// Deliveries running at once each reach the subscriber: none takes the
/// subscribers out of the registry while it delivers.
#[test]
fn concurrent_deliveries_each_reach_the_subscriber() {
    const THREADS: usize = 8;
    const EACH: usize = 500;
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (mut messages, losses, _registration) = subscribe(&registry, &wire, THREADS * EACH, None);
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let registry = Arc::clone(&registry);
            let wire = wire.clone();
            std::thread::spawn(move || {
                for _ in 0..EACH {
                    deliver(&registry, &wire, &peer(PUBLISHER), b"m".to_vec());
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let mut received = 0;
    while messages.try_recv().is_ok() {
        received += 1;
    }
    assert_eq!(received, THREADS * EACH);
    assert_eq!(losses.full.load(Ordering::Relaxed), 0);
}

#[test]
fn dropping_the_handle_leaves_the_registry() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (messages, losses, registration) = subscribe(&registry, &wire, 1, None);
    let subscription = ApplicationTopicSubscription {
        topic: "station/up".into(),
        messages,
        losses,
        closed: Arc::new(Event::new()),
        ended: false,
        _registration: registration,
    };
    assert_eq!(subscribers_of(&registry, &wire), 1);
    drop(subscription);
    assert_eq!(subscribers_of(&registry, &wire), 0);
    assert!(registry.load().get(&wire).is_none());
}

/// A `subscribe` cancelled while it awaits pinc drops its registration, and
/// that takes the subscriber out.
#[test]
fn a_registration_dropped_without_its_subscription_leaves_the_registry() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (_messages, _losses, registration) = subscribe(&registry, &wire, 1, None);
    drop(registration);
    assert_eq!(subscribers_of(&registry, &wire), 0);
}

#[test]
fn closing_the_registry_ends_a_subscription_after_what_it_holds() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (messages, losses, registration) = subscribe(&registry, &wire, 1, None);
    let closed = Arc::new(Event::new());
    let mut subscription = ApplicationTopicSubscription {
        topic: "station/up".into(),
        messages,
        losses,
        closed: Arc::clone(&closed),
        ended: false,
        _registration: registration,
    };
    deliver(&registry, &wire, &peer(PUBLISHER), b"m".to_vec());
    // An earlier snapshot of the registry keeps the sender, as a delivery in
    // flight does, so only the shutdown event can end `recv`.
    let snapshot = registry.load();
    close(&registry, &closed);
    assert_eq!(subscribers_of(&registry, &wire), 0);
    let received = workers::block_on(p2p::rt::time::timeout(Duration::from_secs(5), async {
        (subscription.recv().await, subscription.recv().await)
    }))
    .expect("test worker")
    .expect("recv ends once the registry is closed");
    assert_eq!(
        received.0.map(|message| message.payload),
        Some(b"m".to_vec())
    );
    assert_eq!(received.1, None);
    drop(snapshot);
}

#[test]
fn a_message_queued_after_the_end_is_not_handed_over() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (messages, losses, registration) = subscribe(&registry, &wire, 1, None);
    let id = registration.id;
    let closed = Arc::new(Event::new());
    let mut subscription = ApplicationTopicSubscription {
        topic: "station/up".into(),
        messages,
        losses,
        closed: Arc::clone(&closed),
        ended: false,
        _registration: registration,
    };
    // A delivery reads the registry, and the node shuts down before the
    // delivery offers its message.
    let snapshot = registry.load();
    close(&registry, &closed);
    let ended = workers::block_on(p2p::rt::time::timeout(
        Duration::from_secs(5),
        subscription.recv(),
    ))
    .expect("test worker")
    .expect("recv ends once the registry is closed");
    assert_eq!(ended, None);
    let gone = offer(
        snapshot
            .get(&wire)
            .expect("the snapshot holds the subscriber"),
        &wire,
        &peer(PUBLISHER),
        b"late".to_vec(),
    );
    assert_eq!(gone, vec![id], "the closed receiver refused the message");
    assert_eq!(subscription.dropped_full(), 0);
    drop(snapshot);
    let after = workers::block_on(p2p::rt::time::timeout(
        Duration::from_secs(5),
        subscription.recv(),
    ))
    .expect("test worker")
    .expect("an ended recv returns at once");
    assert_eq!(after, None);
    assert_eq!(subscription.try_recv(), None);
}

#[test]
fn a_parked_recv_ends_when_the_registry_closes() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (messages, losses, registration) = subscribe(&registry, &wire, 1, None);
    let id = registration.id;
    let closed = Arc::new(Event::new());
    let mut subscription = ApplicationTopicSubscription {
        topic: "station/up".into(),
        messages,
        losses,
        closed: Arc::clone(&closed),
        ended: false,
        _registration: registration,
    };
    let snapshot = registry.load();
    let mut waiting = Box::pin(subscription.recv());
    let polled = std::future::Future::poll(
        waiting.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    );
    assert!(polled.is_pending());

    close(&registry, &closed);
    let ended = workers::block_on(p2p::rt::time::timeout(
        Duration::from_secs(5),
        waiting.as_mut(),
    ))
    .expect("test worker")
    .expect("a parked recv ends once the registry is closed");
    assert_eq!(ended, None);
    drop(waiting);

    let gone = offer(
        snapshot
            .get(&wire)
            .expect("the snapshot holds the subscriber"),
        &wire,
        &peer(PUBLISHER),
        b"late".to_vec(),
    );
    assert_eq!(gone, vec![id], "the closed receiver refused the message");
    drop(snapshot);
    assert_eq!(subscription.try_recv(), None);
    assert_eq!(subscription.dropped_full(), 0);
}

#[test]
fn a_closed_receiver_is_removed_at_the_next_delivery() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (messages, _losses, _registration) = subscribe(&registry, &wire, 1, None);
    drop(messages);
    deliver(&registry, &wire, &peer(PUBLISHER), b"m".to_vec());
    assert_eq!(subscribers_of(&registry, &wire), 0);
}

#[test]
fn delivery_to_an_unsubscribed_topic_reaches_nobody() {
    let registry = registry();
    let wire = wire_topic("station/up").unwrap();
    let (mut messages, _losses, _registration) = subscribe(&registry, &wire, 1, None);
    deliver(
        &registry,
        &wire_topic("station/down").unwrap(),
        &peer(PUBLISHER),
        b"m".to_vec(),
    );
    assert!(workers::block_on(p2p::rt::time::timeout(
        Duration::from_millis(20),
        messages.recv()
    ))
    .expect("test worker")
    .is_err());
}
