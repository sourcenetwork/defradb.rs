use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use super::*;

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn overflow_wakes_reader_that_drained_before_loss_was_recorded() {
    workers::block_on(async {
        let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
        let mut subscription = bus.subscribe_closing_on_overflow(&[EventName::Merge]);
        bus.publish(Message::merge());
        let subscriber = bus
            .subscribers
            .load()
            .get(&subscription.id())
            .unwrap()
            .clone();

        assert!(matches!(
            subscriber.try_send(Message::merge(), 1),
            Err(NotTaken::Full)
        ));
        assert!(subscription.recv().await.is_some());
        assert_eq!(subscription.check_and_reset_dropped(), 0);

        let wakes = Arc::new(WakeCount::default());
        let waker = Waker::from(wakes.clone());
        let mut context = Context::from_waker(&waker);
        let mut waiting = Box::pin(subscription.recv());
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));

        assert_eq!(subscriber.record_overflow(), 0);
        assert!(wakes.0.load(Ordering::Relaxed) > 0);
        assert!(matches!(
            waiting.as_mut().poll(&mut context),
            Poll::Ready(None)
        ));
    })
    .unwrap();
}

#[test]
fn ordinary_raw_subscription_remains_open_after_overflow() {
    workers::block_on(async {
        let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
        let mut subscription = bus.subscribe(&[EventName::Merge]);
        bus.publish(Message::merge());
        bus.publish(Message::merge());
        assert!(subscription.recv().await.is_some());
        assert!(matches!(
            subscription.try_recv(),
            Err(crate::TryRecvError::Empty)
        ));
        assert_eq!(subscription.check_and_reset_dropped(), 1);
    })
    .unwrap();
}

/// The raw subscription `Node::subscribe` hands out counts a drop but wakes
/// nobody: a reader that drained the queue and read a zero counter before
/// the publisher recorded its overflow waits on, with the loss counted.
/// The delivery contract names this subscription at-most-once for that
/// reason (`ChangeDelivery.tla`, `Red_CounterNoWake`).
#[test]
fn raw_overflow_recorded_after_a_drain_is_counted_but_wakes_no_reader() {
    workers::block_on(async {
        let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
        let mut subscription = bus.subscribe(&[EventName::Merge]);
        bus.publish(Message::merge());
        let subscriber = bus
            .subscribers
            .load()
            .get(&subscription.id())
            .unwrap()
            .clone();

        assert!(matches!(
            subscriber.try_send(Message::merge(), 1),
            Err(NotTaken::Full)
        ));
        assert!(subscription.recv().await.is_some());
        assert_eq!(subscription.check_and_reset_dropped(), 0);

        let wakes = Arc::new(WakeCount::default());
        let waker = Waker::from(wakes.clone());
        let mut context = Context::from_waker(&waker);
        let mut waiting = Box::pin(subscription.recv());
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));

        assert_eq!(subscriber.record_overflow(), 0);
        assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));
        drop(waiting);
        assert_eq!(subscription.dropped_count(), 1);
    })
    .unwrap();
}

/// A subscription dropped while its queue is full never releases a slot, so
/// the bound alone would report the subscriber `Full` forever: its closed
/// queue is what `try_send` reports instead, and the drop itself takes it off
/// the bus without waiting for a publish.
#[test]
fn subscriber_dropped_at_its_bound_reports_closed_and_leaves_the_bus() {
    let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(2));
    let subscription = bus.subscribe(&[EventName::Merge]);
    let id = subscription.id();
    bus.publish(Message::merge());
    bus.publish(Message::merge());
    let subscriber = bus.subscribers.load().get(&id).unwrap().clone();
    let dropped = subscriber.dropped_count.clone();
    assert_eq!(
        subscriber.try_send(Message::merge(), 2),
        Err(NotTaken::Full)
    );
    drop(subscription);

    assert_eq!(
        subscriber.try_send(Message::merge(), 2),
        Err(NotTaken::Closed)
    );
    assert!(!bus.subscribers.load().contains_key(&id));
    bus.publish(Message::merge());
    assert_eq!(dropped.load(Ordering::Relaxed), 0);
}

#[cfg(not(target_family = "wasm"))]
#[test]
#[mantra_macros::req_test("defra.events.subscription.concurrent_close")]
fn a_second_close_finishes_disconnecting_both_registries() {
    use regolith::sync::Event;
    use std::time::Duration;
    // Waking the first receiver pauses one close between the two registries.
    struct Gate {
        entered: Event,
        release: Event,
    }
    impl Wake for Gate {
        fn wake(self: Arc<Self>) {
            self.entered.set();
            workers::block_on_timeout(self.release.wait(), Duration::from_secs(10)).unwrap();
        }
    }
    let bus = ChannelBus::new();
    let mut raw = bus.subscribe(&[EventName::Update]);
    let mut observer = bus.subscribe_document_changes();
    let gate = Arc::new(Gate {
        entered: Event::new(),
        release: Event::new(),
    });
    let waker = Waker::from(gate.clone());
    let mut read = Box::pin(raw.recv());
    assert!(read
        .as_mut()
        .poll(&mut Context::from_waker(&waker))
        .is_pending());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| bus.close());
        workers::block_on_timeout(gate.entered.wait(), Duration::from_secs(5)).unwrap();
        assert!(bus.is_closed());
        assert_eq!(observer.try_recv().unwrap_err(), crate::TryRecvError::Empty);
        bus.close();
        let observed = observer.try_recv().unwrap_err();
        let remaining = bus.subscriber_count();
        gate.release.set();
        first.join().unwrap();
        assert_eq!(observed, crate::TryRecvError::Disconnected);
        assert_eq!(remaining, 0);
    });
    drop(read);
    bus.close();
    assert_eq!(
        raw.try_recv().unwrap_err(),
        crate::TryRecvError::Disconnected
    );
    assert_eq!(
        observer.try_recv().unwrap_err(),
        crate::TryRecvError::Disconnected
    );
    assert_eq!(bus.subscriber_count(), 0);
}

/// A subscription does not keep the bus's senders alive: dropping the bus,
/// closed or not, ends what a subscriber still holds.
#[test]
fn dropping_the_bus_ends_its_subscriptions() {
    let bus = ChannelBus::new();
    let mut subscription = bus.subscribe(&[EventName::Update]);
    let mut closing = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    drop(bus);
    assert_eq!(
        subscription.try_recv().unwrap_err(),
        crate::TryRecvError::Disconnected
    );
    workers::block_on(async { assert!(closing.recv().await.is_none()) }).unwrap();
}

#[test]
fn a_dropped_subscription_leaves_the_bus_without_a_publish() {
    let bus = ChannelBus::new();
    let kept = bus.subscribe(&[EventName::Update]);
    let dropped = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    assert_eq!(bus.subscriber_count(), 2);
    drop(dropped);
    assert_eq!(bus.subscriber_count(), 1);
    drop(kept);
    assert_eq!(bus.subscriber_count(), 0);
}

#[test]
fn a_receiver_taken_from_a_subscription_keeps_it_on_the_bus_until_dropped() {
    let bus = ChannelBus::new();
    let receiver = bus.subscribe(&[EventName::Update]).into_receiver();
    assert_eq!(bus.subscriber_count(), 1);
    drop(receiver);
    assert_eq!(bus.subscriber_count(), 0);
}

#[test]
fn unsubscribing_before_the_drop_leaves_the_drop_nothing_to_do() {
    let bus = ChannelBus::new();
    let first = bus.subscribe(&[EventName::Update]);
    let second = bus.subscribe(&[EventName::Update]);
    bus.unsubscribe(first.id());
    assert_eq!(bus.subscriber_count(), 1);
    drop(first);
    assert_eq!(bus.subscriber_count(), 1);
    drop(second);
    assert_eq!(bus.subscriber_count(), 0);
}
