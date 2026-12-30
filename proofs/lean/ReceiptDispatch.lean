/-!
A commit owner can hand over events before the engine reports a receipt.
The dispatch worker must never leave the stream asleep, send later events
too soon, repeat or skip a batch, publish an abort, or call a subscriber
inside the engine callback.

Rust: crates/engine/storage/src/backends/regolith/event_order.rs
`EventOrder::bind`, `EventOrder::hand_over`, `EventOrder::drain`
-/
namespace ReceiptDispatch -- A commit owner can hand over events before the engine reports a receipt.

inductive Outcome where -- The engine decides whether this transaction committed.
  | pending | committed | aborted -- A missing receipt and an abort are distinct.

def dispatch (result : Outcome) (events later : List Nat) : List Nat := -- Later events can be ready before the first receipt arrives.
  match result with -- The first unresolved slot holds the stream back.
  | .pending => [] -- The worker must wait for a receipt.
  | .committed => events ++ later -- Deliver this batch before the next one.
  | .aborted => later -- Release only the later committed events.

-- A pending transaction holds back later events without publishing anything.
theorem pending (xs ys : List Nat) : dispatch .pending xs ys = [] := rfl -- A missing receipt is not an abort.

-- A late commit publishes every registered event in order, once.
theorem committed (xs ys : List Nat) : dispatch .committed xs ys = xs ++ ys := rfl -- Keep the original registration order.

-- A late abort releases later commits without publishing its own events.
theorem aborted (xs ys : List Nat) : dispatch .aborted xs ys = ys := rfl -- Only the cancelled batch is omitted.

end ReceiptDispatch -- A late outcome releases the ordered stream without another write.
