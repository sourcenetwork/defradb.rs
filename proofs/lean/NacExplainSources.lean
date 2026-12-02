/-!
The story. A node's admin hands a permission to a source, and a source can
hand it on: a source may list the actor, or list other sources, which list
others in turn, and the lists may loop back on themselves. When someone asks
the node why the actor holds a permission, the node answers with one entry
for every source that lists the actor: the chain of sources from the node to
that source, outermost first.

The node finds the chains by walking the sources one level at a time: first
the sources the node lists, then the sources those list, and so on. Before it
expands a level it sorts that level's chains, and it remembers every source it
has already met, so each source is met once. At the end it sorts the entries.

What must never happen: a source that lists the actor and can be reached is
left out; an entry that is not a real chain from the node; an entry that is
longer than the source's shortest chain, or that is not the smallest in
dictionary order among equally short chains; entries out of order; or a walk
that never ends because the sources loop.

Two broken walks show why each guard is there. A walk that stops at the first
source that lists the actor leaves the others out. A walk that expands a
level in the order it happened to find it, unsorted, can give a source a
chain that is as short as another but larger in dictionary order.

Models crates/engine/acp/src/nac/node_acp/explain.rs (source_paths,
explain_subject). Sources are numbers here; the code's chains of source names
compare the same way, word by word, as these chains of numbers do.
-/
namespace NacExplainSources

-- A chain is the list of sources from the node outward, outermost first.
abbrev Chain := List Nat

-- The stored relationships, as a finite picture.
structure Graph where
  -- The node itself: where every walk starts.
  root : Nat
  -- `(u, w)` means source `u` lists source `w` for the permission.
  edges : List (Nat × Nat)
  -- The sources that list the actor directly.
  grants : List Nat

/-! ## Dictionary order on chains -/

-- `lexLe a b`: chain `a` comes no later than chain `b` in dictionary order,
-- as Rust's `Ord` for `Vec` compares: word by word, a prefix first.
def lexLe : Chain → Chain → Bool
  -- The empty chain comes first.
  | [], _ => true
  -- A longer chain never comes before the empty one.
  | _ :: _, [] => false
  -- Otherwise the first words decide, or, when equal, the rests do.
  | a :: as, b :: bs => a < b || (a == b && lexLe as bs)

-- Every chain comes no later than itself.
theorem lexLe_refl : ∀ l, lexLe l l = true
  -- The empty chain: true by the first rule.
  | [] => rfl
  -- Equal first words, and the rest by the same fact one word shorter.
  | _ :: as => by simp [lexLe, lexLe_refl as]

-- If `a` comes no later than `b` and `b` no later than `c`, then `a` comes no
-- later than `c`.
theorem lexLe_trans : ∀ a b c, lexLe a b = true → lexLe b c = true → lexLe a c = true
  -- `a` empty: it comes first anyway.
  | [], _, _, _, _ => rfl
  -- `a` nonempty before an empty `b` cannot happen.
  | _ :: _, [], _, h, _ => by simp [lexLe] at h
  -- `b` nonempty before an empty `c` cannot happen.
  | _ :: _, _ :: _, [], _, h => by simp [lexLe] at h
  -- All three nonempty: compare first words, then the rests.
  | x :: xs, y :: ys, z :: zs, h1, h2 => by
    -- Unfold the rule for each comparison.
    simp only [lexLe, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq] at h1 h2 ⊢
    -- Each comparison is decided by its first words or carried by its rests.
    rcases h1 with h1 | ⟨rfl, h1⟩ <;> rcases h2 with h2 | ⟨rfl, h2⟩
    -- x < y < z: the first words decide.
    · exact Or.inl (Nat.lt_trans h1 h2)
    -- x < y = z: the first words decide.
    · exact Or.inl h1
    -- x = y < z: the first words decide.
    · exact Or.inl h2
    -- x = y = z: the rests decide, one word shorter.
    · exact Or.inr ⟨rfl, lexLe_trans xs ys zs h1 h2⟩

-- Any two chains compare one way or the other.
theorem lexLe_total : ∀ a b, lexLe a b = true ∨ lexLe b a = true
  -- An empty `a` comes first.
  | [], _ => Or.inl rfl
  -- An empty `b` comes first.
  | _ :: _, [] => Or.inr rfl
  -- Both nonempty: the first words, or the rests when those are equal.
  | x :: xs, y :: ys => by
    -- Unfold the rule on both sides.
    simp only [lexLe, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq]
    -- The first words are less, equal or greater.
    rcases Nat.lt_trichotomy x y with h | rfl | h
    -- Less: `a` first.
    · exact Or.inl (Or.inl h)
    -- Equal: the rests decide.
    · rcases lexLe_total xs ys with h | h
      -- The rest of `a` first.
      · exact Or.inl (Or.inr ⟨rfl, h⟩)
      -- The rest of `b` first.
      · exact Or.inr (Or.inr ⟨rfl, h⟩)
    -- Greater: `b` first.
    · exact Or.inr (Or.inl h)

-- Two chains of the same length keep their order when the same source is put
-- on the end of both.
theorem lexLe_append_same : ∀ (a b : Chain) (w : Nat),
    a.length = b.length → lexLe a b = true → lexLe (a ++ [w]) (b ++ [w]) = true
  -- Both empty: `[w]` against itself.
  | [], [], _, _, _ => by simp [lexLe]
  -- Different lengths cannot happen.
  | [], _ :: _, _, h, _ => by simp at h
  -- Different lengths cannot happen.
  | _ :: _, [], _, h, _ => by simp at h
  -- Both nonempty: the first words decide, or the rests carry it.
  | x :: xs, y :: ys, w, hl, h => by
    -- Unfold the rule on both comparisons.
    simp only [lexLe, List.cons_append, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq,
      decide_eq_true_eq] at h ⊢
    -- The first words decide, or they are equal and the rests decide.
    rcases h with h | ⟨rfl, h⟩
    -- The first words still decide.
    · exact Or.inl h
    -- The rests, one word shorter, keep their order.
    · exact Or.inr ⟨rfl, lexLe_append_same xs ys w (by simpa using hl) h⟩

/-! ## Sorting by chain -/

-- `sorted key l`: the chains `key` reads off `l` run in dictionary order.
def sorted {α} (key : α → Chain) (l : List α) : Prop :=
  -- Every earlier element comes no later than every later one.
  l.Pairwise (fun a b => lexLe (key a) (key b) = true)

-- Put `x` into a sorted list in front of the first element it does not come after.
def insertBy {α} (key : α → Chain) (x : α) : List α → List α
  -- Into nothing: alone.
  | [] => [x]
  -- In front of `y` when `x` comes no later, else after it.
  | y :: ys => if lexLe (key x) (key y) then x :: y :: ys else y :: insertBy key x ys

-- Sort a list by chain, inserting one element at a time (Rust's `sort_unstable`
-- gives the same order, since the chains it sorts are distinct).
def sortBy {α} (key : α → Chain) : List α → List α
  -- Nothing to sort.
  | [] => []
  -- Sort the rest, then insert the first.
  | x :: xs => insertBy key x (sortBy key xs)

-- Inserting adds `x` and keeps everything else.
theorem mem_insertBy {α} (key : α → Chain) (x z : α) :
    ∀ l, z ∈ insertBy key x l ↔ z = x ∨ z ∈ l
  -- Into nothing: only `x`.
  | [] => by simp [insertBy]
  -- Either branch holds `x` and the old elements.
  | y :: ys => by
    -- Unfold one insertion step.
    unfold insertBy
    -- The two branches.
    split
    -- `x` in front: exactly `x` and the old list.
    · simp
    -- `x` further in: by the same fact on the rest.
    · simp only [List.mem_cons, mem_insertBy key x z ys]
      -- Reorder the three choices.
      constructor <;> intro h <;> rcases h with h | h | h <;> simp [h]

-- Sorting keeps exactly the elements it was given.
theorem mem_sortBy {α} (key : α → Chain) (z : α) : ∀ l, z ∈ sortBy key l ↔ z ∈ l
  -- Nothing in, nothing out.
  | [] => by simp [sortBy]
  -- The inserted first element and the sorted rest.
  | x :: xs => by simp [sortBy, mem_insertBy, mem_sortBy key z xs]

-- Inserting into a sorted list leaves it sorted.
theorem insertBy_sorted {α} (key : α → Chain) (x : α) :
    ∀ l, sorted key l → sorted key (insertBy key x l)
  -- A single element is sorted.
  | [], _ => by simp [insertBy, sorted]
  -- Either `x` goes in front of `y`, or after it.
  | y :: ys, h => by
    -- Split the sorted list into `y`'s place and the rest's.
    simp only [sorted, List.pairwise_cons] at h
    -- Unfold one insertion step.
    unfold insertBy
    -- The two branches.
    split
    -- `x` in front: it comes no later than `y`, so no later than the rest.
    · rename_i hxy
      -- `x` before `y` and everything after.
      refine List.pairwise_cons.2 ⟨?_, List.pairwise_cons.2 h⟩
      -- Each later element is `y` or after `y`.
      intro z hz
      -- `y` itself, or a later element by order through `y`.
      rcases List.mem_cons.1 hz with rfl | hz
      -- `y`: given.
      · exact hxy
      -- After `y`: through `y`.
      · exact lexLe_trans _ _ _ hxy (h.1 z hz)
    -- `x` after `y`: `y` comes no later than `x` and the rest.
    · rename_i hxy
      -- `y` before everything in the new tail, and the tail sorted.
      refine List.pairwise_cons.2 ⟨?_, insertBy_sorted key x ys h.2⟩
      -- Each element of the new tail is `x` or an old one.
      intro z hz
      -- `x`, or an old element.
      rcases (mem_insertBy key x z ys).1 hz with rfl | hz
      -- `x`: since `x` did not come first, `y` does.
      · rcases lexLe_total (key z) (key y) with h' | h'
        -- Contradicts the branch.
        · exact absurd h' hxy
        -- `y` first.
        · exact h'
      -- An old element: given.
      · exact h.1 z hz

-- Sorting gives a sorted list.
theorem sortBy_sorted {α} (key : α → Chain) : ∀ l, sorted key (sortBy key l)
  -- Nothing is sorted.
  | [] => List.Pairwise.nil
  -- Insert into the sorted rest.
  | x :: xs => insertBy_sorted key x _ (sortBy_sorted key xs)

/-! ## The walk, as `source_paths` runs it -/

-- The sources `u` lists, in stored order.
def succs (g : Graph) (u : Nat) : List Nat :=
  -- The far end of every edge leaving `u`.
  (g.edges.filter (fun e => e.1 == u)).map Prod.snd

-- `w` is among `u`'s sources exactly when the edge is stored.
theorem mem_succs (g : Graph) (u w : Nat) : w ∈ succs g u ↔ (u, w) ∈ g.edges := by
  -- Unfold and read off the edge.
  simp only [succs, List.mem_map, List.mem_filter, beq_iff_eq]
  -- Either way round.
  constructor
  -- An edge leaving `u` that ends at `w`.
  · rintro ⟨⟨a, b⟩, ⟨he, rfl⟩, rfl⟩
    -- It is the edge.
    exact he
  -- The edge itself.
  · intro he
    -- Leaves `u`, ends at `w`.
    exact ⟨(u, w), ⟨he, rfl⟩, rfl⟩

-- The walk between levels.
structure Walk where
  -- The level about to be expanded: each source with its chain.
  level : List (Chain × Nat)
  -- Every source already met, newest first.
  visited : List Nat
  -- The chains of sources found listing the actor so far.
  found : List Chain

-- Keep each candidate `(parent chain, source)` whose source was not met yet,
-- the first time it appears, and mark it met: the code's `visited.insert`.
def keepFirst : List Nat → List (Chain × Nat) → List (Chain × Nat) × List Nat
  -- No candidates: nothing new.
  | vis, [] => ([], vis)
  -- A met source is skipped; a new one is kept with its chain and marked.
  | vis, (p, w) :: rest =>
    if w ∈ vis then keepFirst vis rest
    else ((p ++ [w], w) :: (keepFirst (w :: vis) rest).1, (keepFirst (w :: vis) rest).2)

-- The candidates of a level, in the order it is expanded: for each source in
-- turn, every source it lists, with the parent's chain.
def candidates (g : Graph) (order : List (Chain × Nat)) : List (Chain × Nat) :=
  -- One candidate per stored edge out of each source in the level.
  order.flatMap (fun x => (succs g x.2).map (fun w => (x.1, w)))

-- The chains of the level's sources that list the actor, leaving out the
-- node itself (whose own grant is `Direct`, not a source).
def granted (g : Graph) (order : List (Chain × Nat)) : List Chain :=
  -- Nonempty chains of granting sources.
  (order.filter (fun x => !x.1.isEmpty && decide (x.2 ∈ g.grants))).map Prod.fst

-- One level of the walk, given how the level is arranged before expanding.
def stepWith (arrange : List (Chain × Nat) → List (Chain × Nat)) (g : Graph) (s : Walk) : Walk :=
  -- The new level, the sources met, and the grants this level shows.
  { level := (keepFirst s.visited (candidates g (arrange s.level))).1,
    visited := (keepFirst s.visited (candidates g (arrange s.level))).2,
    found := s.found ++ granted g (arrange s.level) }

-- The code sorts each level by chain: `level.sort_unstable()`.
def sortLevel (l : List (Chain × Nat)) : List (Chain × Nat) := sortBy Prod.fst l

-- The start: the node, with the empty chain, already met (the code meets it
-- too: a source listing the node itself names no source and is skipped).
def start (g : Graph) : Walk := { level := [([], g.root)], visited := [g.root], found := [] }

-- The walk after `n` levels, arranging each with `arrange`.
def runWith (arrange : List (Chain × Nat) → List (Chain × Nat)) (g : Graph) : Nat → Walk
  -- Nothing expanded yet.
  | 0 => start g
  -- One more level.
  | n + 1 => stepWith arrange g (runWith arrange g n)

-- The code's walk: each level sorted.
def run (g : Graph) : Nat → Walk := runWith sortLevel g

-- Enough levels: one more than the number of stored edges.
def bound (g : Graph) : Nat := g.edges.length + 1

-- What `source_paths` returns: the found chains, sorted (`paths.sort_unstable()`).
def explain (g : Graph) : List Chain := sortBy id (run g (bound g)).found

/-! ## Real chains -/

-- `ChainTo g c v`: `c` is a real chain from the node to `v`.
inductive ChainTo (g : Graph) : Chain → Nat → Prop
  -- The empty chain ends at the node.
  | root : ChainTo g [] g.root
  -- A chain to `u`, and `u` lists `w`: one longer, it ends at `w`.
  | step {c : Chain} {u w : Nat} : ChainTo g c u → (u, w) ∈ g.edges → ChainTo g (c ++ [w]) w

-- `Shortest g c v`: no chain to `v` is shorter than `c`, and every one as
-- short comes no earlier in dictionary order.
def Shortest (g : Graph) (c : Chain) (v : Nat) : Prop :=
  -- Every other chain is longer, or as long and no earlier.
  ∀ c', ChainTo g c' v → c.length < c'.length ∨ (c.length = c'.length ∧ lexLe c c' = true)

-- The empty chain ends only at the node.
theorem chain_nil (g : Graph) (v : Nat) (h : ChainTo g [] v) : v = g.root := by
  -- Any chain that turns out empty ends at the node.
  have key : ∀ c, ChainTo g c v → c = [] → v = g.root := by
    -- The chain, how it was built, and that it is empty.
    intro c hc he
    -- The only way to build the empty chain is the start.
    cases hc with
    -- The start: the node.
    | root => rfl
    -- A step makes a longer chain, never the empty one.
    | step _ _ => simp at he
  -- Ours is empty.
  exact key [] h rfl

-- A nonempty chain ends at its last source.
theorem chain_last (g : Graph) (c : Chain) (v : Nat) (h : ChainTo g c v) (hc : c ≠ []) :
    c.getLast? = some v := by
  -- Look at the last step.
  cases h with
  -- The empty chain: excluded.
  | root => exact absurd rfl hc
  -- The last source is the one stepped to.
  | step _ _ => exact List.getLast?_concat _

-- A nonempty chain names exactly one end.
theorem chain_end_unique (g : Graph) (c : Chain) (u v : Nat)
    (hu : ChainTo g c u) (hv : ChainTo g c v) (hc : c ≠ []) : u = v := by
  -- Both ends are the last source.
  have h := (chain_last g c u hu hc).symm.trans (chain_last g c v hv hc)
  -- `some u = some v`.
  exact Option.some.inj h

-- A source reached at all has a chain no other chain is shorter than.
theorem exists_shortest (g : Graph) (v : Nat) :
    ∀ n c, c.length ≤ n → ChainTo g c v →
      ∃ c0, ChainTo g c0 v ∧ ∀ c', ChainTo g c' v → c0.length ≤ c'.length := by
  -- On a bound for the chain's length.
  intro n
  -- Count the bound down.
  induction n with
  -- Length zero: nothing is shorter.
  | zero =>
    -- The chain itself.
    intro c hc h
    -- Zero length is the least.
    exact ⟨c, h, fun c' _ => by omega⟩
  -- A bound one higher: either a shorter chain exists, or this one is shortest.
  | succ n ih =>
    -- The chain under the bound.
    intro c hc h
    -- Is there a shorter one?
    by_cases hs : ∃ c', ChainTo g c' v ∧ c'.length < c.length
    -- Yes: it is under the lower bound.
    · obtain ⟨c', h', hl⟩ := hs
      -- Apply the lower bound.
      exact ih c' (by omega) h'
    -- No: this one is shortest.
    · refine ⟨c, h, fun c' h' => ?_⟩
      -- Not shorter means at least as long.
      exact Nat.le_of_not_lt (fun hl => hs ⟨c', h', hl⟩)

/-! ## What `keepFirst` keeps -/

-- A kept entry is the first candidate of its source, not met before, with
-- the source put on its parent's chain.
theorem keepFirst_first : ∀ (vis : List Nat) (cs : List (Chain × Nat)) (x : Chain × Nat),
    x ∈ (keepFirst vis cs).1 →
      ∃ pre p w post, cs = pre ++ (p, w) :: post ∧ x = (p ++ [w], w) ∧ w ∉ vis ∧
        ∀ y ∈ pre, y.2 ≠ w
  -- No candidates: nothing kept.
  | _, [], _, h => by simp [keepFirst] at h
  -- The first candidate is skipped or kept.
  | vis, (p0, w0) :: rest, x, h => by
    -- Unfold one step.
    unfold keepFirst at h
    -- Skipped or kept.
    split at h
    -- Skipped (`w0` met): `x` comes from the rest, and its source is not `w0`.
    · rename_i hw0
      -- From the rest.
      obtain ⟨pre, p, w, post, hcs, hx, hw, hpre⟩ := keepFirst_first vis rest x h
      -- Put the skipped candidate in front.
      refine ⟨(p0, w0) :: pre, p, w, post, by simp [hcs], hx, hw, ?_⟩
      -- The skipped one's source was met, `w` was not.
      intro y hy
      -- It is the skipped one or in the old prefix.
      rcases List.mem_cons.1 hy with rfl | hy
      -- The skipped one: `w0` met, `w` not, so they differ.
      · exact fun he => hw (he ▸ hw0)
      -- The old prefix.
      · exact hpre y hy
    -- Kept: `x` is this one, or comes from the rest with `w0` now met.
    · rename_i hw0
      -- This one, or one from the rest.
      rcases List.mem_cons.1 h with rfl | h
      -- This one: nothing before it.
      · exact ⟨[], p0, w0, rest, rfl, rfl, hw0, by simp⟩
      -- From the rest, met with `w0` added.
      · obtain ⟨pre, p, w, post, hcs, hx, hw, hpre⟩ := keepFirst_first (w0 :: vis) rest x h
        -- Put the kept candidate in front.
        refine ⟨(p0, w0) :: pre, p, w, post, by simp [hcs], hx, fun h' => hw (List.mem_cons_of_mem _ h'), ?_⟩
        -- `w` differs from `w0`, now met.
        intro y hy
        -- The kept one, or the old prefix.
        rcases List.mem_cons.1 hy with rfl | hy
        -- The kept one: `w0` met, `w` not.
        · exact fun he => hw (he ▸ List.mem_cons_self _ _)
        -- The old prefix.
        · exact hpre y hy

-- Afterwards the met sources are the old ones and every candidate's source.
theorem keepFirst_visited : ∀ (vis : List Nat) (cs : List (Chain × Nat)) (v : Nat),
    v ∈ (keepFirst vis cs).2 ↔ v ∈ vis ∨ ∃ p, (p, v) ∈ cs
  -- No candidates: the old ones.
  | _, [], _ => by simp [keepFirst]
  -- The first candidate is skipped (already met) or added.
  | vis, (p0, w0) :: rest, v => by
    -- Unfold one step.
    unfold keepFirst
    -- Skipped or kept.
    split
    -- Skipped: `w0` is already met.
    · rename_i hw0
      -- By the rest.
      rw [keepFirst_visited vis rest v]
      -- The skipped candidate's source was already met.
      constructor
      -- Old or from the rest.
      · rintro (h | ⟨p, h⟩)
        -- Old.
        · exact Or.inl h
        -- From the rest.
        · exact Or.inr ⟨p, List.mem_cons_of_mem _ h⟩
      -- Old, the skipped one (met), or from the rest.
      · rintro (h | ⟨p, h⟩)
        -- Old.
        · exact Or.inl h
        -- The skipped one or the rest.
        · rcases List.mem_cons.1 h with h | h
          -- The skipped one: already met.
          · cases h
            -- Met.
            exact Or.inl hw0
          -- The rest.
          · exact Or.inr ⟨p, h⟩
    -- Kept: `w0` is added.
    · simp only [keepFirst_visited (w0 :: vis) rest v, List.mem_cons, Prod.mk.injEq]
      -- Old, `w0`, or from the rest.
      constructor
      -- Reading off each case.
      · rintro ((rfl | h) | ⟨p, h⟩)
        -- `w0`: the kept candidate.
        · exact Or.inr ⟨p0, Or.inl ⟨rfl, rfl⟩⟩
        -- Old.
        · exact Or.inl h
        -- From the rest.
        · exact Or.inr ⟨p, Or.inr h⟩
      -- Each case back.
      · rintro (h | ⟨p, ⟨_, rfl⟩ | h⟩)
        -- Old.
        · exact Or.inl (Or.inr h)
        -- The kept candidate: `w0`.
        · exact Or.inl (Or.inl rfl)
        -- From the rest.
        · exact Or.inr ⟨p, h⟩

-- A candidate whose source was not met gets an entry for that source.
theorem keepFirst_covers : ∀ (vis : List Nat) (cs : List (Chain × Nat)) (p : Chain) (w : Nat),
    (p, w) ∈ cs → w ∉ vis → ∃ q, (q, w) ∈ (keepFirst vis cs).1
  -- No candidates: nothing to cover.
  | _, [], _, _, h, _ => by simp at h
  -- The first candidate is skipped or kept.
  | vis, (p0, w0) :: rest, p, w, h, hw => by
    -- Unfold one step.
    unfold keepFirst
    -- Skipped or kept.
    split
    -- Skipped: `w0` was met, so ours is in the rest.
    · rename_i hw0
      -- Ours or the rest.
      rcases List.mem_cons.1 h with h | h
      -- Ours is the skipped one: but `w` was not met.
      · cases h
        -- Contradiction.
        exact absurd hw0 hw
      -- In the rest.
      · exact keepFirst_covers vis rest p w h hw
    -- Kept: ours is this one, or in the rest.
    · by_cases hw' : w = w0
      -- Same source as the kept one: that entry.
      · subst hw'
        -- The kept entry.
        exact ⟨p0 ++ [w], List.mem_cons_self _ _⟩
      -- A different source: in the rest, still not met.
      · rcases List.mem_cons.1 h with h | h
        -- It is the kept one: same source after all.
        · cases h
          -- Contradiction.
          exact absurd rfl hw'
        -- In the rest.
        · obtain ⟨q, hq⟩ := keepFirst_covers (w0 :: vis) rest p w h
            (fun h' => (List.mem_cons.1 h').elim hw' hw)
          -- Behind the kept entry.
          exact ⟨q, List.mem_cons_of_mem _ hq⟩

-- Each kept entry adds exactly one met source, never one already met.
theorem keepFirst_count : ∀ (vis : List Nat) (cs : List (Chain × Nat)),
    vis.Nodup → (keepFirst vis cs).2.Nodup ∧
      (keepFirst vis cs).2.length = vis.length + (keepFirst vis cs).1.length
  -- No candidates: unchanged.
  | _, [], h => by simp [keepFirst, h]
  -- The first candidate is skipped or kept.
  | vis, (p0, w0) :: rest, h => by
    -- Unfold one step.
    unfold keepFirst
    -- Skipped or kept.
    split
    -- Skipped: by the rest.
    · exact keepFirst_count vis rest h
    -- Kept: `w0` was not met, so the list stays free of repeats.
    · rename_i hw0
      -- By the rest, with `w0` added.
      obtain ⟨hn, hl⟩ := keepFirst_count (w0 :: vis) rest (List.nodup_cons.2 ⟨hw0, h⟩)
      -- One more met, one more kept.
      exact ⟨hn, by simp [hl]; omega⟩

/-! ## Facts about one level -/

-- A candidate is a parent in the level and a source it lists.
theorem mem_candidates (g : Graph) (order : List (Chain × Nat)) (p : Chain) (w : Nat) :
    (p, w) ∈ candidates g order ↔ ∃ u, (p, u) ∈ order ∧ (u, w) ∈ g.edges := by
  -- Unfold the candidates.
  simp only [candidates, List.mem_flatMap, List.mem_map, mem_succs, Prod.mk.injEq]
  -- Either way round.
  constructor
  -- A parent and an edge out of it.
  · rintro ⟨⟨c, u⟩, hx, w', he, rfl, rfl⟩
    -- That parent.
    exact ⟨u, hx, he⟩
  -- The parent gives the candidate.
  · rintro ⟨u, hx, he⟩
    -- Through that parent.
    exact ⟨(p, u), hx, w, he, rfl, rfl⟩

-- A sorted level gives candidates sorted by their parent's chain.
theorem candidates_sorted (g : Graph) :
    ∀ order, sorted Prod.fst order → sorted Prod.fst (candidates g order)
  -- No parents: no candidates.
  | [], _ => by simp [candidates, sorted]
  -- The first parent's block, then the rest.
  | x :: xs, h => by
    -- Split the sorted level.
    simp only [sorted, List.pairwise_cons] at h
    -- The first block followed by the rest's candidates.
    show sorted Prod.fst ((succs g x.2).map (fun w => (x.1, w)) ++ candidates g xs)
    -- Each part sorted, and the block before the rest.
    refine List.pairwise_append.2 ⟨?_, candidates_sorted g xs h.2, ?_⟩
    -- Inside the block every chain is the first parent's.
    · simp only [List.pairwise_map]
      -- Same chain, equal.
      exact List.pairwise_of_forall (fun _ _ => lexLe_refl _)
    -- The block's chain comes no later than any later parent's.
    · intro a ha b hb
      -- `a` carries the first parent's chain.
      obtain ⟨_, _, rfl⟩ := List.mem_map.1 ha
      -- `b` carries a later parent's chain.
      obtain ⟨u, hu, _⟩ := (mem_candidates g xs b.1 b.2).1 hb
      -- Given by the sorted level.
      exact h.1 (b.1, u) hu

-- Among sorted candidates, the first one of a source has the least parent chain.
theorem first_least (cs : List (Chain × Nat)) (pre post : List (Chain × Nat)) (p p' : Chain) (w : Nat)
    (hs : sorted Prod.fst cs) (hcs : cs = pre ++ (p, w) :: post) (hpre : ∀ y ∈ pre, y.2 ≠ w)
    (hp : (p', w) ∈ cs) : lexLe p p' = true := by
  -- Look at the sorted list split at the first candidate of `w`.
  subst hcs
  -- The tail from the first candidate on is sorted.
  have ht := (List.pairwise_append.1 hs).2.1
  -- Split it at its head.
  rw [List.pairwise_cons] at ht
  -- The other candidate is in the prefix, the first one itself, or later.
  rcases List.mem_append.1 hp with hp | hp
  -- In the prefix: it would be an earlier candidate of `w`.
  · exact absurd rfl (hpre _ hp)
  -- The first one or later.
  · rcases List.mem_cons.1 hp with hp | hp
    -- The first one itself.
    · cases hp
      -- Equal.
      exact lexLe_refl _
    -- Later: given by the sorted tail.
    · exact ht.1 _ hp

/-! ## The invariant between levels -/

-- What holds after `k` levels of the sorted walk.
structure Inv (g : Graph) (k : Nat) (s : Walk) : Prop where
  -- Every entry of the level is a real chain, `k` long.
  chains : ∀ c v, (c, v) ∈ s.level → ChainTo g c v ∧ c.length = k
  -- Every entry of the level is its source's shortest and least chain.
  least : ∀ c v, (c, v) ∈ s.level → Shortest g c v
  -- The met sources are those with a chain at most `k` long.
  visited : ∀ v, v ∈ s.visited ↔ ∃ c, ChainTo g c v ∧ c.length ≤ k
  -- Every source whose shortest chain is `k` long is in the level.
  covers : ∀ c v, ChainTo g c v → c.length = k →
    (∀ c', ChainTo g c' v → k ≤ c'.length) → ∃ c', (c', v) ∈ s.level
  -- Every found chain is a granting source's real, shortest, least chain.
  found : ∀ c, c ∈ s.found →
    ∃ v, v ∈ g.grants ∧ v ≠ g.root ∧ ChainTo g c v ∧ Shortest g c v
  -- Every granting source whose shortest chain is under `k` long is found.
  complete : ∀ v c, v ∈ g.grants → v ≠ g.root → ChainTo g c v →
    (∀ c', ChainTo g c' v → c.length ≤ c'.length) → c.length < k →
      ∃ e, e ∈ s.found ∧ ChainTo g e v ∧ Shortest g e v

-- The invariant holds at the start.
theorem inv_start (g : Graph) : Inv g 0 (start g) where
  -- The node's empty chain.
  chains := by
    -- The only entry.
    intro c v h
    -- It is `([], root)`.
    simp only [start, List.mem_singleton, Prod.mk.injEq] at h
    -- The empty chain ends at the node.
    obtain ⟨rfl, rfl⟩ := h
    -- Zero long.
    exact ⟨ChainTo.root, rfl⟩
  -- Nothing is shorter or earlier than the empty chain.
  least := by
    -- The only entry.
    intro c v h c' _
    -- It is `([], root)`.
    simp only [start, List.mem_singleton, Prod.mk.injEq] at h
    -- The empty chain.
    obtain ⟨rfl, rfl⟩ := h
    -- Any other chain is longer, or empty too.
    cases c' with
    -- Empty too: equal.
    | nil => exact Or.inr ⟨rfl, rfl⟩
    -- Longer.
    | cons _ _ => exact Or.inl (by simp)
  -- Only the node is met, and only it has a chain of length zero.
  visited := by
    -- Each source.
    intro v
    -- Met means it is the node.
    simp only [start, List.mem_singleton]
    -- Either way round.
    constructor
    -- The node: the empty chain.
    · rintro rfl
      -- Zero long.
      exact ⟨[], ChainTo.root, Nat.le_refl _⟩
    -- A chain of length zero is empty, so it ends at the node.
    · rintro ⟨c, h, hl⟩
      -- Empty.
      have : c = [] := List.eq_nil_of_length_eq_zero (by omega)
      -- At the node.
      subst this
      -- The node.
      exact chain_nil g v h
  -- A chain of length zero ends at the node, which is the level.
  covers := by
    -- The source and its empty chain.
    intro c v h hl _
    -- Empty.
    have : c = [] := List.eq_nil_of_length_eq_zero hl
    -- At the node.
    subst this
    -- The node's entry.
    exact ⟨[], by simp [start, chain_nil g v h]⟩
  -- Nothing found yet.
  found := by simp [start]
  -- No chain is under zero long.
  complete := fun _ _ _ _ _ _ h => absurd h (Nat.not_lt_zero _)

-- A source whose shortest chain is one past the level has a candidate.
theorem parent_candidate (g : Graph) (k : Nat) (s : Walk) (hi : Inv g k s) (c : Chain) (v : Nat)
    (h : ChainTo g c v) (hl : c.length = k + 1)
    (hmin : ∀ c', ChainTo g c' v → k + 1 ≤ c'.length) :
    ∃ p, (p, v) ∈ candidates g (sortLevel s.level) := by
  -- Look at the chain's last step.
  cases h with
  -- The empty chain is not `k + 1` long.
  | root => simp at hl
  -- A chain to a parent `u`, `k` long, then the edge to `v`.
  | @step c0 u _ hc0 he =>
    -- The parent's chain is `k` long.
    have hl0 : c0.length = k := by simpa using hl
    -- The parent's shortest chain is `k` long: a shorter one would make `v`'s shorter.
    have hu : ∀ c', ChainTo g c' u → k ≤ c'.length := by
      -- Any chain to the parent.
      intro c' hc'
      -- Through it, `v` has a chain one longer.
      have := hmin _ (ChainTo.step hc' he)
      -- So it is at least `k` long.
      simp at this; omega
    -- So the parent is in the level.
    obtain ⟨cu, hcu⟩ := hi.covers c0 u hc0 hl0 hu
    -- And its edge to `v` is a candidate.
    exact ⟨cu, (mem_candidates g _ cu v).2 ⟨u, (mem_sortBy _ _ _).2 hcu, he⟩⟩

-- One sorted level keeps the invariant, one level further.
theorem inv_step (g : Graph) (k : Nat) (s : Walk) (hi : Inv g k s) :
    Inv g (k + 1) (stepWith sortLevel g s) := by
  -- The level as the code expands it, sorted.
  have hord : ∀ x, x ∈ sortLevel s.level ↔ x ∈ s.level := fun x => mem_sortBy _ x _
  -- Its candidates are sorted by parent chain.
  have hcs := candidates_sorted g _ (sortBy_sorted Prod.fst s.level)
  -- A source with a chain at most `k` long was already met.
  have hold : ∀ v, v ∈ s.visited ↔ ∃ c, ChainTo g c v ∧ c.length ≤ k := hi.visited
  -- A kept entry: a real chain `k + 1` long from a parent in the level.
  have hkept : ∀ c v, (c, v) ∈ (keepFirst s.visited (candidates g (sortLevel s.level))).1 →
      ∃ pre p post, candidates g (sortLevel s.level) = pre ++ (p, v) :: post ∧ c = p ++ [v] ∧
        v ∉ s.visited ∧ (∀ y ∈ pre, y.2 ≠ v) ∧ ChainTo g c v ∧ p.length = k := by
    -- The entry.
    intro c v h
    -- It is the first candidate of its source.
    obtain ⟨pre, p, w, post, hsplit, hx, hw, hpre⟩ := keepFirst_first _ _ _ h
    -- Read off the chain and the source.
    simp only [Prod.mk.injEq] at hx
    -- The entry's chain is the parent's plus `w`, and its source is `w`.
    obtain ⟨hc, hv⟩ := hx
    -- Name the source `v`.
    subst hv
    -- The candidate's parent is in the level.
    obtain ⟨u, hu, he⟩ := (mem_candidates g _ p v).1 (by rw [hsplit]; simp)
    -- Which carries a real chain `k` long.
    obtain ⟨hpc, hpl⟩ := hi.chains p u ((hord _).1 hu)
    -- So the entry's chain is real.
    exact ⟨pre, p, post, hsplit, hc, hw, hpre, hc ▸ ChainTo.step hpc he, hpl⟩
  -- Build the invariant field by field.
  refine ⟨?chains, ?least, ?visited, ?covers, ?found, ?complete⟩
  -- Kept entries are real chains, `k + 1` long.
  case chains =>
    -- An entry.
    intro c v h
    -- From its parent.
    obtain ⟨_, p, _, _, rfl, _, _, hc, hpl⟩ := hkept c v h
    -- One longer than the parent's.
    exact ⟨hc, by simp [hpl]⟩
  -- Kept entries are shortest and least.
  case least =>
    -- An entry and any other chain to its source.
    intro c v h c' hc'
    -- From its parent, the first candidate of `v`.
    obtain ⟨pre, p, post, hsplit, rfl, hw, hpre, _, hpl⟩ := hkept c v h
    -- `v` was not met, so the other chain is longer than `k`.
    have hlong : k + 1 ≤ c'.length := by
      -- Otherwise `v` would have been met.
      refine Nat.succ_le_of_lt (Nat.lt_of_not_le fun hle => hw ((hold v).2 ⟨c', hc', hle⟩))
    -- Longer than `k + 1`, or exactly `k + 1` long.
    rcases Nat.lt_or_eq_of_le hlong with hgt | heq
    -- Longer: ours is shorter.
    · exact Or.inl (by simp [hpl]; omega)
    -- As long: compare through the other chain's parent.
    · right
      -- Same length.
      refine ⟨by simp [hpl, ← heq], ?_⟩
      -- Look at the other chain's last step.
      cases hc' with
      -- The empty chain is not `k + 1` long.
      | root => simp at heq
      -- A chain to its parent `u'`, then the edge to `v`.
      | @step q u' _ hq he =>
        -- The parent's chain is `k` long.
        have hql : q.length = k := by simp at heq; omega
        -- The parent's shortest chain is `k` long, or `v` would have been met.
        have hu' : ∀ c1, ChainTo g c1 u' → k ≤ c1.length := by
          -- Any chain to the parent.
          intro c1 hc1
          -- Through it `v` has one one longer, more than `k`.
          refine Nat.le_of_not_lt fun hlt => hw ((hold v).2 ⟨_, ChainTo.step hc1 he, ?_⟩)
          -- At most `k` long.
          simp; omega
        -- So the parent is in the level with its least chain.
        obtain ⟨cu, hcu⟩ := hi.covers q u' hq hql hu'
        -- That chain is `k` long.
        have hcul := (hi.chains cu u' hcu).2
        -- And comes no later than `q`.
        have hcuq : lexLe cu q = true := by
          -- Shortest against `q`.
          rcases hi.least cu u' hcu q hq with h | ⟨_, h⟩
          -- Shorter cannot be: both `k` long.
          · omega
          -- No later.
          · exact h
        -- The candidate it gives for `v`.
        have hcand : (cu, v) ∈ candidates g (sortLevel s.level) :=
          (mem_candidates g _ cu v).2 ⟨u', (hord _).2 hcu, he⟩
        -- Ours is the first candidate of `v`, so its parent chain comes no later.
        have hpc := first_least _ pre post p cu v hcs hsplit hpre hcand
        -- Through `cu` to `q`, then with `v` on the end of both.
        exact lexLe_append_same p q v (by omega) (lexLe_trans _ _ _ hpc hcuq)
  -- The met sources are those with a chain at most `k + 1` long.
  case visited =>
    -- Each source.
    intro v
    -- The old met sources and every candidate's source.
    show v ∈ (keepFirst _ _).2 ↔ _
    -- Unfold what is met.
    rw [keepFirst_visited]
    -- Either way round.
    constructor
    -- Met before, or a candidate.
    · rintro (h | ⟨p, h⟩)
      -- Met before: a chain at most `k` long.
      · obtain ⟨c, hc, hl⟩ := (hold v).1 h
        -- At most `k + 1` long.
        exact ⟨c, hc, by omega⟩
      -- A candidate: the parent's chain and the edge.
      · obtain ⟨u, hu, he⟩ := (mem_candidates g _ p v).1 h
        -- The parent's real chain, `k` long.
        obtain ⟨hpc, hpl⟩ := hi.chains p u ((hord _).1 hu)
        -- One longer.
        exact ⟨p ++ [v], ChainTo.step hpc he, by simp [hpl]⟩
    -- A chain at most `k + 1` long.
    · rintro ⟨c, hc, hl⟩
      -- Is there one at most `k` long?
      by_cases hs : ∃ c', ChainTo g c' v ∧ c'.length ≤ k
      -- Yes: met before.
      · exact Or.inl ((hold v).2 hs)
      -- No: this one is `k + 1` long and the shortest, so it has a candidate.
      · have hmin : ∀ c', ChainTo g c' v → k + 1 ≤ c'.length :=
          fun c' h' => Nat.succ_le_of_lt (Nat.lt_of_not_le fun hle => hs ⟨c', h', hle⟩)
        -- Exactly `k + 1` long.
        have hl' : c.length = k + 1 := Nat.le_antisymm hl (hmin c hc)
        -- The candidate.
        exact Or.inr (parent_candidate g k s hi c v hc hl' hmin)
  -- Every source whose shortest chain is `k + 1` long gets an entry.
  case covers =>
    -- The source and its shortest chain.
    intro c v hc hl hmin
    -- It has a candidate.
    obtain ⟨p, hp⟩ := parent_candidate g k s hi c v hc hl hmin
    -- It was not met: no chain is at most `k` long.
    have hw : v ∉ s.visited := by
      -- Met means a chain at most `k` long.
      intro h
      -- Which is shorter than the shortest.
      obtain ⟨c', hc', hl'⟩ := (hold v).1 h
      -- Contradiction.
      have := hmin c' hc'; omega
    -- So `keepFirst` gives it an entry.
    exact keepFirst_covers _ _ p v hp hw
  -- Found chains stay right, and this level's grants are right.
  case found =>
    -- A found chain.
    intro c h
    -- Found before, or at this level.
    rcases List.mem_append.1 h with h | h
    -- Found before.
    · exact hi.found c h
    -- At this level: a nonempty chain of a granting source in the level.
    · simp only [granted, List.mem_map, List.mem_filter, Bool.and_eq_true, Bool.not_eq_true',
        List.isEmpty_eq_false_iff, decide_eq_true_eq] at h
      -- The entry it came from.
      obtain ⟨⟨c0, u⟩, ⟨hx, hne, hg⟩, rfl⟩ := h
      -- In the level.
      have hx := (hord _).1 hx
      -- Its chain is real and shortest.
      have hsh := hi.least c0 u hx
      -- So the source is not the node: the empty chain would be shorter.
      refine ⟨u, hg, fun hu => ?_, (hi.chains c0 u hx).1, hsh⟩
      -- Against the empty chain to the node.
      rcases hsh [] (hu ▸ ChainTo.root) with h | ⟨h, _⟩
      -- Shorter than empty: impossible.
      · simp at h
      -- As long as empty: then empty, which it is not.
      · exact hne (List.eq_nil_of_length_eq_zero h)
  -- Every granting source whose shortest chain is under `k + 1` long is found.
  case complete =>
    -- The source and its shortest chain.
    intro v c hg hr hc hmin hl
    -- Under `k` long, or exactly `k` long.
    rcases Nat.lt_or_eq_of_le (Nat.le_of_lt_succ hl) with hl | hl
    -- Under `k`: found before, and kept.
    · obtain ⟨e, he, hec, hes⟩ := hi.complete v c hg hr hc hmin hl
      -- Still found.
      exact ⟨e, List.mem_append_left _ he, hec, hes⟩
    -- Exactly `k`: the source is in the level and found now.
    · obtain ⟨c', hc'⟩ := hi.covers c v hc hl (fun c'' h'' => hl ▸ hmin c'' h'')
      -- Its level chain is real and `k` long.
      obtain ⟨hcc, hcl⟩ := hi.chains c' v hc'
      -- The source is not the node, so its chain is not empty.
      have hne : c ≠ [] := fun h => hr (chain_nil g v (h ▸ hc))
      -- So `k` is not zero.
      have hk : c'.length ≠ 0 := by
        -- `k` is the length of `c`, which is not empty.
        rw [hcl, ← hl]; exact fun h => hne (List.eq_nil_of_length_eq_zero h)
      -- It is among this level's grants.
      refine ⟨c', List.mem_append_right _ ?_, hcc, hi.least c' v hc'⟩
      -- A granting source's nonempty chain in the level.
      simp only [granted, List.mem_map, List.mem_filter, Bool.and_eq_true, Bool.not_eq_true',
        List.isEmpty_eq_false_iff, decide_eq_true_eq]
      -- That entry.
      exact ⟨(c', v), ⟨(hord _).2 hc', fun h => hk (by rw [show c' = [] from h]; rfl), hg⟩, rfl⟩

-- The invariant holds after every number of levels.
theorem inv_run (g : Graph) : ∀ k, Inv g k (run g k)
  -- At the start.
  | 0 => inv_start g
  -- One level further.
  | k + 1 => inv_step g k (run g k) (inv_run g k)

/-! ## The walk ends -/

-- A list without repeats, all inside another, is no longer than it.
theorem nodup_length_le : ∀ (l m : List Nat), l.Nodup → (∀ x ∈ l, x ∈ m) → l.length ≤ m.length
  -- Nothing is no longer.
  | [], _, _, _ => Nat.zero_le _
  -- Take the first one out of both.
  | a :: l, m, hn, hs => by
    -- The first one is new to the rest.
    obtain ⟨ha, hn⟩ := List.nodup_cons.1 hn
    -- The rest sits in `m` without `a`.
    have hs' : ∀ x ∈ l, x ∈ m.erase a := fun x hx =>
      (List.mem_erase_of_ne (fun h => ha (by subst h; exact hx))).2 (hs x (List.mem_cons_of_mem _ hx))
    -- So it is no longer than `m` without `a`.
    have := nodup_length_le l (m.erase a) hn hs'
    -- Which is one shorter than `m`.
    rw [List.length_erase_of_mem (hs a (List.mem_cons_self _ _))] at this
    -- `a` is in `m`, so `m` is not empty.
    have hm : 0 < m.length := List.length_pos_of_mem (hs a (List.mem_cons_self _ _))
    -- One more on each side.
    simp; omega

-- An empty level stays empty, and nothing else changes.
theorem step_empty (g : Graph) (s : Walk) (h : s.level = []) : stepWith sortLevel g s = s := by
  -- Take the walk apart.
  cases s
  -- Nothing to expand, nothing found.
  simp_all [stepWith, sortLevel, sortBy, candidates, keepFirst, granted]

-- After `n` levels: the met sources have no repeats, are the node or stored
-- edge ends, and a nonempty level means at least `n + 1` are met.
theorem count_run (g : Graph) : ∀ n, (run g n).visited.Nodup ∧
    (∀ v ∈ (run g n).visited, v = g.root ∨ v ∈ g.edges.map Prod.snd) ∧
    ((run g n).level ≠ [] → n + 1 ≤ (run g n).visited.length)
  -- The start: only the node, met once.
  | 0 => by simp [run, runWith, start]
  -- One level further.
  | n + 1 => by
    -- What held before.
    obtain ⟨hn, hm, hl⟩ := count_run g n
    -- Each kept entry adds one met source, never a repeat.
    obtain ⟨hn', hlen⟩ := keepFirst_count (run g n).visited
      (candidates g (sortLevel (run g n).level)) hn
    -- The three facts for the next level.
    refine ⟨hn', ?_, ?_⟩
    -- A newly met source is a candidate's, the end of a stored edge.
    · intro v hv
      -- Met before, or a candidate's source.
      rcases (keepFirst_visited _ _ v).1 hv with h | ⟨p, h⟩
      -- Met before.
      · exact hm v h
      -- A candidate's source: the end of its edge.
      · obtain ⟨u, _, he⟩ := (mem_candidates g _ p v).1 h
        -- That edge.
        exact Or.inr (List.mem_map.2 ⟨(u, v), he, rfl⟩)
    -- A nonempty next level means the level before was nonempty too.
    · intro hne
      -- Before was nonempty: an empty one stays empty.
      have hprev : (run g n).level ≠ [] := by
        -- If it were empty, the next one would be too.
        intro he
        -- The next walk equals this one.
        have := step_empty g (run g n) he
        -- So the next level is empty.
        exact hne (by show (stepWith sortLevel g (run g n)).level = []; rw [this]; exact he)
      -- At least `n + 1` met before.
      have h1 := hl hprev
      -- At least one entry kept now.
      have h2 : 0 < (stepWith sortLevel g (run g n)).level.length := List.length_pos_iff.2 hne
      -- The met sources after the level are what `keepFirst` leaves.
      have hv : (run g (n + 1)).visited =
          (keepFirst (run g n).visited (candidates g (sortLevel (run g n).level))).2 := rfl
      -- One more met for each kept entry.
      rw [hv, hlen]; simp only [stepWith] at h2; omega

-- After `bound g` levels the walk has nothing left to expand, even when the
-- sources loop.
theorem walk_terminates (g : Graph) : (run g (bound g)).level = [] := by
  -- Suppose a level were left.
  apply Classical.byContradiction
  -- Then more sources would be met than exist.
  intro hne
  -- The facts at the bound.
  obtain ⟨hn, hm, hl⟩ := count_run g (bound g)
  -- At least `bound g + 1` met.
  have h1 := hl hne
  -- But all of them are the node or stored edge ends.
  have h2 := nodup_length_le _ (g.root :: g.edges.map Prod.snd) hn
    (fun v hv => by rcases hm v hv with h | h <;> simp [h])
  -- Which number only `bound g`.
  simp [bound] at h1 h2; omega

-- Past the bound, more levels change nothing: the answer is final.
theorem walk_settles (g : Graph) : ∀ n, run g (bound g + n) = run g (bound g)
  -- No more levels.
  | 0 => rfl
  -- One more level on an empty level changes nothing.
  | n + 1 => by
    -- The level is still empty.
    have he : (run g (bound g + n)).level = [] := by rw [walk_settles g n]; exact walk_terminates g
    -- So the step changes nothing.
    show stepWith sortLevel g (run g (bound g + n)) = _
    -- Then by the shorter run.
    rw [step_empty g _ he, walk_settles g n]

/-! ## What `source_paths` returns -/

-- Completeness: every source that lists the actor and can be reached from the
-- node has an entry, a real chain that is its shortest and least.
theorem explain_complete (g : Graph) (v : Nat) (c : Chain) (hg : v ∈ g.grants)
    (hr : v ≠ g.root) (hc : ChainTo g c v) :
    ∃ e, e ∈ explain g ∧ ChainTo g e v ∧ Shortest g e v := by
  -- The source's shortest chain.
  obtain ⟨c0, hc0, hmin⟩ := exists_shortest g v c.length c (Nat.le_refl _) hc
  -- At its length the source is in the level.
  obtain ⟨c', hc'⟩ := (inv_run g c0.length).covers c0 v hc0 rfl hmin
  -- So that level is not empty, and it is before the bound.
  have hlt : c0.length < bound g := by
    -- The facts at that level.
    obtain ⟨hn, hm, hl⟩ := count_run g c0.length
    -- At least `c0.length + 1` met.
    have h1 := hl (List.ne_nil_of_mem hc')
    -- All of them the node or stored edge ends.
    have h2 := nodup_length_le _ (g.root :: g.edges.map Prod.snd) hn
      (fun v hv => by rcases hm v hv with h | h <;> simp [h])
    -- So under the bound.
    simp [bound] at h1 h2 ⊢; omega
  -- Found by the bound.
  obtain ⟨e, he, hec, hes⟩ := (inv_run g (bound g)).complete v c0 hg hr hc0 hmin hlt
  -- And sorting keeps it.
  exact ⟨e, (mem_sortBy _ _ _).2 he, hec, hes⟩

-- Soundness: every entry is a real, nonempty chain from the node to a source
-- that lists the actor.
theorem explain_sound (g : Graph) (e : Chain) (he : e ∈ explain g) :
    ∃ v, v ∈ g.grants ∧ v ≠ g.root ∧ e ≠ [] ∧ ChainTo g e v := by
  -- Found by the walk.
  obtain ⟨v, hg, hr, hc, _⟩ := (inv_run g (bound g)).found e ((mem_sortBy _ _ _).1 he)
  -- Not the node, so not the empty chain.
  exact ⟨v, hg, hr, fun h => hr (chain_nil g v (h ▸ hc)), hc⟩

-- Minimality: each entry is the shortest chain to its source, and the least
-- in dictionary order among the equally short.
theorem explain_minimal (g : Graph) (e : Chain) (v : Nat) (he : e ∈ explain g)
    (hc : ChainTo g e v) : Shortest g e v := by
  -- Found by the walk, for some granting source `u`.
  obtain ⟨u, _, hr, hcu, hs⟩ := (inv_run g (bound g)).found e ((mem_sortBy _ _ _).1 he)
  -- The chain is not empty, since `u` is not the node.
  have hne : e ≠ [] := fun h => hr (chain_nil g u (h ▸ hcu))
  -- A nonempty chain has one end: `u` is `v`.
  rw [← chain_end_unique g e u v hcu hc hne]
  -- Shortest to `u`.
  exact hs

-- Order: the entries come sorted in dictionary order.
theorem explain_sorted (g : Graph) : (explain g).Pairwise (fun a b => lexLe a b = true) :=
  -- Sorting gives a sorted list.
  sortBy_sorted id _

/-! ## Two broken walks, on small graphs -/

-- The walk that returns at the first source found listing the actor.
def stepFirst (g : Graph) (s : Walk) : Walk :=
  -- Once something is found, stop with the first one.
  if s.found = [] then stepWith sortLevel g s else { s with level := [], found := s.found.take 1 }

-- That walk after `n` levels.
def runFirst (g : Graph) : Nat → Walk
  -- Nothing expanded yet.
  | 0 => start g
  -- One more level.
  | n + 1 => stepFirst g (runFirst g n)

-- What the first-match walk returns.
def explainFirst (g : Graph) : List Chain := sortBy id (runFirst g (bound g + 1)).found

-- The walk that expands each level in the order it was found, unsorted.
def explainUnsorted (g : Graph) : List Chain := sortBy id (runWith id g (bound g)).found

-- The node 0 lists sources 1 and 2; both list the actor.
def twoGrants : Graph := { root := 0, edges := [(0, 1), (0, 2)], grants := [1, 2] }

-- The first-match walk answers with source 1 only.
theorem first_match_answer : explainFirst twoGrants = [[1]] := by decide

-- The first-match walk leaves out a source that lists the actor: it is not
-- complete.
theorem first_match_incomplete :
    ¬ ∀ v c, v ∈ twoGrants.grants → v ≠ twoGrants.root → ChainTo twoGrants c v →
      ∃ e, e ∈ explainFirst twoGrants ∧ ChainTo twoGrants e v := by
  -- Suppose it were.
  intro h
  -- Source 2 is listed by the node.
  have h2 : ChainTo twoGrants [2] 2 := ChainTo.step (c := []) ChainTo.root (by decide)
  -- So it would have an entry.
  obtain ⟨e, he, hc⟩ := h 2 [2] (by decide) (by decide) h2
  -- The only entry is `[1]`.
  rw [first_match_answer, List.mem_singleton] at he
  -- `[1]` ends at 1, not 2.
  subst he
  -- Its last source.
  have := chain_last _ _ _ hc (by simp)
  -- 1 is not 2.
  simp at this

-- The node 0 lists source 2 first, then 1; both list 3, which lists the actor.
def diamond : Graph := { root := 0, edges := [(0, 2), (0, 1), (2, 3), (1, 3)], grants := [3] }

-- The unsorted walk gives source 3 the chain through 2.
theorem unsorted_answer : explainUnsorted diamond = [[2, 3]] := by decide

-- The sorted walk gives it the chain through 1.
theorem sorted_answer : explain diamond = [[1, 3]] := by decide

-- The unsorted walk's entry is as short as another chain but later in
-- dictionary order: it is not minimal.
theorem unsorted_not_minimal :
    ¬ ∀ e v, e ∈ explainUnsorted diamond → ChainTo diamond e v → Shortest diamond e v := by
  -- Suppose it were.
  intro h
  -- The chain through 2.
  have h23 : ChainTo diamond [2, 3] 3 :=
    ChainTo.step (c := [2]) (ChainTo.step (c := []) ChainTo.root (by decide)) (by decide)
  -- The chain through 1.
  have h13 : ChainTo diamond [1, 3] 3 :=
    ChainTo.step (c := [1]) (ChainTo.step (c := []) ChainTo.root (by decide)) (by decide)
  -- The entry through 2 would come no later than the one through 1.
  rcases h [2, 3] 3 (by rw [unsorted_answer]; simp) h23 [1, 3] h13 with h | ⟨_, h⟩
  -- Not shorter: both two long.
  · simp at h
  -- Not earlier: 2 comes after 1.
  · simp [lexLe] at h

end NacExplainSources
