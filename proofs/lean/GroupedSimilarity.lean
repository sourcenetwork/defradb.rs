/-!
A reader asks for at most a fixed number of passages from each book. Each new
passage is placed after the passages that rank at least as high. Keeping the
front of that list must preserve rank order and fit the reader's limit. A
passage's rank comes from whichever scoring the reader selected, a vector
similarity or a `BM25` over the chunk text; the ordering laws read only the
number, so they hold for both.

A `BM25` adds one thing to that rank: it answers zero for a passage holding none
of the query's terms, and a zero score then means the passage was not scored at
all. The admission guard drops such a passage before any ranking looks at it, so
the laws below never see one. `admitted_keeps_exactly` says the guard keeps
exactly the rows it calls scored, `scored_kept` that a positive score survives
it, and `unscored_dropped` that an unscored passage never reaches the page.

Code: crates/engine/query/src/plan/grouped_similarity.rs, GroupedSimilarityNode::rank
(the admission guard, `ZeroScore::NotScored`) and insert_passage.
-/

namespace GroupedSimilarity

-- Only the relative order matters. Integers represent score ranks and natural numbers
-- represent document IDs in the order used by Rust's document ID comparison.
structure Passage where
  score : Int
  docId : Nat

-- A higher score comes first. When scores match, the smaller document ID comes first.
def precedes (a b : Passage) : Prop :=
  b.score < a.score ∨ (a.score = b.score ∧ a.docId ≤ b.docId)

-- The insertion decision checks the two keys in rank order.
instance (a b : Passage) : Decidable (precedes a b) :=
  inferInstanceAs (Decidable (_ ∨ (_ ∧ _)))

-- If the first passage precedes the second and the second precedes the third,
-- the first also precedes the third.
theorem precedes_trans {a b c : Passage} (ab : precedes a b) (bc : precedes b c) :
    precedes a c := by
  -- Compare the scores and, when they are all equal, the document IDs.
  unfold precedes at *
  omega

-- If the current passage cannot stay ahead of the incoming one, their order can be reversed.
theorem precedes_of_not {a b : Passage} (h : ¬ precedes a b) : precedes b a := by
  -- Either the other score is higher or the other ID is smaller at the same score.
  unfold precedes at *
  omega

-- The admission guard `GroupedSimilarityNode::rank` runs before any ranking.
-- Under `ZeroScore::NotScored`, which is what a `BM25` alias uses, a passage
-- whose score is not positive holds none of the query's terms: the select never
-- scored it, so it may not compete for a place on the page. Under
-- `ZeroScore::Ranked`, which is what a vector similarity uses, a zero is a score
-- like any other, so every row competes. Rust writes the test as `score <= 0.0`,
-- which `0 < p.score` mirrors for every score a BM25 returns (a finite number,
-- never NaN): the integer scores here only stand for rank order, so the model has
-- no NaN to admit.
def admits (notScored : Bool) (p : Passage) : Bool :=
  !notScored || decide (0 < p.score)

-- The guard's answer is yes exactly when the switch is off or the select scored the row.
theorem admits_iff (notScored : Bool) (p : Passage) :
    admits notScored p = true ↔ notScored = false ∨ 0 < p.score := by
  -- Check the switch and the score, the guard's two keys, in that order.
  unfold admits
  simp

-- The rows the guard lets through: the page is ranked from these alone.
def admitted (notScored : Bool) (rows : List Passage) : List Passage :=
  rows.filter (admits notScored)

-- The guard keeps exactly the rows it calls scored: a row is on the page's list
-- only if it was a row of the result and the guard answered yes for it.
theorem admitted_keeps_exactly (notScored : Bool) (rows : List Passage) (p : Passage) :
    p ∈ admitted notScored rows ↔ p ∈ rows ∧ admits notScored p = true := by
  -- Filtering keeps a row exactly when the predicate holds of it.
  unfold admitted
  exact List.mem_filter

-- A row the select scored survives the guard.
theorem scored_kept (rows : List Passage) (p : Passage) (member : p ∈ rows)
    (scored : 0 < p.score) : p ∈ admitted true rows := by
  -- A positive score is the second half of the guard's question.
  rw [admitted_keeps_exactly]
  exact ⟨member, (admits_iff true p).mpr (Or.inr scored)⟩

-- Under `NotScored`, a row without a positive score never reaches the ranking.
theorem unscored_dropped (rows : List Passage) (p : Passage) (unscored : ¬ 0 < p.score) :
    p ∉ admitted true rows := by
  -- The guard's first key is the switch itself, so a row it refuses is dropped
  -- whatever its score, and a row it keeps needs a score the passage has not got.
  intro member
  obtain ⟨-, kept⟩ := (admitted_keeps_exactly true rows p).mp member
  rcases (admits_iff true p).mp kept with switchOff | positive
  · exact absurd switchOff (by decide)
  · exact unscored positive

-- Walk past every passage Rust's partition predicate accepts.
def insertRanked (incoming : Passage) : List Passage → List Passage
  -- At the end there is nothing left to compare.
  | [] => [incoming]
  -- Keep this entry first if it ranks at least as high, including an equal key.
  | first :: rest =>
    -- Otherwise insert immediately before it.
    if precedes first incoming then first :: insertRanked incoming rest else incoming :: first :: rest

-- A passage in the expanded list was either just inserted or already present.
theorem mem_insertRanked {incoming row : Passage} {rows : List Passage} :
    row ∈ insertRanked incoming rows ↔ row = incoming ∨ row ∈ rows := by
  -- Check the empty list and then both insertion decisions at its first entry.
  induction rows with
  | nil => simp [insertRanked]
  | cons first rest ih =>
    by_cases h : precedes first incoming
    -- Keeping the first entry moves the insertion into the rest of the list.
    · simp [insertRanked, h, ih, or_left_comm]
    -- Inserting before the first entry leaves the rest of the list as it was.
    · simp [insertRanked, h]

-- Every earlier passage still precedes every later passage after insertion.
theorem insertRanked_ordered (incoming : Passage) (rows : List Passage)
    (ordered : rows.Pairwise precedes) : (insertRanked incoming rows).Pairwise precedes := by
  -- Start with the empty list and then extend the proof one entry at a time.
  induction rows with
  | nil => simp [insertRanked]
  | cons first rest ih =>
    -- The original first entry precedes every entry in the already ordered tail.
    obtain ⟨firstBeforeRest, restOrdered⟩ := List.pairwise_cons.mp ordered
    by_cases h : precedes first incoming
    -- Keep the first entry and insert into the ordered tail.
    · rw [insertRanked, if_pos h, List.pairwise_cons]
      refine ⟨?_, ih restOrdered⟩
      intro row member
      -- The first entry precedes both the incoming passage and all original tail entries.
      rcases mem_insertRanked.mp member with rfl | old
      · exact h
      · exact firstBeforeRest row old
    -- Put the incoming passage first and leave the original list in place.
    · rw [insertRanked, if_neg h, List.pairwise_cons]
      refine ⟨?_, ordered⟩
      intro row member
      -- The incoming passage precedes the first entry and therefore the rest.
      have incomingBeforeFirst := precedes_of_not h
      rcases List.mem_cons.mp member with rfl | old
      · exact incomingBeforeFirst
      · exact precedes_trans incomingBeforeFirst (firstBeforeRest row old)

-- For a buffer already within the limit, Rust's skip or pop retains this prefix.
def insertPassage (budget : Nat) (incoming : Passage) (rows : List Passage) : List Passage :=
  -- Inserting beyond the prefix leaves it intact. Inserting inside it drops any extra entry.
  (insertRanked incoming rows).take budget

-- Trimming the list after insertion preserves the order.
theorem passage_ordered (budget : Nat) (incoming : Passage) (rows : List Passage)
    (ordered : rows.Pairwise precedes) : (insertPassage budget incoming rows).Pairwise precedes := by
  -- Every pair in the retained prefix was in the expanded list in the same order.
  exact (insertRanked_ordered incoming rows ordered).sublist (List.take_sublist _ _)

-- The result never holds more passages than requested.
theorem passage_bound (budget : Nat) (incoming : Passage) (rows : List Passage) :
    (insertPassage budget incoming rows).length ≤ budget := by
  -- Taking a prefix keeps at most the requested number of entries.
  rw [insertPassage, List.length_take]
  exact Nat.min_le_left _ _

-- With one slot, a strictly higher score wins regardless of document ID.
theorem higher_score_wins (higher lower : Passage) (scores : lower.score < higher.score) :
    insertPassage 1 higher [lower] = [higher] := by
  -- A lower score cannot stay ahead even if its ID is smaller.
  have behind : ¬ precedes lower higher := by
    unfold precedes
    omega
  simp [insertPassage, insertRanked, behind]

-- With one slot and equal scores, the smaller document ID wins.
theorem smaller_doc_id_wins (smaller larger : Passage)
    (scores : smaller.score = larger.score) (ids : smaller.docId < larger.docId) :
    insertPassage 1 smaller [larger] = [smaller] := by
  -- The larger document ID cannot stay ahead when the scores match.
  have behind : ¬ precedes larger smaller := by
    unfold precedes
    omega
  simp [insertPassage, insertRanked, behind]

end GroupedSimilarity
