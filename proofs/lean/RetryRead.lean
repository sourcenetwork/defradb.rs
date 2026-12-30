/-!
A peer records a delivery failure or asks when it can try again. Its clock
can be missing, unreadable or set in the future. A reader must never treat
invalid bytes as a new schedule or silently defer the attempt.

Rust: crates/engine/storage/src/stores/peerstore.rs RegisterScopeMarkerAttempt::run, load_scope_markers, push_retry_marker_stats, admit_push_scope
-/
namespace RetryRead -- Separate the optional row from the result of decoding its bytes.

inductive Row where -- A present row carries the result of parsing its schedule.
  | absent -- No peer clock has been stored.
  | present (clock : Except Unit Nat) -- A deadline or the decoder's error.

def read (row : Row) : Except Unit (Option Nat) := -- Keep absence inside a successful result.
  match row with -- Transpose optional presence and decode success.
  | .absent => .ok none -- Page loading may choose the initial cursor.
  | .present (.error e) => .error e -- Return the cause instead of a fabricated deadline.
  | .present (.ok deadline) => .ok (some deadline) -- The stored deadline survives.

def admit (now : Nat) (row : Row) : Except Unit Bool := -- A live push also needs a peer clock.
  match read row with -- Do not turn malformed state into a normal refusal.
  | .error e => .error e -- Return the typed cause.
  | .ok none => .ok false -- No live schedule.
  | .ok (some deadline) => .ok (decide (deadline ≤ now)) -- Wait while a receiver hint is active.

-- An unreadable row is neither an absent schedule nor a wait.
theorem invalid (now : Nat) (e : Unit) : read (.present (.error e)) = .error e ∧ admit now (.present (.error e)) = .error e := by -- Both paths preserve the error.
  exact ⟨rfl, rfl⟩ -- Neither fallback is taken.

-- Absence stays an ordinary negative admission decision.
theorem absent (now : Nat) : admit now .absent = .ok false := by -- A missing clock is not malformed.
  rfl -- The admission check stops here.

-- A valid future deadline remains an ordinary wait, not an error.
theorem future (now deadline : Nat) (h : now < deadline) : admit now (.present (.ok deadline)) = .ok false := by -- The hint has not elapsed.
  simp [admit, read, Nat.not_le.mpr h] -- The clock comparison is false.

end RetryRead -- The real store fixture checks the bytes, cursor, marker and cause.
