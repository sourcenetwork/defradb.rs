/-!
# ImmutableCommit: the shared `@immutable` block is one commit

The story, in plain words. A document's plaintext `@immutable` fields are all
written into one block at create. `_commits` shows that block as one row for
each document that owns it, named `_immutable`, with `fields` listing the names
it carries and `delta` holding the whole block's map of name to value.

Who acts: the writer of the block (`immutable_block`), the commit reader
(`CommitsFetcher::block_to_commit_doc` for listed commits,
`CommitsFetcher::nested_commits` for `links` and `heads`), the walk that
lists each block once per document, the `fieldName` filter
(`filter_for_commit`), and the two readers that need the values back: a client
signing an update, and a downsample.

What can happen: the same block is reached several times (it is the head of
every field it carries), from a history listing, a CID lookup or a composite's
link; two documents own the same block; a filter names one of the carried
fields, or excludes one.

What must never happen:
- one block showing as two rows of one document, or as different rows on
  different paths (`history_has_one_row_per_block`, `paths_agree`). The reader
  before #4978 showed one row per field (`per_field_rows_repeat_a_block`);
- a block two documents own showing as one row, so that one of them loses it
  (`two_owners_give_two_rows`);
- `fields` filled on any other commit (`fields_only_on_the_shared_block`);
- a filter naming a carried field missing the block
  (`eq_keeps_the_named_and_the_carried`, and `literal_filter_misses_a_carried_name`
  shows that comparing the name literally would);
- `_neq` or `_nin` keeping a row `_eq` or `_in` keeps, at any depth of
  `_and`, `_or` and `_not` (`negate_is_the_complement`);
- a client that signs an update, or a downsample, losing a value the block
  carries (`client_rebuilds_the_shared_block`, `downsample_reads_every_value`);
- a client signing from a row whose `fields` says something else than its
  map: another list (`client_refuses_fields_that_disagree`), or `null`, which
  no row of the shared block has (`client_refuses_null_fields`). A row whose
  query left `fields` out is taken (`client_accepts_a_row_without_fields`).

The DAG-CBOR encoding of `delta` is taken as a codec that gives back the map
it was given; the map is modelled as the list of its entries, sorted by name
as a `BTreeMap` iterates them.

Rust anchors:
* `crates/database/db/src/read/commits/conversion.rs`: `CommitsFetcher::block_to_commit_doc`,
  `CommitsFetcher::nested_commits`;
* `crates/database/db/src/read/commits/mod.rs`: `CommitsFetcher::fetch_commits_from_heads`,
  `CommitsFetcher::fetch_commit_by_cid`;
* `crates/engine/query/src/runner/commits.rs`: `execute_commits_query`, which
  takes each (CID, docID) of several requested CIDs once;
* `crates/engine/query/src/runner/commits/field_name.rs`: `filter_for_commit`;
* `crates/engine/query/src/runner/commits/filter.rs`: `commit_matches`, which
  applies it to listed and nested commits alike;
* `crates/database/db/src/block/builder/client_update_commits.rs`: `ClientUpdateSnapshot::from_commits_checked`;
* `crates/database/db/src/downsample/parse.rs`: `group_commit_values_by_height`;
* `crates/foundation/defra-core/src/block_delta.rs`: `ImmutableDeltaPayload::encode_fields`,
  `ImmutableDeltaPayload::decode_fields`.
-/

namespace ImmutableCommit

/-! ## 1. Blocks and rows -/

-- A block's content ID, here just a number.
abbrev Cid := Nat

-- The name the shared block is listed and linked under. No field may take it.
def link : String := "_immutable"

-- The kinds of block a commit row can come from.
inductive Block where
  | field (name : String) (value : String)      -- one field's block
  | composite                                    -- a document's `_C` block
  | collection                                   -- a branchable collection's block
  | shared (fields : List (String × String))     -- the `@immutable` block: name and value, by name
  deriving DecidableEq

-- What a row's `delta` holds.
inductive Delta where
  | value (v : String)                           -- one field's value
  | map (fields : List (String × String))        -- the shared block's whole map
  deriving DecidableEq

-- A `_commits` row, cut down to what this model is about.
structure Row where
  cid : Cid                                      -- which block
  fieldName : Option String                      -- `null` for a collection commit
  fields : Option (List String)                  -- the carried names, or `null`
  delta : Option Delta                           -- `null` when the block has no value
  deriving DecidableEq

-- The one row a block is listed as (`block_to_commit_doc`, and each entry of
-- `nested_commits`).
def row (cid : Cid) : Block → Row
  | .field n v => ⟨cid, some n, none, some (.value v)⟩              -- named by its field
  | .composite => ⟨cid, some "_C", none, none⟩                      -- the composite
  | .collection => ⟨cid, none, none, none⟩                          -- no name at all
  | .shared fs => ⟨cid, some link, some (fs.map Prod.fst), some (.map fs)⟩  -- one row for all of them

/-! ## 2. The paths a commit is listed by -/

-- The document a row is listed for, here just a number; `none` is the `null`
-- `docID` of a collection commit.
abbrev Doc := Option Nat

-- What a listing takes once: a block, for one document.
abbrev Key := Doc × Cid

-- The walk of a history: take each (document, CID) once, skipping the ones
-- already taken (the `visited` set of `fetch_commits_from_heads`).
def walk (seen : List Key) : List Key → List Key
  | [] => []                                                        -- nothing left
  | k :: rest => if k ∈ seen then walk seen rest else k :: walk (k :: seen) rest

-- A history listing: the walk over everything reached, each row beside the
-- document it is listed for.
def history (store : Cid → Block) (reached : List Key) : List (Doc × Row) :=
  (walk [] reached).map fun k => (k.1, row k.2 (store k.2))

-- `_commits(cid: c)`: the row of that block, once for each document that owns
-- it (`fetch_commit_by_cid`).
def byCid (store : Cid → Block) (owners : List Doc) (c : Cid) : List (Doc × Row) :=
  owners.map fun d => (d, row c (store c))

-- A commit's `links` or `heads`: the row of each block it names, for the
-- document of the commit they hang under.
def nested (store : Cid → Block) (d : Doc) (edges : List Cid) : List (Doc × Row) :=
  edges.map fun c => (d, row c (store c))

-- Promise: the walk takes a key once when it is reached and not yet taken,
-- however many times it is reached, and otherwise not at all.
theorem walk_count (k : Key) (reached : List Key) : ∀ seen : List Key,
    (walk seen reached).count k = if k ∈ reached ∧ k ∉ seen then 1 else 0 := by
  induction reached with
  | nil => intro seen; simp [walk]                                  -- nothing reached
  | cons j rest ih =>
    intro seen
    by_cases hj : j ∈ seen                                          -- already taken?
    · rw [walk, if_pos hj, ih]                                      -- skipped
      by_cases hk : k = j
      · subst hk; simp [hj]                                         -- it was seen, so zero
      · simp [hk]                                                   -- another key changes nothing
    · rw [walk, if_neg hj, List.count_cons, ih]                     -- taken now
      by_cases hk : k = j
      · subst hk; simp [hj]                                         -- taken here, never again
      · have hjk : j ≠ k := fun h => hk h.symm
        simp [hk, hjk]                                              -- `j` does not count for `k`

-- Promise: in a history, a block reached for a document has exactly one row
-- for it, whatever number of heads or walks lead to it.
theorem history_has_one_row_per_block (store : Cid → Block) (reached : List Key)
    (d : Doc) (c : Cid) (h : (d, c) ∈ reached) :
    (history store reached).filter (fun e => e.1 == d && e.2.cid == c)
      = [(d, row c (store c))] := by
  have carried : ∀ b, (row b (store b)).cid = b := by             -- a row carries its block's CID
    intro b; cases store b <;> rfl
  have one : (walk [] reached).count (d, c) = 1 := by             -- the walk took it once
    rw [walk_count]; simp [h]
  have same : ((fun e : Doc × Row => e.1 == d && e.2.cid == c)
      ∘ fun k : Key => (k.1, row k.2 (store k.2))) = (· == (d, c)) := by
    funext k
    show (k.1 == d && (row k.2 (store k.2)).cid == c) = (k == (d, c))
    rw [carried]                                                   -- both halves of the key
    rfl
  unfold history
  rw [List.filter_map, same, List.filter_beq, one]
  rfl

-- Promise: a history, a CID lookup and a link show the same single row for a
-- document.
theorem paths_agree (store : Cid → Block) (reached : List Key) (d : Doc) (c : Cid)
    (h : (d, c) ∈ reached) :
    (history store reached).filter (fun e => e.1 == d && e.2.cid == c)
        = byCid store [d] c ∧
      nested store d [c] = byCid store [d] c := by
  exact ⟨history_has_one_row_per_block store reached d c h, rfl⟩

-- Promise: a block two documents own is two rows, one for each, in a history
-- as in a CID lookup.
theorem two_owners_give_two_rows (store : Cid → Block) (d e : Doc) (c : Cid)
    (h : d ≠ e) :
    history store [(d, c), (e, c)] = byCid store [d, e] c ∧
      (byCid store [d, e] c).length = 2 := by
  have other : e ≠ d := fun same => h same.symm                    -- not the key already taken
  simp [history, byCid, walk, other]

-- The reader before #4978: one row per field the shared block carries.
def perFieldRows (cid : Cid) : Block → List Row
  | .shared fs => fs.map fun f => ⟨cid, some f.1, none, some (.value f.2)⟩
  | b => [row cid b]

-- The bug: a block carrying two fields was two rows of its one document in a
-- history, and one under a composite's `links`.
theorem per_field_rows_repeat_a_block :
    (perFieldRows 1 (.shared [("plot", "p"), ("title", "t")])).length = 2 ∧
      (byCid (fun _ => .shared [("plot", "p"), ("title", "t")]) [some 1] 1).length = 1 := by
  decide

/-! ## 3. `fields` -/

-- Promise: `fields` is set on the shared block's row and on no other.
theorem fields_only_on_the_shared_block (c : Cid) (b : Block) :
    (row c b).fields.isSome = true ↔ ∃ fs, b = .shared fs := by
  cases b <;> simp [row]

-- Promise: it lists exactly the carried names, in the map's order.
theorem fields_are_the_carried_names (c : Cid) (fs : List (String × String)) :
    (row c (.shared fs)).fields = some (fs.map Prod.fst) := rfl

/-! ## 4. The `fieldName` filter -/

-- An operand of the filter; `none` is `null`.
abbrev Name := Option String

-- The filter: the four operators on `fieldName`, and the logical ones.
inductive Filter where
  | eq (n : Name)                  -- `_eq`
  | neq (n : Name)                 -- `_neq`
  | isIn (ns : List Name)          -- `_in`
  | notIn (ns : List Name)         -- `_nin`
  | and (a b : Filter)             -- `_and`
  | or (a b : Filter)              -- `_or`
  | not (a : Filter)               -- `_not`

-- Does the row carry the named field? Only the shared block's row carries any.
def covers (r : Row) : Name → Bool
  | some s => (r.fields.getD []).contains s
  | none => false

-- The renaming: a carried name stands for the row's own name.
def rename (r : Row) (n : Name) : Name := if covers r n then some link else n

-- The plain filter evaluator, which compares names literally.
def literal : Filter → Row → Bool
  | .eq n, r => r.fieldName == n
  | .neq n, r => !(r.fieldName == n)
  | .isIn ns, r => ns.contains r.fieldName
  | .notIn ns, r => !(ns.contains r.fieldName)
  | .and a b, r => literal a r && literal b r
  | .or a b, r => literal a r || literal b r
  | .not a, r => !(literal a r)

-- `filter_for_commit`: the filter as it applies to one row.
def renamed (r : Row) : Filter → Filter
  | .eq n => .eq (rename r n)
  | .neq n => .neq (rename r n)
  | .isIn ns => .isIn (ns.map (rename r))
  | .notIn ns => .notIn (ns.map (rename r))
  | .and a b => .and (renamed r a) (renamed r b)
  | .or a b => .or (renamed r a) (renamed r b)
  | .not a => .not (renamed r a)

-- What a query keeps: the renamed filter, evaluated literally.
def keeps (f : Filter) (r : Row) : Bool := literal (renamed r f) r

-- Promise: `_eq` keeps a row exactly when the row is named so or carries the
-- name.
theorem eq_keeps_the_named_and_the_carried (c : Cid) (b : Block) (n : Name) :
    keeps (.eq n) (row c b) = true ↔
      (row c b).fieldName = n ∨ covers (row c b) n = true := by
  unfold keeps renamed literal rename
  by_cases h : covers (row c b) n = true
  · have own : (row c b).fieldName = some link := by           -- only the shared row carries names
      cases b <;> cases n <;> first | rfl | simp [covers, row] at h
    simp [h, own]                                              -- carried: kept by both sides
  · simp [h]                                                   -- not carried: the name itself

-- Promise: `_in` keeps a row exactly when `_eq` keeps it for a listed name.
theorem in_is_any_eq (ns : List Name) (r : Row) :
    keeps (.isIn ns) r = ns.any (fun n => keeps (.eq n) r) := by
  unfold keeps renamed literal
  induction ns with
  | nil => rfl                                                 -- nothing listed, nothing kept
  | cons n rest ih =>
    simp only [List.map_cons, List.contains_cons, List.any_cons]
    rw [ih]                                                    -- the first name, or the rest

-- Promise: `_neq` keeps exactly the rows `_eq` drops.
theorem neq_is_the_complement_of_eq (n : Name) (r : Row) :
    keeps (.neq n) r = !(keeps (.eq n) r) := rfl

-- Promise: `_nin` keeps exactly the rows `_in` drops.
theorem nin_is_the_complement_of_in (ns : List Name) (r : Row) :
    keeps (.notIn ns) r = !(keeps (.isIn ns) r) := rfl

-- The opposite filter: every operator swapped for its opposite.
def negate : Filter → Filter
  | .eq n => .neq n
  | .neq n => .eq n
  | .isIn ns => .notIn ns
  | .notIn ns => .isIn ns
  | .and a b => .or (negate a) (negate b)
  | .or a b => .and (negate a) (negate b)
  | .not a => a

-- Promise: the opposite filter keeps exactly the other rows, however deeply
-- the operators are nested.
theorem negate_is_the_complement (f : Filter) (r : Row) :
    keeps (negate f) r = !(keeps f r) := by
  unfold keeps
  induction f with
  | eq n => rfl
  | neq n => simp [negate, renamed, literal]
  | isIn ns => rfl
  | notIn ns => simp [negate, renamed, literal]
  | and a b iha ihb => simp [negate, renamed, literal, iha, ihb]
  | or a b iha ihb => simp [negate, renamed, literal, iha, ihb]
  | not a _ => simp [negate, renamed, literal]

-- The bug a literal comparison would be: `_eq: "title"` drops the block that
-- carries `title`.
theorem literal_filter_misses_a_carried_name :
    let r := row 1 (.shared [("plot", "p"), ("title", "t")])
    literal (.eq (some "title")) r = false ∧ keeps (.eq (some "title")) r = true := by
  decide

/-! ## 5. Readers that need the values back -/

-- The `fields` entry of a row the client was handed: a query may leave it
-- out, and one that asks for it gets `null` or a list.
inductive Entry where
  | absent                          -- the row has no `fields` key
  | null                            -- the key is there, holding `null`
  | listed (names : List String)    -- the key holds a list of names

-- What a query that asks for `fields` hands the client for a row.
def asked (r : Row) : Entry :=
  match r.fields with
  | some ns => .listed ns           -- the shared block's row
  | none => .null                   -- every other row

-- `from_commits_checked`: rebuild the shared block from its row. The row's
-- `fields` entry, when it has one, must list the map's names.
def rebuild (r : Row) (entry : Entry) : Option Block :=
  match r.fieldName, r.delta with
  | some "_immutable", some (.map fs) =>
      match entry with
      | .absent => some (.shared fs)                                    -- nothing to check
      | .null => none                                                   -- not a list: refused
      | .listed ns => if ns = fs.map Prod.fst then some (.shared fs) else none
  | _, _ => none                                                        -- not the shared row

-- Promise: the block's own row, read with `fields`, rebuilds the block.
theorem client_rebuilds_the_shared_block (c : Cid) (fs : List (String × String)) :
    rebuild (row c (.shared fs)) (asked (row c (.shared fs))) = some (.shared fs) := by
  simp [rebuild, asked, row, link]

-- Promise: so does the same row read without `fields`.
theorem client_accepts_a_row_without_fields (c : Cid) (fs : List (String × String)) :
    rebuild (row c (.shared fs)) .absent = some (.shared fs) := by
  simp [rebuild, row, link]

-- Promise: a row whose `fields` is `null` is refused.
theorem client_refuses_null_fields (c : Cid) (fs : List (String × String)) :
    rebuild (row c (.shared fs)) .null = none := by
  simp [rebuild, row, link]

-- Promise: a row whose `fields` disagrees with its map is refused.
theorem client_refuses_fields_that_disagree (c : Cid) (fs : List (String × String))
    (names : List String) (h : names ≠ fs.map Prod.fst) :
    rebuild (row c (.shared fs)) (.listed names) = none := by
  simp [rebuild, row, link, h]

-- The name and value pairs a downsample reads from a row.
def values (r : Row) : List (String × String) :=
  match r.fieldName, r.delta with
  | _, some (.map fs) => fs                  -- the shared block: every entry
  | some n, some (.value v) => [(n, v)]      -- one field's block
  | _, _ => []                               -- nothing to read

-- Promise: reading the one row gives every value the per-field rows gave.
theorem downsample_reads_every_value (c : Cid) (fs : List (String × String)) :
    values (row c (.shared fs)) = (perFieldRows c (.shared fs)).flatMap values := by
  have old : (perFieldRows c (.shared fs)).flatMap values = fs := by
    unfold perFieldRows
    induction fs with
    | nil => rfl
    | cons f rest ih => simp [values, ih]
  rw [old]
  rfl

end ImmutableCommit
