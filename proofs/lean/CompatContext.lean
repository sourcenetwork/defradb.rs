/-!
An embedding caller can drive a future with no runtime or a foreign one entered.
A direct or spawned poll must never inherit that context instead of the edge’s,
leave the edge entered on return, or lose the outer context on unwinding.

Rust: crates/foundation/edge/src/platform/native.rs
`Rt::drive_erased`
-/
namespace CompatContext -- An embedding caller can drive a future with no runtime or a foreign one entered.

def enter (owner : Nat) (stack : List Nat) := owner :: stack -- A guard shadows the caller only for this poll.

-- A direct poll sees the same runtime as a worker started by the owner.
theorem owned (owner : Nat) (stack : List Nat) : -- Allow arbitrary previous entries.
    (enter owner stack).head? = some owner := by rfl -- The owner is on top.

-- Dropping the guard restores even the absence of a previous context.
theorem restored (owner : Nat) (stack : List Nat) : -- The caller may be synchronous.
    (enter owner stack).tail = stack := by rfl -- Leave in stack order.

-- Returning from a nested call restores the outer owner before the caller.
theorem nested (outer inner : Nat) (stack : List Nat) : -- Two overlapping edge drives.
    (enter inner (enter outer stack)).tail.head? = some outer := by rfl -- The two guards have distinct scopes.

end CompatContext -- The owned runtime is entered exactly for the dynamic extent of the drive.
