-- Rust: events/src/subscription.rs SubscriptionReceiver owns the counter
-- shared with the channel bus. Conversion moves the receiver, not a snapshot.
namespace ReceiverLoss -- Model each atomic operation at its linearization point.

structure Receiver where -- The registered receiver state.
  lost : Nat -- Overflow notifications since the previous reset.
  queued : Bool -- A one-slot channel is enough to distinguish loss and delivery.
  closed : Bool -- Close-on-overflow does not discard the queued event.

structure Subscription where -- Taking the receiver moves this field out.
  receiver : Receiver -- The producer still updates its counter.

def publish (r : Receiver) (stop : Bool) : Receiver :=
  if r.closed then r -- The bus no longer delivers to a closed subscriber.
  else if r.queued then { r with lost := r.lost + 1, closed := stop } -- A full queue loses one.
  else { r with queued := true } -- Admitting a message is not a loss.

def reset (r : Receiver) : Nat × Receiver := (r.lost, { r with lost := 0 }) -- One swap.

theorem acrossConversion (r : Receiver) (openQueue : r.closed = false) (full : r.queued = true) :
    (publish (Subscription.mk (publish r false)).receiver false).lost = r.lost + 2 := by
  simp [publish, openQueue, full] -- One drop on each side of the conversion.

theorem resetOnce (r : Receiver) : (reset r).1 = r.lost ∧ (reset (reset r).2).1 = 0 := by
  exact ⟨rfl, rfl⟩ -- A second reset does not report a stale loss.

theorem closePreserves (r : Receiver) (openQueue : r.closed = false) (full : r.queued = true) :
    let next := publish r true -- A closing overflow still counts.
    next.closed = true ∧ next.queued = true ∧ (reset next).1 = r.lost + 1 := by
  simp [publish, openQueue, full, reset] -- The buffered event remains drainable.

end ReceiverLoss -- The receiver does not change queue admission or wakeups.
