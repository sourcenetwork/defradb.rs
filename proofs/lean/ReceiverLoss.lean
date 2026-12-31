/-!
A reader can take the receiver out of its subscription while a publisher
is sending events. If the queue fills, an event is lost. Taking the receiver
must not hide a loss on either side of the handoff or report one loss twice.
Closing a full queue must leave the buffered event available to the reader.

Rust: crates/foundation/events/src/subscription.rs
`into_receiver`, `dropped_count`, `check_and_reset_dropped`
Rust: crates/foundation/events/src/channel_bus.rs
`record_overflow`
-/
namespace ReceiverLoss -- Model each atomic operation at its linearization point.

structure Receiver where -- The registered receiver state.
  lost : Nat -- Overflow notifications since the previous reset.
  queued : Bool -- A one-slot channel is enough to distinguish loss and delivery.
  closed : Bool -- Close-on-overflow does not discard the queued event.

structure Subscription where -- Taking the receiver moves this field out.
  receiver : Receiver -- The producer still updates its counter.

def publish (r : Receiver) (stop : Bool) : Receiver := -- Try to deliver one event, optionally closing on overflow.
  if r.closed then r -- The bus no longer delivers to a closed subscriber.
  else if r.queued then { r with lost := r.lost + 1, closed := stop } -- A full queue loses one.
  else { r with queued := true } -- Admitting a message is not a loss.

def reset (r : Receiver) : Nat × Receiver := (r.lost, { r with lost := 0 }) -- One swap.

-- The receiver counts both drops when a full queue overflows once before the handoff and once after.
theorem acrossConversion (r : Receiver) (openQueue : r.closed = false) (full : r.queued = true) : -- The slot stays occupied.
    (publish (Subscription.mk (publish r false)).receiver false).lost = r.lost + 2 := by -- Neither overflow closes the queue.
  simp [publish, openQueue, full] -- One drop on each side of the conversion.

-- The first reset reports all pending losses and the next reports none if nothing else was lost.
theorem resetOnce (r : Receiver) : (reset r).1 = r.lost ∧ (reset (reset r).2).1 = 0 := by -- Reset the same receiver twice.
  exact ⟨rfl, rfl⟩ -- A second reset does not report a stale loss.

-- Closing on overflow keeps the queued event and adds the rejected event to the loss count.
theorem closePreserves (r : Receiver) (openQueue : r.closed = false) (full : r.queued = true) : -- One event is waiting.
    let next := publish r true -- The next event cannot fit and closes the queue.
    next.closed = true ∧ next.queued = true ∧ (reset next).1 = r.lost + 1 := by -- Inspect both the queue and the count.
  simp [publish, openQueue, full, reset] -- The buffered event remains drainable.

end ReceiverLoss -- The receiver does not change queue admission or wakeups.
