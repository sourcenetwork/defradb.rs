/-!
# CommitStatus: what `status` a commit shows in `_commits`

The story, in plain words. Every change to a document writes blocks. A
create or an update writes one block per changed field and one composite
block (`_C`) that links them; a delete writes only a composite block, with
no field links. The composite carries a status number: 1 (active) for a
create or an update, 2 (deleted) for a delete. A branchable collection also
writes a collection block per change, which carries no status.

Who acts: the writers (`write_delete_block_with_inputs` and the create and
update block builders), which pick the status number, and the commit reader
(`CommitsFetcher::get_status`), which turns a block into the `status` a
`_commits` row shows: `ACTIVE`, `DELETED` or null.

What must never happen:
- a field or collection commit showing a status (`non_composite_shows_none`):
  those blocks carry none, so anything shown would be made up;
- a composite a writer made showing null (`written_composite_shows_status`);
- a delete showing anything but `DELETED`, or a create or an update showing
  anything but `ACTIVE` (`delete_shows_deleted`, `create_shows_active`,
  `update_shows_active`);
- `DELETED` appearing on a commit a delete did not write
  (`deleted_only_from_a_delete`), which would make the status an unreliable
  sign of a deletion;
- the two names being equal, so that a client could not tell them apart
  (`names_distinct`).

Rust anchors:
- `CommitsFetcher::get_status` in `crates/database/db/src/read/commits/delta.rs`;
- `DocumentStatus::from_u8` and `DocumentStatus::commit_status_name` in `crates/foundation/defra-core/src/block_signature.rs`;
- `write_delete_block_with_inputs` in `crates/database/db/src/block/builder/write.rs`.
-/

namespace CommitStatus

/-! ## 1. Blocks and statuses -/

-- The kinds of block a `_commits` row can come from.
inductive Block where
  | composite (status : Nat)   -- a document's `_C` block, with its status number
  | field                      -- one field's block (LWW, counter, immutable…)
  | collection                 -- a branchable collection's own block
  deriving DecidableEq

-- A document status, as `DocumentStatus` in defra-core names it.
inductive DocStatus where
  | active                     -- status number 1
  | deleted                    -- status number 2
  deriving DecidableEq

-- `DocumentStatus::from_u8`: 1 is active, 2 is deleted, anything else is
-- no status at all.
def fromNat : Nat → Option DocStatus
  | 1 => some .active          -- written by a create or an update
  | 2 => some .deleted         -- written by a delete
  | _ => none                  -- never written; shown as null

-- `DocumentStatus::commit_status_name`: the GraphQL enum value.
def name : DocStatus → String
  | .active => "ACTIVE"        -- the enum's first value
  | .deleted => "DELETED"      -- the enum's second value

-- `CommitsFetcher::get_status`: a composite shows its status, every other
-- block shows null (`none`).
def shown : Block → Option DocStatus
  | .composite s => fromNat s  -- read the composite's status number
  | .field => none             -- field blocks carry no status
  | .collection => none        -- collection blocks carry no status

/-! ## 2. What the writers write -/

-- A create's composite: status 1 (`status: 1` in the block builder).
def createBlock : Block := .composite 1
-- An update's composite: status 1 as well.
def updateBlock : Block := .composite 1
-- A delete's composite: status 2 (`write_delete_block_with_inputs`).
def deleteBlock : Block := .composite 2

-- The composites a writer can produce: one of the three above.
def written (b : Block) : Prop :=
  b = createBlock ∨ b = updateBlock ∨ b = deleteBlock

/-! ## 3. Promises -/

-- Promise: a field or collection commit always shows null.
theorem non_composite_shows_none (b : Block)
    (h : ∀ s, b ≠ .composite s) : shown b = none := by
  cases b with
  | composite s => exact absurd rfl (h s)   -- ruled out by the hypothesis
  | field => rfl                            -- fields show null
  | collection => rfl                       -- collections show null

-- Promise: a delete's composite shows `DELETED`.
theorem delete_shows_deleted : shown deleteBlock = some .deleted := rfl

-- Promise: a create's composite shows `ACTIVE`.
theorem create_shows_active : shown createBlock = some .active := rfl

-- Promise: an update's composite shows `ACTIVE`.
theorem update_shows_active : shown updateBlock = some .active := rfl

-- Promise: every composite a writer produces shows a status, never null.
theorem written_composite_shows_status (b : Block) (h : written b) :
    (shown b).isSome := by
  rcases h with rfl | rfl | rfl <;> rfl     -- each writer's block, checked

-- Promise: among written blocks, `DELETED` comes only from a delete, so a
-- client can read it as the sign of a deletion.
theorem deleted_only_from_a_delete (b : Block) (h : written b)
    (d : shown b = some .deleted) : b = deleteBlock := by
  rcases h with rfl | rfl | rfl             -- try each writer
  · exact absurd d (by decide)              -- a create shows ACTIVE
  · exact absurd d (by decide)              -- an update shows ACTIVE
  · rfl                                     -- the delete itself

-- Promise: the two enum values are different strings.
theorem names_distinct : name .active ≠ name .deleted := by
  decide                                    -- "ACTIVE" ≠ "DELETED"

end CommitStatus
