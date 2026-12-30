/-!
# GroupAggregatePage: an aggregate over a group reads the first documents in order

The story. A query puts documents into groups and asks for a number per group,
such as "the points of the document with the most points". The aggregate gets
the group's documents, an order and a page (how many to skip, how many to take).

What can happen: the documents are stored in some other order, and some of them
have no value (null) in the field the aggregate reads.

What must never happen:
* the page is taken before the documents are put in order, so the aggregate
  reads a document that another one should have come before
  (sourcenetwork/defradb.rs#5723);
* putting the documents in order loses one or counts one twice;
* a document without a value takes a place in the page of an average.

The model. A document is a key to order by and a value that may be missing. The
order is any rule that can compare every two documents and is consistent. The
sort is an insertion sort; Rust's `sort_by` also keeps equal documents as they
were, and only what the sorted list promises is used here.

Rust owner: crates/engine/query/src/plan/aggregate/node.rs
`AggregateNode::filter_and_limit_docs`, and
crates/engine/query/src/plan/aggregate/average.rs
`AverageNode::compute_average`.
-/
namespace GroupAggregatePage

-- A document of the group.
structure Doc where
  -- What the order compares.
  key : Int
  -- What the aggregate reads, `none` when the document has no value.
  value : Option Int
  -- Two documents can be compared by the checker, for the examples below.
  deriving DecidableEq

-- Put one document into a list that is in order, before the first it may precede.
def insert (before : Doc → Doc → Bool) (d : Doc) : List Doc → List Doc
  -- Nothing there yet: the document alone.
  | [] => [d]
  -- Before the first one, or somewhere after it.
  | x :: xs => if before d x then d :: x :: xs else x :: insert before d xs

-- Put a whole group in order, one document at a time.
def sort (before : Doc → Doc → Bool) : List Doc → List Doc
  -- An empty group is in order.
  | [] => []
  -- Order the rest, then put this one in its place.
  | d :: ds => insert before d (sort before ds)

-- The page: skip some documents, then take some.
def page (offset limit : Nat) (ds : List Doc) : List Doc :=
  -- Skip first, take after.
  (ds.drop offset).take limit

-- The documents SUM, MIN and MAX read: in order, then paged.
def read (before : Doc → Doc → Bool) (offset limit : Nat) (ds : List Doc) : List Doc :=
  -- The order comes before the page.
  page offset limit (sort before ds)

-- The documents AVG reads: those with a value, in order, then paged.
def readAverage (before : Doc → Doc → Bool) (offset limit : Nat) (ds : List Doc) : List Doc :=
  -- A document without a value is left out before anything else.
  read before offset limit (ds.filter fun d => d.value.isSome)

-- The total of the values that are there.
def total (ds : List Doc) : Int :=
  -- A missing value adds nothing.
  (ds.map fun d => d.value.getD 0).sum

-- Promise: putting a document in its place adds that document and nothing else.
theorem insert_perm (before : Doc → Doc → Bool) (d : Doc) (ds : List Doc) :
    (insert before d ds).Perm (d :: ds) := by
  -- Go through the list.
  induction ds with
  -- An empty list: the document alone on both sides.
  | nil => exact List.Perm.refl _
  -- Look at whether it goes before the first one.
  | cons x xs ih =>
    unfold insert
    split
    -- It does: both sides are the same list.
    · exact List.Perm.refl _
    -- It does not: it is in the rest, and two neighbours may swap.
    · exact (ih.cons x).trans (List.Perm.swap d x xs)

-- Promise: putting a group in order loses no document and repeats none.
theorem sort_perm (before : Doc → Doc → Bool) (ds : List Doc) :
    (sort before ds).Perm ds := by
  -- Go through the group.
  induction ds with
  -- An empty group stays empty.
  | nil => exact List.Perm.refl _
  -- One more document is put into the ordered rest.
  | cons d ds ih => exact (insert_perm before d _).trans (ih.cons d)

-- Promise: a document put into an ordered list leaves the list in order.
theorem insert_ordered (before : Doc → Doc → Bool)
    (total : ∀ a b, before a b = true ∨ before b a = true)
    (trans : ∀ a b c, before a b = true → before b c = true → before a c = true)
    (d : Doc) (ds : List Doc) (h : ds.Pairwise fun a b => before a b = true) :
    (insert before d ds).Pairwise fun a b => before a b = true := by
  -- Go through the list.
  induction ds with
  -- One document alone is in order.
  | nil => simp [insert]
  -- Split what is known of the list into its first document and the rest.
  | cons x xs ih =>
    have hx := List.pairwise_cons.mp h
    unfold insert
    split
    -- It goes first: it comes before `x`, so before all that `x` comes before.
    · rename_i hd
      refine List.pairwise_cons.mpr ⟨?_, h⟩
      intro y hy
      rcases List.mem_cons.mp hy with rfl | hy
      · exact hd
      · exact trans d x y hd (hx.1 y hy)
    -- It goes into the rest: `x` comes before it, since it does not come before `x`.
    · rename_i hd
      refine List.pairwise_cons.mpr ⟨?_, ih hx.2⟩
      intro y hy
      rcases List.mem_cons.mp ((insert_perm before d xs).mem_iff.mp hy) with rfl | hy
      · exact (total x y).resolve_right hd
      · exact hx.1 y hy

-- Promise: a sorted group is in order.
theorem sort_ordered (before : Doc → Doc → Bool)
    (total : ∀ a b, before a b = true ∨ before b a = true)
    (trans : ∀ a b c, before a b = true → before b c = true → before a c = true)
    (ds : List Doc) : (sort before ds).Pairwise fun a b => before a b = true := by
  -- Go through the group.
  induction ds with
  -- An empty group is in order.
  | nil => exact List.Pairwise.nil
  -- One more document keeps the order.
  | cons d ds ih => exact insert_ordered before total trans d _ ih

-- Promise: `limit: 1` reads a document of the group that comes before every other.
theorem first_comes_before_all (before : Doc → Doc → Bool)
    (total : ∀ a b, before a b = true ∨ before b a = true)
    (trans : ∀ a b c, before a b = true → before b c = true → before a c = true)
    (ds : List Doc) (d : Doc) (h : read before 0 1 ds = [d]) :
    d ∈ ds ∧ ∀ e ∈ ds, before d e = true := by
  -- What the sorted group keeps, and that it is in order.
  have perm := sort_perm before ds
  have ordered := sort_ordered before total trans ds
  -- Look at the sorted group.
  cases hs : sort before ds with
  -- Empty: nothing would be read, so the premise is false.
  | nil => simp [read, page, hs] at h
  -- Its first document is the one read.
  | cons x xs =>
    have hx : x = d := by simpa [read, page, hs] using h
    subst hx
    rw [hs] at perm ordered
    refine ⟨perm.mem_iff.mp (List.mem_cons_self ..), ?_⟩
    intro e he
    -- Any document of the group is the first one or one after it.
    rcases List.mem_cons.mp (perm.mem_iff.mpr he) with rfl | he
    · exact (total e e).elim id id
    · exact (List.pairwise_cons.mp ordered).1 e he

-- Promise: the total does not depend on the order it adds in.
theorem total_perm {xs ys : List Doc} (h : xs.Perm ys) : total xs = total ys := by
  -- Follow how one list was rearranged into the other.
  induction h with
  -- Nothing to add.
  | nil => rfl
  -- The same first document, then rests with the same total.
  | cons x _ ih => simp only [total, List.map_cons, List.sum_cons] at *; omega
  -- Two neighbours swapped: adding them either way round is the same.
  | swap x y l => simp only [total, List.map_cons, List.sum_cons]; omega
  -- One rearrangement after another.
  | trans _ _ ih₁ ih₂ => exact ih₁.trans ih₂

-- Promise: an order without a page does not change the total.
theorem order_alone_keeps_the_total (before : Doc → Doc → Bool) (ds : List Doc) :
    total (read before 0 ds.length ds) = total ds := by
  -- The page holds the whole sorted group.
  have perm := sort_perm before ds
  have whole : read before 0 ds.length ds = sort before ds := by
    simp [read, page, ← perm.length_eq]
  -- The sorted group has the same documents, so the same total.
  rw [whole]
  exact total_perm perm

-- Promise: every document an average reads has a value.
theorem average_reads_values_only (before : Doc → Doc → Bool) (offset limit : Nat)
    (ds : List Doc) (d : Doc) (h : d ∈ readAverage before offset limit ds) :
    d.value.isSome = true := by
  -- A document of the page is one of the sorted ones, so one with a value.
  have inSorted := List.mem_of_mem_drop (List.mem_of_mem_take h)
  exact (List.mem_filter.mp ((sort_perm before _).mem_iff.mp inSorted)).2

-- Promise: a document without a value takes no place in the page of an average:
-- wherever it is stored, the average reads what it would read without it.
theorem missing_value_takes_no_place (before : Doc → Doc → Bool) (offset limit : Nat)
    (xs ys : List Doc) (d : Doc) (h : d.value = none) :
    readAverage before offset limit (xs ++ d :: ys) =
      readAverage before offset limit (xs ++ ys) := by
  -- It is left out before the order and the page, so both sides start the same.
  simp [readAverage, List.filter_append, List.filter_cons, h]

-- The order of the examples: the largest key first.
def largest (a b : Doc) : Bool := decide (b.key ≤ a.key)

-- The bug: a page of the stored documents reads 3, where the largest is 5.
example : total (page 0 1 [⟨3, some 3⟩, ⟨5, some 5⟩]) = 3 ∧
    total (read largest 0 1 [⟨3, some 3⟩, ⟨5, some 5⟩]) = 5 := by decide

end GroupAggregatePage
