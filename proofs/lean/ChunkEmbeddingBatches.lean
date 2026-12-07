-- A caller saves the successful answers from an embedding window. The exact
-- request is the key. A missing answer leaves earlier answers alone, and a
-- retry selects only requests the memo does not answer.
-- Correspondence: resolve_in_windows in
-- crates/database/db/src/write/prepare/embedding_batches.rs and
-- PreparedInputMemo::{get,insert} in crates/engine/query/src/prepared.rs.

namespace ChunkEmbeddingBatches

-- Store a returned vector only if the request has no answer yet.
def remember (memo : Nat → Option Nat) (key : Nat) (answer : Option Nat) :
    Nat → Option Nat :=
  -- Every other request keeps its current answer.
  fun request => if request = key then (memo request).or answer else memo request

-- Adding an answer leaves an answer already saved under the same key intact.
theorem keeps_first (memo : Nat → Option Nat) (key vector : Nat) (answer : Option Nat)
    (saved : memo key = some vector) : remember memo key answer key = some vector := by
  -- The matching key already has a vector, so it wins.
  simp [remember, saved]

-- A vector for a request with no saved answer becomes available by that key.
theorem stores_answer (memo : Nat → Option Nat) (key vector : Nat)
    (missing : memo key = none) : remember memo key (some vector) key = some vector := by
  -- The matching key has no previous vector to take precedence.
  simp [remember, missing]

-- A batch error cannot clear any answer.
theorem failure_keeps_memo (memo : Nat → Option Nat) (key request : Nat) :
    remember memo key none request = memo request := by
  -- An absent response leaves either branch's existing value in place.
  by_cases sameKey : request = key <;> simp [remember, sameKey]

-- An answer for one key cannot change the answer for a different key.
theorem preserves_other (memo : Nat → Option Nat) (key other : Nat) (answer : Option Nat)
    (distinct : other ≠ key) : remember memo key answer other = memo other := by
  -- A different request takes the unchanged branch.
  simp [remember, distinct]

-- The requests a retry still asks for: those the memo does not answer.
def unanswered {α β : Type} [DecidableEq α] (memo : α → Option β) :
    List α → List α :=
  -- Keep only requests with no saved answer.
  List.filter (fun request => (memo request).isNone)

-- A request the memo already answers is never among the retry's requests.
theorem retry_skips_answered {α β : Type} [DecidableEq α] (memo : α → Option β) :
    ∀ (items : List α) (request : α) (answer : β), memo request = some answer →
      request ∉ unanswered memo items := by
  -- Keeping only unanswered requests removes every request the memo answers.
  intro items request answer saved
  simp [unanswered, saved]

end ChunkEmbeddingBatches
