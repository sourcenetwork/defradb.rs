/-!
The runner places each matching commit into the bucket for its selected fields.
With no fields every key is the same. The first commit opens a bucket and all
later commits must join it, even if their values repeat. No input opens none.
This models `QueryRunner::execute_commits_query` in crates/engine/query/src/runner/commits.rs
and `generate_commit_group_key` in its commits/grouping.rs, before row pagination.
-/
namespace CommitGrouping -- Keep the model's names local.

-- A row lists its field values; a key reads only the requested positions.
abbrev Row := List Nat -- The actual values need only support equality.
def key (fields : List Nat) (row : Row) := fields.map (fun i => row[i]?) -- Missing fields are optional.

-- A bucket keeps a representative and its members in arrival order.
abbrev Bucket := Row × List Row -- The representative is the first commit.

-- Look up a key and append to its bucket, creating it only on the first hit.
def put (fields : List Nat) (row : Row) : List Bucket → List Bucket
  | [] => [(row, [row])] -- The first row is also a member.
  | (rep, docs) :: tail => -- Check the next bucket's representative.
    if key fields row = key fields rep then (rep, docs ++ [row]) :: tail -- Same key: keep both.
    else (rep, docs) :: put fields row tail -- Otherwise keep looking.

-- Absence means one work item without members per commit; presence uses the buckets.
def work (fields : Option (List Nat)) (rows : List Row) : List (Option (List Row)) :=
  match fields with -- Literal null and omission both arrive as none.
  | none => rows.map (fun _ => none) -- No GROUP for plain rows.
  | some fs => (rows.foldl (fun bs r => put fs r bs) []).map (fun b => some b.2) -- Keep each bucket.

-- Every additional row joins the existing empty-key bucket, in order and without loss.
theorem append_all (rep : Row) (rest docs : List Row) :
    rest.foldl (fun bs r => put [] r bs) [(rep, docs)] = [(rep, docs ++ rest)] := by -- The first row still represents the bucket.
  induction rest generalizing docs with -- Allow the member list to grow as we go.
  | nil => simp -- No more commits, so the bucket stays put.
  | cons r rs ih => -- Consume the next row, then apply the promise to the rest.
    simp [put, key, ih, List.append_assoc] -- Both projections are empty, so the keys match.

-- All matching commits form exactly one group when at least one exists.
theorem one_group (first : Row) (rest : List Row) :
    work (some []) (first :: rest) = [some (first :: rest)] := by -- The member list includes the first row.
  simp [work, put, append_all] -- Start the bucket, then append every remaining row.

-- A targetless COUNT counts members, or one for an ungrouped row.
def count (members : Option (List Row)) := (members.map List.length).getD 1 -- Rust's count fallback.

-- A COUNT-only selection returns a single total rather than one per commit.
theorem one_count (first : Row) (rest : List Row) :
    (work (some []) (first :: rest)).map count = [rest.length + 1] := by -- There is just one output number.
  rw [one_group] -- Use the complete member list.
  rfl -- Its length includes the first row.

-- Even explicit empty keys never create a bucket without a commit.
theorem no_matches : work (some []) [] = [] := rfl -- Nothing was inserted.

-- Dropping an empty key list would lose GROUP and count rows individually.
theorem dropped_keys (a b : Row) :
    work none [a, b] ≠ work (some []) [a, b] ∧ -- The ordinary items have no member lists.
    (work none [a, b]).map count ≠ [2] := by -- Neither item represents both commits.
  simp [work, put, key, count] -- Two ungrouped items are not one bucket.

end CommitGrouping -- End of the runner model.
