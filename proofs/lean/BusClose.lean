/-!
Two callers close an event bus. Waking a receiver can pause the first caller
after it stops new subscriptions. The second caller must never return while a
raw or document-change sender can still keep its receiver connected.

Rust owner: crates/foundation/events/src/channel_bus.rs
`ChannelBus::close`.
-/
namespace BusClose -- A sender is either reachable to another closer or already disconnected.

structure Registry where -- Represent the state of one subscriber in its registry.
  visible : Bool -- The sender can be reached by another close.
  connected : Bool -- The receiver can still be waiting for data.

def valid (r : Registry) : Prop := r.visible = false → r.connected = false -- No detached open sender.

def disconnect (r : Registry) : Registry := -- Close before publishing an empty registry.
  if r.visible then ⟨false, false⟩ else r -- Concurrent helpers can repeat this operation.

-- A helper sees either a reachable sender or one already disconnected.
theorem closed (r : Registry) (h : valid r) : (disconnect r).connected = false := by -- Never return with an open channel.
  cases r with -- Expose the two flags.
  | mk visible connected => -- A racing registry clear can only remove a closed sender.
    cases visible with -- Check each possible snapshot.
    | false => exact h rfl -- An earlier close already finished this registry.
    | true => rfl -- The helper closes the visible sender itself.

-- Concurrent or repeated closes have the same effect as one successful close.
theorem repeatClose (r : Registry) : disconnect (disconnect r) = disconnect r := by -- A retry is safe.
  cases r with -- Inspect membership, not a shared admission flag.
  | mk visible connected => cases visible <;> rfl -- Both cases become stable.

-- Detaching before closure breaks the guarantee even for one waiting receiver.
theorem detached : ¬valid ⟨false, true⟩ := by -- This is the old early-return window.
  intro h -- Assuming validity would require the channel to be closed.
  exact Bool.noConfusion (h rfl) -- A connected sender cannot already be disconnected.

end BusClose -- Apply to both the raw and document-change registries.
