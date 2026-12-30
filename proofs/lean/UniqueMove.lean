-- Two documents once shared an email. Only one holds its entry today.
-- When the other moves, we may free its own slot, never the winner's.
-- Rust: crates/engine/storage/src/index/unique.rs UniqueIndex::update and remove_entry.
namespace UniqueMove -- Work with arbitrary short IDs, not a particular pair of users.

-- An ordinary slot names its holder. A null slot is already private to its writer.
def remove (writer : Nat) (old : Option Nat) : Option Nat :=
  if old = some writer then none else old -- Missing and foreign entries stay as they were.

-- The destination must be free or already belong to the writer before any removal.
def move (writer : Nat) (old dest : Option Nat) : Option Nat × Option Nat :=
  if dest = none ∨ dest = some writer then -- Only those two states admit this writer.
    (remove writer old, some writer) -- Free an owned source, then install the new entry.
  else (old, dest) -- Refusal changes neither slot.

-- Any other document's source entry survives even if the writer moves successfully.
theorem preserved (writer holder : Nat) (different : holder ≠ writer) (dest : Option Nat) :
    (move writer (some holder) dest).1 = some holder := by -- Observe the original slot.
  unfold move -- Look at destination admission first.
  split <;> simp [remove, different] -- Neither branch can remove the other holder.

-- Moving the real holder to a free slot both releases and installs the entry.
theorem released (writer : Nat) :
    move writer (some writer) none = (none, some writer) := by -- The destination is empty.
  simp [move, remove] -- The source check sees our own ID.

-- A destination owned by another writer leaves both original slots intact.
theorem refused (writer holder : Nat) (different : holder ≠ writer) (old : Option Nat) :
    move writer old (some holder) = (old, some holder) := by -- No assumption about the source.
  simp [move, different] -- The destination rejects the move before removal.

end UniqueMove -- Document-specific null keys are checked separately by the step model.
