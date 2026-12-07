/-!
# ChunkSimilarity: ranking articles by their best chunk from the nearest chunks

The story, in plain words. An article's long text is cut into chunks, and each
chunk has its own vector. A similarity query on articles wants the `k` articles
whose best chunk is nearest to the query vector, and gives each article its best
chunk's score.

The fast way asks the vector index for the nearest chunks first. Some of them
are thrown away: a chunk the article's current text no longer uses, a forged
one, or one whose article the reader may not see or the filter rejects. The
rest are "accepted". The next search can skip chunks of articles already found.
Once the accepted chunks read so far name at least `k` different articles, the query stops reading and ranks those articles by the
best accepted chunk it saw for each.

The slow way reads every chunk of every article and does the same ranking.

What the fast way promises: each article it returns gets the best accepted
chunk the index returned for it, and no other chunk of the article is read.
That is `best p pre` below, so it never scores an article above its true best
(`returned_never_above_true`).

What must never happen: the fast way returning other articles, or other scores,
than the slow way, when the index is exact. It can't, as long as the chunks read
so far really are the nearest ones (every chunk read scores at least as high as
every chunk not read). Only an exact index (flat) promises that. An approximate
one, like HNSW, can skip a near chunk, and then an article can score lower, or
the set of articles on the page can differ from the slow way's. The promises are
`prefix_best_exact`, `unread_ranks_no_higher` and `prefix_top_is_top`.

After a wide search far more articles are found than the page needs. So the
code keeps only the articles that score at least the `k`-th best among the
chunks read, ties included, and drops the rest. `cut_stays_below` and
`top_of_kept_is_top` say why that gives the same page.

When the page needs more articles than the chunks read name, the query gives
up and scores every article. What the index returned is not every stored chunk.
An index that searches only some of its lists, or a graph walk that can't reach
a chunk, misses one it holds. A cosine index holds no entry at all for a vector
with no usable direction, though such a chunk still scores. Either way the
article the chunk belongs to can lose its score (`short_alone_loses_an_article`)
or score too low (`short_alone_lowers_an_article`).

So the query asks the chunk collection which stored chunks the index did not
return. Call them the rest. An article's best is the better of its best among
the returned chunks, which the query already read, and its best among the rest
(`rest_fills_in`), and it has a score exactly when one of the two has a chunk
that counts (`rest_finds_the_same`). An article with no chunk among the rest
needs no chunk read (`no_rest_is_exhaustive`). When the rest is too long to
list, the query reads every article's chunks instead.

Scores are natural numbers here: only their order matters, and larger is nearer.
Two chunks of one article may hold the same text, so the same hash, with
different vectors: peers that sign or encrypt keep a chunk each. Each is its
own entry in the list, so an article's best is the highest over every copy.

Code it models:
  crates/engine/query/src/plan/chunk_similarity/best.rs   best_per_parent
  crates/engine/query/src/plan/chunk_similarity/widen.rs  Widening::run (stops at k accepted articles)
  crates/engine/query/src/plan/chunk_similarity/search.rs Found::take (how many articles the chunks read name)
  crates/engine/query/src/plan/chunk_similarity/search.rs Found::scope, Found::exclude_found (accepted parent chunks)
  crates/engine/query/src/plan/chunk_similarity/best.rs   top_with_ties (the articles kept for the page)
  crates/engine/query/src/plan/chunk_similarity/search.rs Known::returned_best, Searched::Exhausted (rest)
  crates/engine/query/src/plan/chunk_similarity/listed.rs rest_of, best_scores (the returned chunks and the rest)
  crates/engine/query/src/plan/chunk_similarity/routed.rs scoring (the fallback, with and without a rest)
  crates/database/db/src/read/index_entries.rs            entries_outside (the stored chunks the index did not return)
-/

namespace ChunkSimilarity

-- One chunk the index can return: its article, its score, and whether it is accepted.
structure Chunk where
  -- The article the chunk belongs to.
  parent : Nat
  -- How near the chunk is to the query vector; larger is nearer.
  score : Nat
  -- Whether it passed every check (listed, honest, readable, filtered in).
  ok : Bool

-- Whether chunk `c` is an accepted chunk of article `p`.
def counts (p : Nat) (c : Chunk) : Bool :=
  -- Accepted, and of this article.
  c.ok && c.parent == p

-- An article's best score among chunks `cs`: the highest accepted chunk of it, 0 for none.
def best (p : Nat) : List Chunk → Nat
  -- No chunks, no score.
  | [] => 0
  -- An accepted chunk of `p` competes with the best of the rest; any other chunk is skipped.
  | c :: cs => if counts p c then max c.score (best p cs) else best p cs

-- Article `p` is found in `cs` when some accepted chunk in `cs` belongs to it.
def found (cs : List Chunk) (p : Nat) : Prop :=
  -- There is a chunk in the list that counts for `p`.
  ∃ c ∈ cs, counts p c = true

-- Reading two lists one after the other gives the better of their two bests.
theorem best_append (p : Nat) (a b : List Chunk) :
    -- The best over both lists is the larger of the two bests.
    best p (a ++ b) = max (best p a) (best p b) := by
  -- Walk down the first list.
  induction a with
  -- An empty first list adds nothing: max 0 x = x.
  | nil => simp [best]
  -- A chunk in front either competes or is skipped, on both sides alike.
  | cons c cs ih =>
    -- Unfold one step and split on whether the chunk counts.
    simp only [List.cons_append, best]
    -- Both branches rearrange maxima.
    split <;> simp [ih, Nat.max_assoc]

-- A chunk that counts for `p` scores no higher than `p`'s best.
theorem le_best (p : Nat) (cs : List Chunk) (c : Chunk)
    (hc : c ∈ cs) (hk : counts p c = true) :
    -- Its score is at most the best.
    c.score ≤ best p cs := by
  -- Walk down the list to the chunk.
  induction cs with
  -- The empty list holds no chunk.
  | nil => cases hc
  -- Either this is the chunk, or it is further down.
  | cons d ds ih =>
    -- Unfold one step of `best`.
    simp only [best]
    -- Split on where `c` sits.
    cases List.mem_cons.mp hc with
    -- It is the head: it counts, so it is one side of the max.
    | inl h => subst h; simp only [hk, if_true]; exact Nat.le_max_left _ _
    -- It is further down: the best of the rest bounds it.
    | inr h =>
      -- Whatever the head does, the rest's best is at most the total.
      have := ih h
      -- Both branches keep the rest's best below the result.
      split <;> omega

-- When every chunk scores at most `b`, so does every article's best.
theorem best_le (p : Nat) (cs : List Chunk) (b : Nat)
    (h : ∀ c ∈ cs, c.score ≤ b) :
    -- The best is at most the bound.
    best p cs ≤ b := by
  -- Walk down the list.
  induction cs with
  -- No chunks: the best is 0.
  | nil => simp [best]
  -- The head is bounded, and so is the rest by induction.
  | cons d ds ih =>
    -- The head's bound.
    have hd := h d (List.mem_cons_self d ds)
    -- The rest's bound.
    have hr := ih (fun c hc => h c (List.mem_cons_of_mem d hc))
    -- Unfold and split; each branch is a max of bounded numbers.
    simp only [best]
    split <;> omega

-- An article not found in `cs` has best 0 there.
theorem best_of_not_found (p : Nat) (cs : List Chunk) (h : ¬ found cs p) :
    -- No accepted chunk of it, so nothing to score.
    best p cs = 0 := by
  -- Walk down the list.
  induction cs with
  -- No chunks: 0 by definition.
  | nil => rfl
  -- The head does not count, and the rest is not found either.
  | cons d ds ih =>
    -- The head would make `p` found if it counted.
    have hd : counts p d = false := by
      -- Suppose it counted.
      cases hk : counts p d with
      -- It doesn't: done.
      | false => rfl
      -- It does: then `p` is found, against the hypothesis.
      | true => exact absurd ⟨d, List.mem_cons_self d ds, hk⟩ h
    -- The rest cannot make `p` found either.
    have hr : ¬ found ds p := fun ⟨c, hc, hk⟩ => h ⟨c, List.mem_cons_of_mem d hc, hk⟩
    -- Skip the head and use the rest.
    simp [best, hd, ih hr]

-- The setting every promise below shares: all chunks are the ones read (`pre`)
-- followed by the ones not read (`rest`), and every chunk read scores at least as
-- high as every chunk not read. That is what "nearest first" gives.
def NearestFirst (pre rest : List Chunk) : Prop :=
  -- Each read chunk is at least as near as each unread one.
  ∀ c ∈ pre, ∀ d ∈ rest, d.score ≤ c.score

-- Promise (prefix_best_exact): an article found among the chunks read already has
-- its true best score. Reading further cannot raise it.
theorem prefix_best_exact (pre rest : List Chunk) (p : Nat)
    (near : NearestFirst pre rest) (hp : found pre p) :
    -- The best over everything equals the best over what was read.
    best p (pre ++ rest) = best p pre := by
  -- Take the read chunk that makes `p` found.
  obtain ⟨c, hc, hk⟩ := hp
  -- It scores at most `p`'s best among the read chunks.
  have h1 := le_best p pre c hc hk
  -- Every unread chunk scores at most it, so their best does too.
  have h2 := best_le p rest c.score (fun d hd => near c hc d hd)
  -- Split the total into read and unread parts.
  rw [best_append]
  -- The unread part never wins the max.
  omega

-- Promise (unread_ranks_no_higher): an article not found among the chunks read
-- scores no higher, over all chunks, than any article that was found.
theorem unread_ranks_no_higher (pre rest : List Chunk) (p q : Nat)
    (near : NearestFirst pre rest) (hp : found pre p) (hq : ¬ found pre q) :
    -- The unseen article's true best is at most the seen article's true best.
    best q (pre ++ rest) ≤ best p (pre ++ rest) := by
  -- The seen article's true best is its best among what was read.
  rw [prefix_best_exact pre rest p near hp]
  -- The unseen article has nothing among what was read.
  rw [best_append, best_of_not_found q pre hq]
  -- Take the read chunk that makes `p` found.
  obtain ⟨c, hc, hk⟩ := hp
  -- It bounds every unread chunk, and it is at most `p`'s best.
  have h1 := le_best p pre c hc hk
  have h2 := best_le q rest c.score (fun d hd => near c hc d hd)
  -- So max 0 (unread best) ≤ c.score ≤ p's best.
  omega

-- `top` is a top-k of the articles found in `cs`: every article in it is found,
-- and every found article outside it scores no higher than any article in it.
-- Ties are why this says "a" top-k: any order between equal scores is fine.
def IsTop (cs : List Chunk) (top : List Nat) : Prop :=
  -- Every chosen article is found,
  (∀ p ∈ top, found cs p) ∧
  -- and none left out beats one chosen.
  (∀ p ∈ top, ∀ q, found cs q → q ∉ top → best q cs ≤ best p cs)

-- Promise (prefix_top_is_top): pick the top `k` articles from the chunks read,
-- `k` being however many the query wants. They are a top `k` of the exhaustive
-- answer too, with the very same scores. Reading stops once `k` different
-- articles are found, so `top` can be filled from what was read.
theorem prefix_top_is_top (pre rest : List Chunk) (top : List Nat)
    (near : NearestFirst pre rest) (h : IsTop pre top) :
    -- A top-k of everything, and each chosen article keeps its score.
    IsTop (pre ++ rest) top ∧ ∀ p ∈ top, best p (pre ++ rest) = best p pre := by
  -- Name the two halves of the hypothesis.
  obtain ⟨hfound, hbeat⟩ := h
  -- The scores of chosen articles do not change.
  have same : ∀ p ∈ top, best p (pre ++ rest) = best p pre :=
    fun p hp => prefix_best_exact pre rest p near (hfound p hp)
  -- Assemble the three facts.
  refine ⟨⟨?_, ?_⟩, same⟩
  -- A chosen article found in the read chunks is found in all chunks.
  · intro p hp
    -- Its witness chunk is still there.
    obtain ⟨c, hc, hk⟩ := hfound p hp
    exact ⟨c, List.mem_append_left rest hc, hk⟩
  -- No article left out beats a chosen one.
  · intro p hp q _ hqt
    -- Either the left-out article was seen among the read chunks, or not.
    by_cases hq : found pre q
    -- Seen: its score did not change, and the prefix ranking already put it lower.
    · rw [same p hp, prefix_best_exact pre rest q near hq]
      exact hbeat p hp q hq hqt
    -- Not seen: it scores no higher than any seen article.
    · exact unread_ranks_no_higher pre rest p q near (hfound p hp) hq

-- Promise (returned_never_above_true): an article's score from the chunks the
-- index returned is never above its true best. A chunk the index missed can only
-- lower it.
theorem returned_never_above_true (p : Nat) (pre rest : List Chunk) :
    -- The best over the returned chunks is at most the best over every chunk.
    best p pre ≤ best p (pre ++ rest) := by
  -- The best over both lists is the larger of the two bests.
  rw [best_append]
  -- And the larger of two is at least the first.
  exact Nat.le_max_left _ _

-- Promise (missed_chunk_lowers): without nearest first, a missed chunk can
-- leave an article below its true best. That is the price of an approximate index.
theorem missed_chunk_lowers :
    -- The returned chunk scores 1; the missed one, of the same article, scores 2.
    best 0 [⟨0, 1, true⟩] < best 0 ([⟨0, 1, true⟩] ++ [⟨0, 2, true⟩]) := by
  -- Both sides are small numbers to compute.
  decide

-- Promise (cut_stays_below): with the nearest chunks read first, an article
-- whose best read chunk falls below the cut `f` still scores below every
-- article at or above the cut once every chunk counts. So dropping it unread
-- can't change which articles make the page.
theorem cut_stays_below (pre rest : List Chunk) (p q f : Nat)
    (near : NearestFirst pre rest) (hp : found pre p) (hq : found pre q)
    (hkept : f ≤ best p pre) (hcut : best q pre < f) :
    -- The dropped article stays strictly below the kept one.
    best q (pre ++ rest) < best p (pre ++ rest) := by
  -- Both were found, so neither score changes when every chunk counts.
  rw [prefix_best_exact pre rest p near hp, prefix_best_exact pre rest q near hq]
  -- Below the cut is below anything at or above it.
  omega

-- `top` is a top-k of the articles `cands` by `score`: each chosen one is a
-- candidate, and no candidate left out beats one chosen.
def TopAmong (score : Nat → Nat) (cands top : List Nat) : Prop :=
  -- Every chosen article is a candidate,
  (∀ p ∈ top, p ∈ cands) ∧
  -- and none left out scores above one chosen.
  (∀ p ∈ top, ∀ q ∈ cands, q ∉ top → score q ≤ score p)

-- Promise (top_of_kept_is_top): keep only the `kept` articles, those at or above
-- the cut `f`, and pick a top-k of them by the scores the index returned. It is a
-- top-k of every found article, the dropped ones (`cut`) included, by their
-- true scores.
theorem top_of_kept_is_top (pre rest : List Chunk) (kept cut top : List Nat) (f : Nat)
    (near : NearestFirst pre rest)
    (hkept : ∀ p ∈ kept, found pre p ∧ f ≤ best p pre)
    (hcut : ∀ q ∈ cut, found pre q ∧ best q pre < f)
    (h : TopAmong (fun p => best p pre) kept top) :
    -- The same pick is a top-k of the kept and the dropped together.
    TopAmong (fun p => best p (pre ++ rest)) (kept ++ cut) top := by
  -- Name the two halves of the hypothesis.
  obtain ⟨hin, hbeat⟩ := h
  -- A chosen article is kept, so it is among all the candidates.
  refine ⟨fun p hp => List.mem_append_left cut (hin p hp), ?_⟩
  -- Take a chosen article `p` and a candidate `q` left out.
  intro p hp q hq hqt
  -- The chosen article is kept, so found and at or above the cut.
  obtain ⟨hpf, hpk⟩ := hkept p (hin p hp)
  -- The candidate was either kept or dropped.
  cases List.mem_append.mp hq with
  -- Kept: both true scores are the returned ones, and the pick put it no higher.
  | inl hk =>
    -- A kept article was found among the returned chunks.
    have hqf := (hkept q hk).1
    -- Apply the score functions, then replace both true scores with the returned ones.
    show best q (pre ++ rest) ≤ best p (pre ++ rest)
    rw [prefix_best_exact pre rest p near hpf, prefix_best_exact pre rest q near hqf]
    -- The pick among the kept already ordered them.
    exact hbeat p hp q hk hqt
  -- Dropped: it falls below every kept article.
  | inr hc =>
    -- The dropped one is found and below the cut.
    obtain ⟨hqf, hqc⟩ := hcut q hc
    -- So it scores strictly lower once every chunk counts.
    have := cut_stays_below pre rest p q f near hpf hqf hpk hqc
    -- Strictly lower is no higher.
    exact Nat.le_of_lt this

-- The stored chunks, each marked with whether the index returned it. The mark
-- belongs to the stored chunk, not to its text or vector, as a short id does.
abbrev Stored := List (Chunk × Bool)

-- Every stored chunk, returned or not.
def allOf (s : Stored) : List Chunk :=
  -- Drop the marks.
  s.map (·.1)

-- The chunks the index returned.
def returnedOf (s : Stored) : List Chunk :=
  -- Keep the marked ones, then drop the marks.
  (s.filter (·.2)).map (·.1)

-- The rest: the stored chunks the index did not return, with or without an entry there.
def restOf (s : Stored) : List Chunk :=
  -- Keep the unmarked ones, then drop the marks.
  (s.filter (fun c => !c.2)).map (·.1)

-- Promise (rest_fills_in): an article's true best is the better of its best among
-- the returned chunks and its best among the rest. So reading only the rest
-- gives the score an exhaustive ranking gives.
theorem rest_fills_in (p : Nat) (s : Stored) :
    -- The best over every stored chunk is the larger of the two bests.
    best p (allOf s) = max (best p (returnedOf s)) (best p (restOf s)) := by
  -- Walk down the stored chunks.
  induction s with
  -- No chunks: every best is 0.
  | nil => rfl
  -- The first chunk is on one side or the other, and counts or doesn't.
  | cons c cs ih =>
    -- Split the chunk from its mark.
    obtain ⟨c, returned⟩ := c
    -- Name the three lists one step in.
    simp only [allOf, returnedOf, restOf] at ih ⊢
    -- In each of the four cases both sides take the same maxima.
    cases returned <;> by_cases hk : counts p c <;>
      simp [best, hk, ih] <;> omega

-- Promise (rest_finds_the_same): an article has a chunk that counts exactly when
-- the returned chunks or the rest hold one. So a missing score is missing in an
-- exhaustive ranking too, and the query shows null for neither more nor fewer articles.
theorem rest_finds_the_same (p : Nat) (s : Stored) :
    -- Found among every stored chunk, or among one of the two parts.
    found (allOf s) p ↔ found (returnedOf s) p ∨ found (restOf s) p := by
  -- Spell out what found and the three lists mean.
  simp only [found, allOf, returnedOf, restOf, List.mem_map, List.mem_filter]
  -- Show the two directions.
  constructor
  -- A stored chunk that counts is in the part its mark says.
  · rintro ⟨c, ⟨⟨d, mark⟩, hd, rfl⟩, hk⟩
    -- Split on the mark.
    cases mark with
    -- Returned: it is on the left.
    | true => exact Or.inl ⟨d, ⟨(d, true), ⟨hd, rfl⟩, rfl⟩, hk⟩
    -- Not returned: it is on the right.
    | false => exact Or.inr ⟨d, ⟨(d, false), ⟨hd, rfl⟩, rfl⟩, hk⟩
  -- A chunk of either part is stored.
  · rintro (⟨c, ⟨d, ⟨hd, _⟩, rfl⟩, hk⟩ | ⟨c, ⟨d, ⟨hd, _⟩, rfl⟩, hk⟩)
    -- From the returned chunks.
    · exact ⟨d.1, ⟨d, hd, rfl⟩, hk⟩
    -- From the rest.
    · exact ⟨d.1, ⟨d, hd, rfl⟩, hk⟩

-- Promise (no_rest_is_exhaustive): an article with no chunk that counts among the
-- rest already has its true best from the returned chunks, so none of its chunks
-- is read.
theorem no_rest_is_exhaustive (p : Nat) (s : Stored) (h : ¬ found (restOf s) p) :
    -- Its best over the returned chunks is its best over every stored chunk.
    best p (allOf s) = best p (returnedOf s) := by
  -- The rest adds a best of 0.
  rw [rest_fills_in, best_of_not_found p (restOf s) h]
  -- And 0 never wins.
  exact Nat.max_zero _

-- Promise (short_alone_loses_an_article): taking a short answer for every stored
-- chunk can leave out an article's only chunk, and the article loses its score.
theorem short_alone_loses_an_article :
    -- The index returned article 0's chunk and not article 1's, which scores 2.
    best 1 (returnedOf [(⟨0, 1, true⟩, true), (⟨1, 2, true⟩, false)])
      < best 1 (allOf [(⟨0, 1, true⟩, true), (⟨1, 2, true⟩, false)]) := by
  -- Both sides are small numbers to compute.
  decide

-- Promise (short_alone_lowers_an_article): it can also leave out the best chunk of
-- an article it did return a chunk for, and the article scores too low.
theorem short_alone_lowers_an_article :
    -- The index returned article 0's chunk that scores 1 and not the one that scores 2.
    best 0 (returnedOf [(⟨0, 1, true⟩, true), (⟨0, 2, true⟩, false)])
      < best 0 (allOf [(⟨0, 1, true⟩, true), (⟨0, 2, true⟩, false)]) := by
  -- Both sides are small numbers to compute.
  decide

end ChunkSimilarity

namespace ChunkSimilarity

-- When ChunkSearch::exclude_found adds only chunks whose parent is already
-- accepted, excluding those chunks cannot remove a chunk of the new article.
theorem excluding_found_keeps_other_articles (p : Nat) (cs : List Chunk)
    -- The list of article IDs already accepted in ChunkSearch::run.
    (accepted : List Nat) (newArticle : p ∉ accepted) :
    -- For a new article, filtering those IDs leaves its best score unchanged.
    best p (cs.filter (fun c => !(accepted.contains c.parent))) = best p cs := by
  -- Consider the chunks from nearest to farthest, one at a time.
  induction cs with
  -- Neither list holds a chunk at the end.
  | nil => rfl
  -- Either the first chunk stays, or it belongs to a found article.
  | cons c cs ih =>
    -- The tail has the same score by induction.
    simp only [List.filter_cons]
    -- Branch on whether the first chunk survives the filter.
    split
    -- A retained chunk competes in both lists.
    · simp only [best, ih]
    -- A removed chunk cannot belong to the new article.
    · rename_i removed
      -- An article ID present in the accepted list differs from the new ID.
      have different : c.parent ≠ p := by
        -- If the IDs were equal the filter would have kept this chunk.
        intro same
        -- Substitute and use the fact that the new article is not accepted.
        simp [same, newArticle] at removed
      -- Removing another article's chunk does not change this article's best.
      rw [ih]; simp [best, counts, different]

-- Removing found articles cannot remove an unfound article from the candidate list.
theorem excluding_found_keeps_discovery (p : Nat) (cs : List Chunk)
    -- The search is still looking for this article.
    (accepted : List Nat) (newArticle : p ∉ accepted) :
    -- Some chunk qualifies before the filter exactly when one qualifies after it.
    found (cs.filter (fun c => !(accepted.contains c.parent))) p ↔ found cs p := by
  -- Check each direction.
  constructor
  -- A chunk remaining after filtering was already in the original list.
  · rintro ⟨c, present, ok⟩
    -- Keep that same witness in the original list.
    exact ⟨c, (List.mem_filter.mp present).1, ok⟩
  -- A qualifying chunk has the new article's ID and so survives the filter.
  · rintro ⟨c, present, ok⟩
    -- A chunk counts only when it belongs to the article being scored.
    have same : c.parent = p := by
      -- Read the ID equality from the second half of the validity check.
      exact (show c.ok = true ∧ c.parent = p by simpa [counts] using ok).2
    -- The same chunk now witnesses discovery in the filtered list.
    exact ⟨c, List.mem_filter.mpr ⟨present, by simp [same, newArticle]⟩, ok⟩

end ChunkSimilarity
