-- The story. A reader asks for the notes that best match some words, best
-- first, and only wants one page of them. The search already knows the score
-- of every note that holds one of the words. A note that holds none scores 0.
-- The slow way reads every note, sorts them all by score and cuts the page.
-- The quick way reads the matching notes best first, then the notes that match
-- nothing in the order they are stored, and stops as soon as the page is full.
-- What must never happen: the two ways give the reader a different list.
-- Rust: crates/engine/query/src/planner/fulltext_page.rs best_first, Floor and
-- RankedMatches; crates/engine/query/src/plan/scan/ranked.rs RankedScan::next_read.
namespace FulltextPage -- Keep these names local to this proof.
-- A note is where it is stored (its number) and its score. A bigger score is a
-- better match, and whole numbers are enough because only the order matters.
abbrev Note := Nat × Nat
-- `a` may come before `b` when it scores better, or the same and is stored
-- first. This is the one rule both ways sort by.
def before (a b : Note) : Bool := decide (b.2 < a.2 ∨ (a.2 = b.2 ∧ a.1 ≤ b.1))
-- The rule carries over a step: a before b and b before c put a before c.
theorem before_trans (a b c : Note) : before a b → before b c → before a c := by
  simp only [before, decide_eq_true_eq]  -- Say the rule in plain comparisons.
  omega  -- What is left is arithmetic on scores and places.
-- Any two notes can be put in order, one way or the other.
theorem before_total (a b : Note) : before a b || before b a := by
  simp only [before, Bool.or_eq_true, decide_eq_true_eq]  -- The same comparisons again.
  omega  -- One score is bigger, or they are equal and one place is first.
-- Two notes that may each come before the other are the same note: the order
-- never leaves a choice, so there is exactly one right list.
theorem before_antisymm (a b : Note) (ab : before a b) (ba : before b a) : a = b := by
  simp only [before, decide_eq_true_eq] at ab ba  -- Both directions as comparisons.
  exact Prod.ext (by omega) (by omega)  -- So the places and the scores are equal.
-- The slow way: sort everything there is.
def sorted (notes : List Note) : List Note := notes.mergeSort before
-- Any list in the right order that holds the same notes IS the sorted list.
theorem only_one_order (l notes : List Note) (inOrder : l.Pairwise (fun a b => before a b))
    (same : l.Perm notes) : l = sorted notes :=
  List.Perm.eq_of_sorted (fun a b _ _ => before_antisymm a b) inOrder  -- No two orders differ.
    (List.sorted_mergeSort before_trans before_total notes)  -- The slow list is in order.
    (same.trans (List.mergeSort_perm notes before).symm)  -- And holds the same notes.
-- Sorting in two batches is the same as sorting once, when every note of the
-- first batch may come before every note of the second. The scan sorts only the
-- page's best matches first, and more only if the page still has room.
theorem two_batches (first rest : List Note)
    (better : ∀ a ∈ first, ∀ b ∈ rest, before a b) :
    sorted first ++ sorted rest = sorted (first ++ rest) := by
  apply only_one_order  -- It is enough to show the order and the contents.
  · rw [List.pairwise_append]  -- In order inside each batch, and across them.
    refine ⟨List.sorted_mergeSort before_trans before_total first,  -- Inside the first.
      List.sorted_mergeSort before_trans before_total rest, ?_⟩  -- Inside the second.
    intro a ha b hb  -- Take one note of each batch.
    exact better a (List.mem_mergeSort.mp ha) b (List.mem_mergeSort.mp hb)  -- Given.
  · exact (List.mergeSort_perm first before).append (List.mergeSort_perm rest before)  -- Same notes.
-- The notes that hold one of the words.
def matching (notes : List Note) : List Note := notes.filter (fun n => decide (0 < n.2))
-- The notes that hold none, left in the order they are stored.
def unmatched (notes : List Note) : List Note := notes.filter (fun n => !decide (0 < n.2))
-- Notes that match nothing are already in the right order when they are read in
-- the order they are stored, so nothing has to sort them.
theorem unmatched_in_order (notes : List Note)
    (stored : notes.Pairwise (fun a b => a.1 ≤ b.1)) :  -- A collection is read by place.
    sorted (unmatched notes) = unmatched notes := by
  refine (only_one_order _ _ ?_ (List.Perm.refl _)).symm  -- Show that they are in order.
  have kept := List.Pairwise.filter (fun n => !decide (0 < n.2)) stored  -- Skipping keeps places in order.
  refine List.Pairwise.imp_of_mem ?_ kept  -- Look at two notes that are both left.
  intro a b ha hb place  -- Both match nothing, and a is stored first.
  simp only [unmatched, List.mem_filter, Bool.not_eq_true', decide_eq_false_iff_not] at ha hb
  simp only [before, decide_eq_true_eq]  -- Both score 0, so the place decides.
  omega  -- And the place is the one given.
-- The promise: matches best first, then the rest as stored, is exactly the list
-- the slow way gives. A page cut from either is therefore the same page.
theorem same_list (notes : List Note) (stored : notes.Pairwise (fun a b => a.1 ≤ b.1)) :
    sorted (matching notes) ++ unmatched notes = sorted notes := by
  have batches := two_batches (matching notes) (unmatched notes) (by  -- Matches come first because
    intro a ha b hb  -- a match a and a note b without one
    simp only [matching, unmatched, List.mem_filter, Bool.not_eq_true',
      decide_eq_true_eq, decide_eq_false_iff_not] at ha hb  -- score above 0 and exactly 0.
    simp only [before, decide_eq_true_eq]  -- The better score comes first.
    omega)  -- Any score above 0 is better than 0.
  rw [unmatched_in_order notes stored] at batches  -- The second batch needs no sorting.
  rw [batches]  -- Both sides now sort a list of the same notes.
  refine only_one_order _ _ (List.sorted_mergeSort before_trans before_total _) ?_  -- One is in order.
  exact (List.mergeSort_perm _ before).trans (List.filter_append_perm _ notes)  -- Same notes, split in two.
-- A page of `rows` notes after the first `skip` is the same page both ways.
theorem same_page (notes : List Note) (skip rows : Nat)
    (stored : notes.Pairwise (fun a b => a.1 ≤ b.1)) :
    ((sorted (matching notes) ++ unmatched notes).drop skip).take rows
      = ((sorted notes).drop skip).take rows := by
  rw [same_list notes stored]  -- Cutting equal lists gives equal pages.
-- A page is the start of the list, so a list whose first notes fill it is
-- enough: when the matches do, no note without a match is ever read.
theorem matches_fill_the_page (notes : List Note) (rows : Nat)
    (enough : rows ≤ (sorted (matching notes)).length) :
    (sorted (matching notes) ++ unmatched notes).take rows = (sorted (matching notes)).take rows :=
  List.take_append_of_le_length enough  -- The page ends before the second part starts.
-- A filter on the score (`keeps` says which scores pass) can be applied to the
-- matches before they are sorted. The reader sees the slow way's list after
-- its filter, whether the lowest score itself passes or only those above it.
theorem floor_first (notes : List Note) (keeps : Nat → Bool) :
    sorted (notes.filter (fun n => keeps n.2)) = (sorted notes).filter (fun n => keeps n.2) := by
  refine (only_one_order _ _ ?_ ?_).symm  -- The filtered slow list is in order and complete.
  · exact List.Pairwise.filter _ (List.sorted_mergeSort before_trans before_total notes)  -- Dropping keeps order.
  · exact (List.mergeSort_perm notes before).filter _  -- The same notes pass the filter.
-- When a score of 0 does not pass, no note without a match does, so the scan
-- may end with the last match instead of reading the collection.
theorem floor_hides_unmatched (notes : List Note) (keeps : Nat → Bool)
    (refuses : keeps 0 = false) :  -- The filter leaves out a score of 0.
    (unmatched notes).filter (fun n => keeps n.2) = [] := by
  rw [List.filter_eq_nil_iff]  -- Show that none passes.
  intro n hn  -- Take a note without a match.
  simp only [unmatched, List.mem_filter, Bool.not_eq_true', decide_eq_false_iff_not] at hn
  have zero : n.2 = 0 := by omega  -- It scores 0.
  simp [zero, refuses]  -- And 0 does not pass.
end FulltextPage -- End the search page rules.
