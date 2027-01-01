/-!
# CommitShape: a commit query loads every nested commit it renders, and no more

The story, in plain words. A query asks for commits and, inside each one,
for its `links`, `heads` and `signature`, then for their `links`, `heads` and
`signature`, as deep as the client likes, sometimes several times under
different aliases (`asc: links { cid }`, `deep: links { heads { cid } }`), and
an aggregate over a list (`_count(links: {})`) asks for that list too.

Who acts: the planner of the load (`CommitShape::of`, which merges every
nested selection of a field, whatever its alias, into one shape), the loader
(`CommitsFetcher::below` and `CommitsFetcher::nested_commits`, which read
below a commit exactly what the shape names), and the renderer, which then
reads the loaded rows along each path the selection asks for.

What can happen: a selection names a path (a list of steps such as
`heads`, `heads`, `signature`) that exists in the commit history or not;
two aliases name paths that share a prefix or not.

What must never happen:
- a path the selection asks for, or a level on the way to it, being missing
  from the loaded rows while the history has it (`load_serves_selection`).
  The loader before #4406 stopped two levels below a commit and never
  loaded a nested signature, so `heads { heads { heads } }` lost its third
  level (`two_level_load_loses_a_level`), and the signature of a nested
  commit (`two_level_load_loses_a_nested_signature`);
- the loaded rows holding anything the selection does not ask for
  (`load_within_shape`): no level, and no signature, is read unasked.

The model keeps only paths: a history is the set of paths that exist below a
commit, a selection is the list of paths its aliases ask for, and a load is
the history cut down to the shape. Left out, because every level treats them
alike: the scalar fields of a commit (loaded with its block, which a level
loads anyway), filters and order (applied by the renderer to the loaded
list), and how many commits a list holds (each one is loaded the same way).

Rust anchors:
* `crates/engine/query/src/fetcher/commit_shape.rs`: `CommitShape::of`, `CommitShape::merge`;
* `crates/database/db/src/read/commits/conversion.rs`: `CommitsFetcher::below`,
  `CommitsFetcher::nested_commits`.
-/

namespace CommitShape

-- One step below a commit: into its `links`, into its `heads`, or into its
-- `signature`.
inductive Step
  | links      -- a commit it links to
  | heads      -- a commit before it
  | signature  -- its signature
  deriving DecidableEq

-- A path: the steps from a listed commit down to something below it.
abbrev Path := List Step

-- A history: whether each path exists below a commit.
abbrev History := Path → Bool

-- A selection: the paths its nested selections ask for, one per alias and
-- level; a deeper path also needs every level on the way to it.
abbrev Selection := List Path

-- The shape `CommitShape::of` builds: a path is in it when some asked path
-- goes through it. Merging aliases is the `any`: one shape serves them all.
def shape (sel : Selection) (p : Path) : Bool :=
  sel.any (fun q => p.isPrefixOf q)          -- `p` lies on the way to some asked path

-- The load `below` and `nested_commits` do: a path is loaded when the
-- history has it and the shape names it.
def load (sel : Selection) (h : History) (p : Path) : Bool :=
  shape sel p && h p                          -- read only what is both there and asked

-- The load before #4406: everything up to two levels below a commit, and
-- never a signature below the first level.
def twoLevelLoad (h : History) (p : Path) : Bool :=
  decide (p.length ≤ 2)                       -- cut at two levels
    && (p == [Step.signature] || !p.contains Step.signature)  -- a signature only on the commit itself
    && h p                                    -- and only what the history has

/-! ## Promises -/

-- Promise: every asked path, and every level on the way to it, is loaded
-- exactly when the history has it.
theorem load_serves_selection (sel : Selection) (h : History) (p q : Path)
    (asked : q ∈ sel) (onTheWay : p.isPrefixOf q = true) :
    load sel h p = h p := by
  have : shape sel p = true :=                -- the shape names `p`
    List.any_eq_true.mpr ⟨q, asked, onTheWay⟩ -- because `q` is asked and goes through it
  simp [load, this]                           -- so the load is the history at `p`

-- Promise: nothing is loaded that the selection does not ask for.
theorem load_within_shape (sel : Selection) (h : History) (p : Path)
    (loaded : load sel h p = true) : shape sel p = true := by
  simp only [load, Bool.and_eq_true] at loaded  -- a loaded path is in the shape and the history
  exact loaded.1                                -- keep the shape half

-- Promise: an alias never narrows another; asking more loads at least as
-- much.
theorem load_grows_with_selection (sel more : Selection) (h : History) (p : Path)
    (loaded : load sel h p = true) : load (sel ++ more) h p = true := by
  simp only [load, shape, Bool.and_eq_true, List.any_append, Bool.or_eq_true] at *
  exact ⟨Or.inl loaded.1, loaded.2⟩           -- the first selection still names `p`

-- The bug #4406 fixes: on a history three heads deep, `heads { heads {
-- heads } }` asks for the third level, which the two-level load dropped.
theorem two_level_load_loses_a_level :
    let p : Path := [Step.heads, Step.heads, Step.heads]
    let h : History := fun _ => true          -- every path exists
    load [p] h p = true ∧ twoLevelLoad h p = false := by
  decide                                      -- loaded now, dropped before

-- The other half of #4406: a nested commit's `signature` (`heads {
-- signature }`), which the two-level load never read, is loaded now.
theorem two_level_load_loses_a_nested_signature :
    let p : Path := [Step.heads, Step.signature]
    let h : History := fun _ => true          -- every path exists
    load [p] h p = true ∧ twoLevelLoad h p = false := by
  decide                                      -- loaded now, dropped before

end CommitShape
