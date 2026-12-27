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

        // Pause the publisher at the full decision, before recording the loss.
        assert_eq!(subscriber.queued.load(Ordering::Acquire), 1);
        assert!(subscription.recv().await.is_some());
        assert_eq!(subscription.check_and_reset_dropped(), 0);

        let wakes = Arc::new(WakeCount::default());
        let waker = Waker::from(wakes.clone());
        let mut context = Context::from_waker(&waker);
        let mut waiting = Box::pin(subscription.recv());
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));

        assert_eq!(subscriber.record_overflow(), NotTaken::Full(0));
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

        // Pause the publisher at the full decision, before recording the loss.
        assert_eq!(subscriber.queued.load(Ordering::Acquire), 1);
        assert!(subscription.recv().await.is_some());
        assert_eq!(subscription.check_and_reset_dropped(), 0);

        let wakes = Arc::new(WakeCount::default());
        let waker = Waker::from(wakes.clone());
        let mut context = Context::from_waker(&waker);
        let mut waiting = Box::pin(subscription.recv());
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));

        assert_eq!(subscriber.record_overflow(), NotTaken::Full(0));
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
        Err(NotTaken::Full(0))
    );
    drop(subscription);

    assert_eq!(
        subscriber.try_send(Message::merge(), 2),
        Err(NotTaken::Closed)
    );
    assert!(!bus.subscribers.load().contains_key(&id));
    bus.publish(Message::merge());
    assert_eq!(dropped.count(), 1);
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

#[test]
fn closing_the_bus_seals_observed_losses_before_unsubscribe_returns() {
    for lost_before_close in [false, true] {
        let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
        let sub = bus.subscribe(&[EventName::Merge]);
        bus.publish(Message::merge());
        let publisher = bus.subscribers.load().get(&sub.id()).unwrap().clone();
        if lost_before_close {
            assert_eq!(publisher.record_overflow(), NotTaken::Full(0));
        }
        bus.close();
        bus.unsubscribe(sub.id());
        assert_eq!(sub.dropped_count(), u64::from(lost_before_close));
        assert_eq!(sub.check_and_reset_dropped(), u64::from(lost_before_close));
        assert_eq!(publisher.record_overflow(), NotTaken::Closed);
        assert_eq!(sub.dropped_count(), 0);
    }
}
