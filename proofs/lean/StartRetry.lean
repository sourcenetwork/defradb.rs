/-!
An operator can replace the file’s retry intervals when starting a node.
The loader must never reject a repaired file, accept empty or zero effective
intervals, ignore a valid override, or skip checks for a different command.

Rust: crates/entry-points/cli/src/config/mod.rs
`Config::load`, `Config::validate`, `Config::retry_schedule`
-/
namespace StartRetry -- An operator can replace the file’s retry intervals when starting a node.

def effective (file : List Nat) (flag : Option (List Nat)) := flag.getD file -- An explicit list replaces, not extends.
def valid (xs : List Nat) : Prop := xs ≠ [] ∧ 0 ∉ xs -- Every configured delay is positive.

-- Even an empty file schedule can be replaced by a valid option.
theorem replaced (file xs : List Nat) (h : valid xs) : valid (effective file (some xs)) := h -- Only the flag matters.

-- Without an override the original file must pass the same check.
theorem file (xs : List Nat) : valid (effective xs none) ↔ valid xs := by rfl -- Other commands keep file validation.

-- An invalid override cannot borrow validity from the file.
theorem invalid (file xs : List Nat) (bad : xs = [] ∨ 0 ∈ xs) : -- Either form of invalid input suffices.
    ¬ valid (effective file (some xs)) := by -- Check the effective value.
  intro h -- Suppose startup accepted the replacement.
  exact bad.elim h.1 h.2 -- Both cases contradict validation.

end StartRetry -- Start checks the override when present and otherwise checks the file.
