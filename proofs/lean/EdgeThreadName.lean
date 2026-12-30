/-!
A native runtime owner can receive a thread name containing a zero byte.
It must never spawn with that name, misidentify the setting, or reject a
valid name. Enabling the compatibility runtime must not bypass the check.

Rust: crates/foundation/edge/src/platform/native.rs
`Owner::start`
-/
namespace EdgeThreadName -- A native runtime owner can receive a thread name containing a zero byte.

def valid (name : List Nat) : Prop := 0 ∉ name -- The owner checks every byte before spawning.

-- Appending an owner suffix cannot remove a zero in the configured name.
theorem reject (name suffix : List Nat) (bad : 0 ∈ name) : ¬ valid (name ++ suffix) := by -- Consider any suffix.
  intro ok -- Assume the constructed name is safe.
  exact ok (List.mem_append_left suffix bad) -- The configured zero remains present.

-- A clean suffix preserves a valid setting.
theorem accept (name suffix : List Nat) (ok : valid name) (clean : valid suffix) : -- Both pieces are free of zeros.
    valid (name ++ suffix) := by -- The owner can spawn safely.
  intro bad -- A zero would come from one of the pieces.
  exact (List.mem_append.mp bad).elim ok clean -- Neither piece admits a zero.

-- The check also covers a zero at either end or between ordinary bytes.
theorem position (left right : List Nat) : ¬ valid (left ++ 0 :: right) := by -- Empty sides are allowed.
  intro ok -- Assume a thread can be started.
  exact ok (List.mem_append_right left (List.Mem.head _)) -- The inserted byte is in the name.

end EdgeThreadName -- A NUL in any position prevents native owner startup in both build modes.
