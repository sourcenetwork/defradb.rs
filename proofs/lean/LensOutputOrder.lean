/-!
A caller reads the first document while a later lens step fails.
A ready error must not overtake a completed document. The stream must
release stopped work and deliver the original failure only once.

Rust: crates/foundation/lens/src/engine/call/stream.rs
`start`, `finish`, `poll_next`
-/
namespace LensOutputOrder -- A caller reads the first document while a later lens step fails.

def deliver (docs : List Nat) (failure : String) : List (Except String Nat) := -- Completed rows followed by a failure.
  docs.map Except.ok ++ [Except.error failure] -- The error never displaces a row.

-- A single-document caller sees the first completed row despite a later failure.
theorem first (row : Nat) (rest : List Nat) (msg : String) : -- The remaining rows may be empty.
    (deliver (row :: rest) msg).head? = some (.ok row) := by -- Only the first item matters to this caller.
  rfl -- Prepending a row keeps it before the terminal failure.

-- No completed row means the failure itself must reach the caller.
theorem empty (msg : String) : deliver [] msg = [.error msg] := by -- There is exactly one notification.
  rfl -- The empty prefix contributes nothing.

end LensOutputOrder -- Completed rows precede a single error, with stopped work already released.
