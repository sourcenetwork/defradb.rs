/-!
# DacPolicyAuthor: a held policy body keeps its author across a re-add

The story, in plain words. Adding a DAC policy stores the body under an ID
derived from the definition (and, for a remote ACP, the nonce and creator).
The body also records the DID that added it. A policy the node already holds,
including one written before the author field existed, is never rewritten:
re-adding the same ID reads the held body first and keeps its author, and an
authorless held body stays authorless.

Another caller may store the policy ID between that read and this request's
write, or two overlapping stores may conflict. The losing write adopts the
body the node holds and stores it once more. The competition therefore keeps
the policy: the winner's author is the author the node holds after the add.

Rust anchors: `crates/database/db/src/access/dac/policies.rs`
`DacPolicies::record_author`, `DacPolicies::keep`,
`DacPolicies::adopt_held_body`; `crates/engine/acp/src/zanzibar/store/persistent.rs`
`PersistentZanzibarStore::store_policy`.
-/

namespace DacPolicyAuthor

-- Who a policy body records as its author, or none for a legacy or fetched body.
inductive Author where
  | none
  | caller
  | rival
  deriving DecidableEq, Repr

-- The stored policy body, in the part this proof follows.
structure Body where
  author : Author
  deriving DecidableEq, Repr

-- What the first store attempt answered: it stored the proposed body, the ID
-- already held a body, a concurrent writer won the commit, or another error
-- ended the add.
inductive StoreResult where
  | stored
  | alreadyHeld
  | conflict
  | failed
  deriving DecidableEq, Repr

-- `DacPolicies::record_author`: take the held body's author when the node holds
-- one, else record the caller as the author.
def recordAuthor (held : Option Body) (creator : Author) : Body :=
  match held with
  | some body => body
  | none => { author := creator }

-- `DacPolicies::adopt_held_body`: replace the proposed body with the held one
-- when the node holds it.
def adoptHeld (held : Option Body) (proposed : Body) : Body :=
  match held with
  | some body => body
  | none => proposed

-- `DacPolicies::keep`: store the proposed body. An existing body or a lost
-- commit adopts the held body and stores it once more; the retry is the body
-- the node ends up holding. Any other failure stores nothing.
def keep (held : Option Body) (proposed : Body) (first : StoreResult) : Option Body :=
  match first with
  | .stored => some proposed
  | .alreadyHeld => some (adoptHeld held proposed)
  | .conflict => some (adoptHeld held proposed)
  | .failed => none

-- Re-registering against a held body keeps the author it had.
theorem record_keeps_held_author (held : Body) (creator : Author) :
    (recordAuthor (some held) creator).author = held.author := by
  -- The held body is returned unchanged.
  rfl

-- A held legacy body with no author stays authorless when re-registered.
theorem record_legacy_stays_authorless (creator : Author) :
    (recordAuthor (some { author := .none }) creator).author = .none := by
  -- No author is invented for a body written before the field existed.
  rfl

-- A policy not held yet records the caller as its author.
theorem record_new_takes_creator (creator : Author) :
    (recordAuthor none creator).author = creator := by
  -- The caller is the first author.
  rfl

-- A store that finds the body already held keeps that body whole.
theorem already_held_adopts_body (held : Body) (proposed : Body) :
    keep (some held) proposed .alreadyHeld = some held := by
  -- The adoption branch returns the held body.
  rfl

-- A store that loses its commit to a concurrent writer adopts the winner's
-- body, so the winner's author is preserved.
theorem conflict_adopts_winner (winner : Body) (proposed : Body) :
    keep (some winner) proposed .conflict = some winner := by
  -- The conflict branch adopts the body the node holds.
  rfl

-- The author a node holds after a lost write is the held author, whose body
-- wins over the loser's proposal.
theorem loser_keeps_winners_author (winner : Body) (proposed : Body) :
    (keep (some winner) proposed .conflict).map Body.author = some winner.author := by
  -- The adopted body carries the winner's author.
  rfl

-- Re-registering a held body then keeping it preserves the held author when
-- the write finds it already held or loses its commit to a concurrent writer.
theorem re_register_preserves_author (held : Body) (creator : Author)
    (first : StoreResult) (lost : first = .alreadyHeld ∨ first = .conflict) :
    (keep (some held) (recordAuthor (some held) creator) first).map Body.author
      = some held.author := by
  -- Both lost-write outcomes adopt the held body unchanged.
  rcases lost with heldFirst | heldFirst <;> simp [keep, adoptHeld, heldFirst]

-- A competing writer that stored first keeps its author over the loser's
-- proposal through either lost-write outcome.
theorem winner_author_survives_conflict (winner : Body) (proposed : Body)
    (first : StoreResult) (lost : first = .alreadyHeld ∨ first = .conflict) :
    (keep (some winner) proposed first).map Body.author = some winner.author := by
  -- Every lost-write branch adopts the held winner body.
  rcases lost with heldFirst | heldFirst <;> simp [keep, adoptHeld, heldFirst]

-- A stored body with no held copy before it records the proposed body's author,
-- so a new policy's first author is the caller's.
theorem fresh_store_keeps_proposed_author (proposed : Body) :
    (keep none proposed .stored).map Body.author = some proposed.author := by
  -- The first store writes the proposed body unchanged.
  rfl

end DacPolicyAuthor
