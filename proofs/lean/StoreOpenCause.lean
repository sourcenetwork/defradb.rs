/-!
A store caller opens a directory or checks a rewritten copy. The engine can
fail during open, read, write, verification or close. The adapter must never
erase the action, kind or OS code, classify by wording, or turn a tally
mismatch into a device failure.

Rust: crates/engine/storage/src/backends/regolith/mod.rs
`engine_failure`
-/
namespace StoreOpenCause -- A store caller opens a directory or checks a rewritten copy. The engine can

structure Cause where -- These facts describe the original operating-system failure.
  kind : Nat -- The device chooses the I/O class, not the diagnostic.
  code : Option Int -- Some failures have a raw operating-system code.

def annotate (step : String) (cause : Option Cause) : String × Option Cause := -- Keep the action alongside the original failure.
  (step, cause) -- A tally mismatch has no device cause.

-- Adding the action cannot change the I/O kind or erase the OS code.
theorem device (action : String) (c : Cause) : (annotate action (some c)).2 = some c := rfl -- Keep both facts together.

-- The diagnostic still identifies the action for any cause.
theorem action (step : String) (c : Option Cause) : (annotate step c).1 = step := rfl -- The caller knows which operation failed.

-- A copy comparison failure must not invent an operating-system error.
theorem mismatch (step : String) : (annotate step none).2 = none := rfl -- Verification is separate from I/O.

end StoreOpenCause -- Opening a store retains the action and the device evidence.
