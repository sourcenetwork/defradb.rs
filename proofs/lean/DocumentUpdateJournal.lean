/-!
One committed document block may be observed repeatedly, including through
replication retries. The journal records it once per collection and document,
but distinct blocks for the same document remain distinct. A document is named
by its node-local short ID, so one created again after a full truncate is a new
document here, and its blocks are recorded again even when they repeat old
ones. A merged block that left its document unchanged is not recorded at all. A reader pages the journal
in order, and sees only rows of documents that are alive and that it is
authorized to read.

Who is authorized is what the policy's relationship log says: a delete and a
purge leave it alone, so a deleted document keeps its access and the page
itself drops the rows of deleted documents; a document whose create the log
does not hold is nobody's. A provider outside the page's transaction answers
from the state of the moment, and the page then looks again and drops what is
deleted by then. A provider bound to the page's transaction uses an
unvalidated snapshot: deciding a page does not take part in the transaction's
commit validation.

The arrival journal's page passes its rows through the same gate, so what is
proved here about which rows a reader sees holds for its rows too.

Rust owners: crates/database/db/src/event/updates.rs (record, read, rows, once_key),
crates/database/db/src/event/arrivals.rs (read),
crates/database/db/src/event/gate.rs (Gate::decide, Gate::confirm), and the
document update and merge writers that append the journal entry in the
document transaction.
-/

namespace DocumentUpdateJournal

-- An update belongs to one collection, one document, and one committed block.
-- The document is its short ID: each creation of a document takes a new one.
structure Update where
  collection : Nat
  document : Nat
  block : String
  deriving DecidableEq, Repr

-- A repeated committed block does not add another row.
def appendOnce (journal : List Update) (update : Update) : List Update :=
  if update ∈ journal then journal else journal ++ [update]

-- A merged block is recorded only when it changed its document.
def recordMerged (changed : Bool) (journal : List Update) (update : Update) : List Update :=
  if changed then appendOnce journal update else journal

-- A reader sees a row only when its document is authorized and not deleted.
def visible (allowed deleted : Update → Bool) (journal : List Update) : List Update :=
  journal.filter (fun update => allowed update && !deleted update)

-- What the log authorizes: a document whose create it holds, for a reader
-- the log grants. A document it does not know is nobody's.
def byLog (known granted : Update → Bool) (update : Update) : Bool :=
  known update && granted update

-- What a provider outside the page's transaction lets through: the
-- documents the reader is authorized for, deleted or not.
def admittedOutside (allowed : Update → Bool) (journal : List Update) : List Update :=
  journal.filter (fun update => allowed update)

-- The page's second look drops every row whose document is deleted by then.
def confirmed (deleted : Update → Bool) (admitted : List Update) : List Update :=
  admitted.filter (fun update => !deleted update)

-- A page holds at most `limit` rows, starting right after the checkpoint.
def page (journal : List Update) (after limit : Nat) : List Update :=
  (journal.drop after).take limit

-- The once key of one collection: the document's short ID in a fixed number
-- of bytes, then the block. `width` stands for the short ID field, which Rust
-- writes as eight big-endian bytes.
def onceKey (width : Nat → List Nat) (document : Nat) (block : List Nat) : List Nat :=
  width document ++ block

-- Retrying the same committed update leaves the journal unchanged.
theorem append_idempotent (journal : List Update) (update : Update) :
    appendOnce (appendOnce journal update) update = appendOnce journal update := by
  by_cases h : update ∈ journal <;> simp [appendOnce, h]

-- A different block on the same document is not treated as the old update.
theorem different_blocks_are_distinct (collection document : Nat) (a b : String)
    (h : a ≠ b) : Update.mk collection document a ≠ Update.mk collection document b := by
  intro same
  exact h (congrArg Update.block same)

-- A merged block that changed nothing leaves the journal as it was.
theorem superseded_adds_no_row (journal : List Update) (update : Update) :
    recordMerged false journal update = journal := by
  simp [recordMerged]

-- A row that fails the access check cannot appear in the reader's page.
theorem unauthorized_not_visible (allowed deleted : Update → Bool) (journal : List Update)
    (update : Update) (h : allowed update = false) :
    update ∉ visible allowed deleted journal := by
  simp [visible, h]

-- A row of a deleted document cannot appear either, whoever is reading.
theorem deleted_not_visible (allowed deleted : Update → Bool) (journal : List Update)
    (update : Update) (h : deleted update = true) :
    update ∉ visible allowed deleted journal := by
  simp [visible, h]

-- A row of a document the log does not know cannot appear in a page, whoever
-- the log would grant once it knew it.
theorem unknown_not_visible (known granted deleted : Update → Bool)
    (journal : List Update) (update : Update) (h : known update = false) :
    update ∉ visible (byLog known granted) deleted journal := by
  -- The log authorizes nobody for it, so the page's filter drops it.
  simp [visible, byLog, h]

-- After the second look, every row left is one the reader is authorized
-- for, with no condition on when a document leaves the log: nothing does.
theorem confirmed_rows_are_allowed (allowed deleted : Update → Bool)
    (journal : List Update) (update : Update)
    (kept : update ∈ confirmed deleted (admittedOutside allowed journal)) :
    allowed update = true := by
  -- Kept rows passed the provider's filter, which asks for authorization.
  simp only [confirmed, admittedOutside, List.mem_filter] at kept
  exact kept.1.2

-- After the second look, no row left is of a document deleted by then.
theorem confirmed_rows_are_alive (allowed deleted : Update → Bool)
    (journal : List Update) (update : Update)
    (kept : update ∈ confirmed deleted (admittedOutside allowed journal)) :
    deleted update = false := by
  -- Kept rows passed the second look, which asks that the document be alive.
  simp only [confirmed, admittedOutside, List.mem_filter, Bool.not_eq_true'] at kept
  exact kept.2

-- A page never holds more rows than its limit.
theorem page_within_limit (journal : List Update) (after limit : Nat) :
    (page journal after limit).length ≤ limit := by
  simp [page, List.length_take, Nat.min_le_left]

-- Two pages read one after the other hold exactly the rows of one larger
-- page: nothing between them is skipped, and nothing is read twice.
theorem pages_join (journal : List Update) (after first second : Nat) :
    page journal after first ++ page journal (after + first) second
      = page journal after (first + second) := by
  simp [page, List.take_add, List.drop_drop]

-- Two once keys are equal only for the same document and the same block, as
-- long as the short ID field has one size and tells short IDs apart. So a
-- document created again, under a new short ID, never meets an old once key.
theorem once_key_injective (width : Nat → List Nat) (size : Nat)
    (fixed : ∀ n, (width n).length = size)
    (distinct : ∀ m n, width m = width n → m = n)
    (document document' : Nat) (block block' : List Nat)
    (same : onceKey width document block = onceKey width document' block') :
    document = document' ∧ block = block' := by
  unfold onceKey at same
  have lengths : (width document).length = (width document').length := by
    rw [fixed, fixed]
  have ⟨fields, rest⟩ := List.append_inj same lengths
  exact ⟨distinct _ _ fields, rest⟩

end DocumentUpdateJournal
