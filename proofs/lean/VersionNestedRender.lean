/-!
# VersionNestedRender: `_version` keeps every nested selection it can fill

The story, in plain words. A query asks for `_version { heads { heads { … } } }`:
a selection inside a selection, as deep as the client likes. The commit rows
the database read hold data to some depth too: a commit's `heads` hold
commits that have `heads` of their own, one level further.

Who acts: the renderer (`QueryRunner::render_commit`, which hands each
nested selection to `QueryRunner::render_nested`). It walks the selection and
the data side by side and writes what both have.

What can happen: the selection goes deeper than the data (the deeper part
comes back as an empty list, which holds nothing), the data goes deeper
than the selection (the rest is not asked for), or both go equally deep.

What must never happen:
- a level both the selection and the data have being left out of the
  answer (`render_keeps_shared_depth`). The renderer before #4304 stopped
  after one nested level, so `heads { heads }` lost its inner `heads`
  (`capped_loses_a_level`);
- the answer holding content deeper than the data or than the client asked
  (`render_within_selection`, `render_within_data`). An empty list where
  the data ends counts as no content: it shows nothing the data lacks.

The model keeps only depth: how many nested levels a selection asks for,
how many the data holds, and how deep the answer's content goes. Left out,
because each level treats them alike: the fields, aliases and filter of a
level, its order and its `__typename`, whether a level's value is a list (`links`, `heads`, each item
rendered) or one object (`signature`, rendered as it is) — `render_nested`
recurses the same way for both — and the fallback for a missing nested field
(an empty list for a list field, `null` for the nullable `signature` object).

What the model does not promise: how deep the commit rows go. The load
reads as deep as the selection asks (`CommitShape.lean`), so the data is
never shallower than the selection where the history goes on.

Rust anchors: `QueryRunner::render_commit`, `QueryRunner::render_commit_nested`
(shared by `_commits` and `_version`), `QueryRunner::render_nested` and
`QueryRunner::render_nested_object` in
`crates/engine/query/src/runner/commits/rendering.rs`.
-/

namespace VersionNestedRender

-- A selection or a data tree, by how deep it nests: `0` is a plain value,
-- `n + 1` is a level holding something `n` deep.
abbrev Depth := Nat

-- The renderer now: it goes one level down wherever both the selection
-- and the data go one level down, and stops when either one ends.
def render : Depth → Depth → Depth
  | sel + 1, data + 1 => render sel data + 1   -- both nest: render inside
  | _, _ => 0                                  -- either ends: stop here

-- The renderer before #4304: the same walk, but it never went below the
-- first nested level (`min … 1`), so deeper selections were dropped.
def cappedRender (sel data : Depth) : Depth :=
  min (render sel data) 1                      -- at most one nested level

/-! ## Promises -/

-- Promise: the answer goes exactly as deep as the selection and the data
-- both go; no shared level is lost.
theorem render_keeps_shared_depth (sel data : Depth) :
    render sel data = min sel data := by
  induction sel generalizing data with  -- walk the selection one level at a time
  | zero => simp [render]                      -- no selection: nothing to render
  | succ s ih =>                               -- the selection nests one more level
    cases data with                            -- look at the data at this level
    | zero => simp [render]                    -- no data: nothing to render
    | succ d => simp [render, ih, Nat.succ_min_succ]  -- one level, then the rest

-- Promise: the answer never goes deeper than the client asked.
theorem render_within_selection (sel data : Depth) : render sel data ≤ sel := by
  rw [render_keeps_shared_depth]   -- the answer's depth is the smaller of the two
  exact Nat.min_le_left _ _        -- and the smaller is at most the selection's

-- Promise: the answer never goes deeper than the data holds.
theorem render_within_data (sel data : Depth) : render sel data ≤ data := by
  rw [render_keeps_shared_depth]   -- the answer's depth is the smaller of the two
  exact Nat.min_le_right _ _       -- and the smaller is at most the data's

-- The bug #4304 fixes: `heads { heads }` (two levels asked, two held)
-- came back one level deep.
theorem capped_loses_a_level : cappedRender 2 2 = 1 ∧ render 2 2 = 2 := by
  decide                                       -- 1 shown where 2 were asked and held

end VersionNestedRender
