/-!
A store caller opens a directory or checks a rewritten copy. The engine can
fail during open, read, write, verification or close. The adapter must never
erase the action, kind or OS code, classify by wording, or turn a tally
mismatch into a device failure.

Rust: `crates/engine/storage/src/backends/regolith/mod.rs` `engine_failure`
Rust: `crates/engine/storage/src/backends/regolith/rewrite/copy.rs` `verify_and_mark`
-/
namespace StoreOpenCause -- Compare the engine's error with what the store caller receives.

structure Cause where -- These facts describe the original operating-system failure.
  kind : Nat -- The device chooses the I/O class, not the diagnostic.
  code : Option Int -- Some failures have a raw operating-system code.

inductive Engine where -- The adapter has three cases to handle.
  | io (cause : Cause) -- An operation failed directly.
  | walLatched (source : Cause) -- The log remembers an earlier failed write.
  | other -- The engine did not supply an I/O cause.

inductive Failure where -- The caller can distinguish these public errors.
  | io (cause : Cause) -- The failed operation reports an I/O error.
  | walLatched (source : Cause) -- The log still reports the original failure.
  | backend -- A backend diagnostic has no device evidence.

def annotate (step : String) : Engine → String × Failure -- Keep the operation with the translated error.
  | .io c => (step, .io c) -- Pass through the device evidence.
  | .walLatched c => (step, .walLatched c) -- Do not turn a latch into ordinary I/O.
  | .other => (step, .backend) -- Do not infer I/O from the message.

def checkCopy (sameTally : Bool) : Option Failure := -- Verification compares the copy separately.
  if sameTally then none else some .backend -- A disagreement is not an engine I/O failure.

-- A direct I/O error keeps both the kind and the optional OS code.
theorem device (step : String) (c : Cause) : (annotate step (.io c)).2 = .io c := rfl -- The whole cause survives.

-- A latched log failure keeps its tag as well as the original device cause.
theorem latched (step : String) (c : Cause) : (annotate step (.walLatched c)).2 = .walLatched c := rfl -- The latch survives.

-- Other engine failures never acquire an I/O cause.
theorem backend (step : String) : (annotate step .other).2 = .backend := rfl -- No device error is invented.

-- Each engine error identifies the failed operation.
theorem action (step : String) (e : Engine) : (annotate step e).1 = step := by -- Check all three translations.
  cases e <;> rfl -- Each arm returns the supplied operation.

-- A copy mismatch reports a backend error rather than a device failure.
theorem mismatch : checkCopy false = some .backend := rfl -- The tallies disagree.

end StoreOpenCause -- Opening a store retains the action and the device evidence.
