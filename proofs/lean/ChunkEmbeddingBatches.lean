-- The story: a write asks the embedding model for one vector per text, in
-- windows. Each answer a window gets is saved in the request's memo under the
-- text it answers. A window that fails leaves the answers before it in the
-- memo, and the attempt that carries on asks only for the texts the memo does
-- not answer.
-- What must never happen: saving an answer replaces the one already saved
-- under that text, a failed window throws away the answers the request holds,
-- or the attempt after it asks again for a text the memo answers.
-- Correspondence: resolve_in_windows, resolve_with and fill_missing in
-- crates/database/db/src/write/prepare/embedding_batches.rs and
-- PreparedInputMemo::{get,insert} in crates/engine/query/src/prepared.rs.

namespace ChunkEmbeddingBatches

-- Save a window's answer for `key` unless that text is answered already; an
-- absent answer leaves the memo as it was.
def remember (memo : Nat → Option Nat) (key : Nat) (answer : Option Nat) :
    Nat → Option Nat :=
  -- The answered text keeps its first answer; every other text is untouched.
  fun request => if request = key then (memo request).or answer else memo request

-- The first answer under a text, and only it, is the answer of that text.
theorem keeps_first (memo : Nat → Option Nat) (key vector : Nat) (answer : Option Nat)
    (saved : memo key = some vector) : remember memo key answer key = some vector := by
  -- The text is answered already, so the saved vector wins over the new one.
  simp [remember, saved]

-- A text the memo does not answer takes the answer a window brings it.
theorem stores_answer (memo : Nat → Option Nat) (key vector : Nat)
    (missing : memo key = none) : remember memo key (some vector) key = some vector := by
  -- Nothing is saved under this text, so the new vector is the answer.
  simp [remember, missing]

-- A failure saves no answer, and so takes none away.
theorem failure_keeps_memo (memo : Nat → Option Nat) (key request : Nat) :
    remember memo key none request = memo request := by
  -- With no answer to save, either branch of `remember` keeps the old value.
  by_cases sameKey : request = key <;> simp [remember, sameKey]

-- An answer saved for one text leaves every other text as it was.
theorem preserves_other (memo : Nat → Option Nat) (key other : Nat) (answer : Option Nat)
    (distinct : other ≠ key) : remember memo key answer other = memo other := by
  -- A different text takes the branch that keeps the old value.
  simp [remember, distinct]

-- A window's answers, each saved under its own text.
def save_window (memo : Nat → Option Nat) (window : List (Nat × Nat)) :
    Nat → Option Nat :=
  -- Every text of the window is saved in turn.
  window.foldl (fun memo (entry : Nat × Nat) => remember memo entry.1 (some entry.2)) memo

-- Saving a window leaves every text the window does not hold as it was.
theorem save_window_preserves_other (memo : Nat → Option Nat) (window : List (Nat × Nat))
    (other : Nat) (outside : ∀ entry ∈ window, entry.1 ≠ other) :
    save_window memo window other = memo other := by
  -- Induct over the window, saving one text at a time.
  induction window generalizing memo with
  | nil => simp [save_window]
  | cons entry rest ih =>
    -- The head is a different text than `other`, so it leaves `other` alone.
    have head : entry.1 ≠ other := outside entry (List.mem_cons_self ..)
    have tail : ∀ item ∈ rest, item.1 ≠ other := fun item mem =>
      outside item (List.mem_cons_of_mem _ mem)
    -- Unfold both the goal and the hypothesis so the induction applies.
    have step := ih (remember memo entry.1 (some entry.2)) tail
    simp only [save_window, List.foldl_cons] at step ⊢
    rw [step, preserves_other memo entry.1 other _ (Ne.symm head)]

-- The texts a text-by-text pass still asks for: those the memo does not answer.
def unanswered {α β : Type} [DecidableEq α] (memo : α → Option β) :
    List α → List α :=
  -- Only the texts with no saved answer are asked for again.
  List.filter (fun request => (memo request).isNone)

-- The pass after a failed window never asks again for a text the memo answers.
theorem retry_skips_answered {α β : Type} [DecidableEq α] (memo : α → Option β) :
    ∀ (items : List α) (request : α) (answer : β), memo request = some answer →
      request ∉ unanswered memo items := by
  -- Keeping only the unanswered texts drops every text the memo answers.
  intro items request answer saved
  simp [unanswered, saved]

-- A text of a failed window is not answered, so the pass after it asks again
-- only for the texts it does not answer.
theorem failed_window_text_asked_again (memo : Nat → Option Nat) (text : Nat)
    (missing : memo text = none) : text ∈ unanswered memo [text] := by
  -- The memo answers nothing for this text, so the filter keeps it.
  simp [unanswered, missing]

end ChunkEmbeddingBatches
