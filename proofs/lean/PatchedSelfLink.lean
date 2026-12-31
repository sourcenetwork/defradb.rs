-- Rust: crates/database/db/src/definition/patch/mod.rs self_kind, prepare_changed
-- Rust: crates/database/db/src/definition/patch/store.rs store_new_version
namespace PatchedSelfLink

-- A patch adds mentor and mentee to Person. Only one person may claim a
-- given mentor. The patch must inspect the new Person, not its old version.
-- A list of mentees, or a reference to a sibling, is a different relation.

inductive Target where                    -- where to look for the opposite end
  | host                                   -- self, with no relative ID
  | sibling                                -- another member of a collection set
  | external                               -- an existing unrelated collection

def opposite (target : Target) (localEnd remoteEnd : Option Bool) : Option Bool := -- true means singular
  match target with                        -- a missing end cannot justify a unique index
  | .host => localEnd                      -- inspect the patched definition
  | .sibling | .external => remoteEnd      -- do not borrow the local end

def request (primary : Bool) (other : Option Bool) : Bool := -- decide whether to ensure uniqueness
  primary && other == some true            -- only a singular opposite on the primary side

theorem patch (primary : Bool) (localEnd remoteEnd : Option Bool) : -- the old version does not decide
    request primary (opposite .host localEnd remoteEnd) = true ↔ -- ensure the index precisely when
    primary = true ∧ localEnd = some true := by -- both conditions are met
  simp [request, opposite]                 -- resolve the host and expand the guard

theorem sibling (primary : Bool) (localEnd remoteEnd : Option Bool) : -- a set member is not this host
    request primary (opposite .sibling localEnd remoteEnd) = request primary remoteEnd := by -- never consult local fields
  rfl                                      -- the nonlocal branch selects the other end

def accepts (unique : Bool) (existing incoming : Option Nat) : Bool := -- write a second link
  !(unique && incoming.isSome && incoming == existing) -- two nulls are not a collision

theorem duplicate (mentor : Nat) :         -- a real mentor is already taken
    accepts (request true (opposite .host (some true) none)) (some mentor) (some mentor) = false := by -- refuse the second link
  simp [accepts, request, opposite]         -- same non-null ID under a unique index

theorem many (existing incoming : Option Nat) : -- a list permits shared targets
    accepts (request true (opposite .host (some false) none)) existing incoming = true := by -- no uniqueness to enforce
  simp [accepts, request, opposite]         -- array opposite defeats the guard

end PatchedSelfLink
