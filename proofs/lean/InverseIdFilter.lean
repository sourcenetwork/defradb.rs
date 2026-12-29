-- Rust: crates/engine/query/src/planner/builder/filter_prep.rs prepare_filter
namespace InverseIdFilter -- Rules for matching a related document by its ID.

-- The parent scan can only see a stored foreign key. An inverse relation
-- is resolved by joining on the other collection, even if an ID slot exists.
def push (primary slot single : Bool) := primary && slot && single -- local test is legal

def eligible (primary slot single : Bool) (localId joined : Option Nat) (target : Nat) := -- Apply a local check first, then verify the joined publisher.
  (!push primary slot single || localId == some target) && joined == some target -- join still checks identity

-- On the inverse side only the joined document can establish a match.
theorem inverse (slot single : Bool) (id : Nat) (joined : Option Nat) : -- Any slot, target and joined row.
    eligible false slot single none joined id = (joined == some id) := by -- no empty-slot veto
  simp [eligible, push] -- The unowned slot cannot cause the scan to reject the book.

-- Testing a real local key early does not change membership.
theorem primary (id : Nat) (row : Option Nat) : -- local test preserves the matching rows
    eligible true true true row row id = (row == some id) := by -- The local and joined IDs denote the same document.
  simp [eligible, push] -- Checking that same ID twice is equivalent to checking it once.

-- An orphan cannot satisfy equality to a publisher ID.
theorem orphan (id : Nat) : -- an inverse equality still needs a real witness
    eligible false true true none none id = false := by rfl -- An absent publisher cannot have the requested ID.

end InverseIdFilter -- End of the relation filter rules.
