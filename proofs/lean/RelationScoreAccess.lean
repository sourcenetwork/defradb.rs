/-!
# RelationScoreAccess: a score lifted along a relation path comes only from readable documents

The story, in plain words. A search such as
`File { score: BM25(query: "handle", fields: ["name", "functions.name"]) }`
scores a file (the root) from the documents its path reaches: the functions
(the leaves) that hold the term. A longer path, `files.functions.name`, goes
through a middle document on the way. Some of those documents may be ones the
reader is not allowed to read.

Who acts: the reader, who sends the search; the search, which scores the
leaf collection from its own index and lifts each leaf's score onto the root
by following the relation, one hop at a time, adding the scores of every leaf
that reaches the same root.

The route: the documents between the root and a leaf, in order, ending at the
leaf. The root itself is not in it, because the plan checks the root as it
does for a search on the root's own fields. A route contributes to the root's
score when its leaf holds the term, by the leaf's score (zero when it does not). Each
document of it is readable or not.

What must never happen:
- a root scoring from a route that holds a document the reader cannot read:
  with the gate, a route adds its leaf's score only when every document on it
  is readable (`gated_needs_every_document`), and a route through an unreadable
  middle document adds nothing even though its leaf is readable
  (`gated_blocks_hidden_middle`); without the gate it adds the leaf's score
  (`ungated_passes_hidden_middle`);
- the root's score, as a number, depending on a document the reader cannot
  read, which would tell them that document matches: for two sets of routes the
  reader cannot tell apart, the gated score is the same number
  (`gated_ignores_unreadable`), including when a readable route also matches;
  without the gate it differs (`ungated_reveals_unreadable`);
- the gate changing anything for a reader who may read every document, or a
  collection nothing gates: no policy and no app read validator
  (`all_readable_unchanged`).

What the gate does not touch, on purpose: the numbers a score is built from
(the count of documents, their average length and each term's frequency) are
taken over the whole collection of each field searched, for every reader.
This file does not model them: a score for a readable document is not a
function of which routes the reader may read, so they are not part of the
decision proved here. The requirement `defra.bm25.relation_acp` records what
that choice leaks.

Rust anchors: `QueryRunner::compute_fulltext_path_scores` in
`crates/engine/query/src/runner/query/nested_fulltext.rs`, which asks
`QueryRunner::read_gate` (`crates/engine/query/src/runner/mod.rs`) for each
collection the path passes through and `ReadGate::retain_readable`
(`crates/engine/query/src/plan/read_gate.rs`) to leave out the unreadable
documents, after the leaf's search and after each hop that does not end at
the root. `AcpRead::bind`
(`crates/engine/query/src/plan/permission_filter.rs`) is the question a plan's
permission filter asks of a row, so the two cannot differ.
-/

namespace RelationScoreAccess -- Keep these definitions together.

-- One document on a route.
structure Doc where
  readable : Bool -- whether the reader may read it: its policy and any app read validator allow it
  deriving DecidableEq

-- A route from the root's first hop to a leaf.
structure Route where
  docs : List Doc -- the documents on the way, the leaf last
  weight : Nat -- the leaf's score for the query: zero when the term is not in it
  deriving DecidableEq

-- Whether every document on a route is one the reader may read.
def Route.visible (r : Route) : Bool :=
  r.docs.all (·.readable) -- one unreadable document makes the route invisible

-- What a route adds to the root's score, with the gate or without it.
def contribution (gated : Bool) (r : Route) : Nat :=
  if !gated || r.visible then r.weight else 0 -- the gate drops the whole route

-- The root's score: the contributions of every route added up, as the lift does.
def score (gated : Bool) : List Route → Nat
  | [] => 0 -- no route, no score
  | r :: rs => contribution gated r + score gated rs -- one route at a time

-- With the gate, a route adds its leaf's score exactly when every document on it is readable.
theorem gated_needs_every_document (r : Route) :
    contribution true r = if r.docs.all (·.readable) then r.weight else 0 := by
  simp [contribution, Route.visible] -- `!true || v` is `v`

-- A route through an unreadable middle document adds nothing under the gate,
-- though its leaf is readable and matches.
theorem gated_blocks_hidden_middle :
    contribution true ⟨[⟨false⟩, ⟨true⟩], 5⟩ = 0 := by
  decide -- the middle document is unreadable, so the route is invisible

-- Without the gate, the same route adds its leaf's score.
theorem ungated_passes_hidden_middle :
    contribution false ⟨[⟨false⟩, ⟨true⟩], 5⟩ = 5 := by
  decide -- only the leaf's score is asked

-- Two sets of routes the reader cannot tell apart: they hold the same routes
-- the reader can read in full, in the same order. Routes with an unreadable
-- document may be there or not, and hold anything: a root with none and a root
-- with several cannot be told apart.
def Same (as bs : List Route) : Prop :=
  as.filter (·.visible) = bs.filter (·.visible) -- only the readable routes are seen

-- With the gate, the score is that of the readable routes alone.
theorem score_ignores_hidden (routes : List Route) :
    score true routes = score true (routes.filter (·.visible)) := by
  induction routes with                                -- one route at a time
  | nil => rfl                                         -- no routes: same score
  | cons r rs ih =>                                    -- a route and the rest:
    by_cases hr : r.visible = true                     --   it is readable in full or not
    · simp [List.filter_cons, hr, score, contribution, ih] -- kept: it adds the same on both sides
    · simp at hr                                       -- not readable in full:
      simp [List.filter_cons, hr, score, contribution, ih] -- dropped, and it added nothing

-- The gated score is the same number for routes the reader cannot tell apart,
-- so it reveals nothing about an unreadable document, even next to a readable
-- route that matches.
theorem gated_ignores_unreadable {as bs : List Route} (h : Same as bs) :
    score true as = score true bs := by
  rw [score_ignores_hidden as, score_ignores_hidden bs, h] -- both are the score of the same readable routes

-- Without the gate, two sets the reader cannot tell apart can score
-- differently: the search leaks whether an unreadable document matches.
theorem ungated_reveals_unreadable :
    ∃ as bs, Same as bs ∧ score false as ≠ score false bs :=
  ⟨[⟨[⟨false⟩], 3⟩], [],                               -- a root with an unreadable leaf that matches, and one with no route
    by simp [Same, Route.visible],                     -- the reader cannot tell them apart
    by decide⟩                                         -- yet the ungated scores differ

-- When the reader may read every document (or nothing gates the
-- collections: no policy, no app read validator), the gate changes nothing.
theorem all_readable_unchanged (routes : List Route)
    (h : ∀ r ∈ routes, r.visible = true) :
    score true routes = score false routes := by
  induction routes with                                -- one route at a time
  | nil => rfl                                         -- no routes: both zero
  | cons r rs ih =>                                    -- a route and the rest:
    have hr := h r (List.mem_cons_self ..)             --   this route is readable in full,
    have hrs := ih (fun s hs => h s (List.mem_cons_of_mem _ hs)) -- and so is every other
    simp [score, contribution, hr, hrs]                --   the gate asks nothing the route fails

end RelationScoreAccess
