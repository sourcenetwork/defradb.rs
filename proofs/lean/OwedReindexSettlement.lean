-- Off-version merges across a lens leave a durable token for the indexes
-- a rebuild maintains. A rebuild may clear only its own token.
-- Rust: crates/database/db/src/merge/merge_handler/stale_version.rs,
-- owe_reindex_off_active_version checks the active definition from cache or storage.
-- Rust: crates/database/db/src/definition/migration/reindex/owed.rs,
-- owed_under and clear_owed_reindex compare the token; failure keeps debt.
-- Rust: crates/database/db/src/owed/requests.rs,
-- Requests::request_reindex occupies one map entry per collection.
namespace OwedReindexSettlement
-- The two lists may hold different kinds of index descriptions.
variable {α β : Type}
-- The decoded active version always has both lists, even if they are empty.
def cachedIndexed (indexes : List α) (fulltext : List β) : Bool :=
  !indexes.isEmpty || !fulltext.isEmpty -- Encrypted indexes use separate machinery.
-- A missing or null list in storage acts like an empty list.
def storedIndexed (indexes : Option (List α)) (fulltext : Option (List β)) : Bool :=
  indexes.any (fun xs => !xs.isEmpty) || fulltext.any (fun xs => !xs.isEmpty) -- Either list counts.
-- Reading the stored lists gives the same decision as decoding the whole version.
theorem stored_matches_cached (indexes : Option (List α)) (fulltext : Option (List β)) :
    storedIndexed indexes fulltext = cachedIndexed (indexes.getD []) (fulltext.getD []) := by
  cases indexes <;> cases fulltext <;> rfl -- Check both missing and present lists independently.
-- Even a single full-text declaration requires a rebuild without any regular index.
theorem fulltext_only (first : β) (rest : List β) :
    cachedIndexed ([] : List α) (first :: rest) = true := by
  rfl -- The second list is nonempty.
-- No managed declarations means no rebuild, even with separate encrypted indexes.
theorem no_managed_indexes : cachedIndexed ([] : List α) ([] : List β) = false := by
  rfl -- Neither list has any entries.
-- Settlement compares the captured token with the durable token.
def settle (owed : Option Nat) (captured : Nat) : Option Nat :=
  if owed = some captured then none else owed -- A mismatching token must remain owed.
-- A newer token survives a stale completion unchanged.
theorem newer_retained (newer captured : Nat) (different : newer ≠ captured) :
    settle (some newer) captured = some newer := by
  simp [settle, different] -- Different tokens force the branch that keeps debt.
-- Completing the current token clears its debt.
theorem current_cleared (token : Nat) : settle (some token) token = none := by
  simp [settle] -- Equal tokens select the branch that clears debt.
-- Recording a unique clash changes failure metadata, not the token.
def failed (owed : Option (Nat × Bool)) : Option (Nat × Bool) :=
  owed.map fun debt => (debt.1, true) -- Keep the token and mark the clash.
-- A failed rebuild preserves its token for retry.
theorem failure_retryable (owed : Option (Nat × Bool)) :
    (failed owed).map Prod.fst = owed.map Prod.fst := by
  cases owed <;> rfl -- No record stays absent; an existing token is unchanged.
-- A unit-valued map is represented by membership at each collection key.
abbrev Requests := String → Option Unit
-- Inserting replaces only the entry for the requested collection.
def request (queued : Requests) (key : String) : Requests :=
  fun collection => if collection = key then some () else queued collection
-- Taking one entry in the drain snapshot removes only that key.
def take (queued : Requests) (key : String) : Requests :=
  fun collection => if collection = key then none else queued collection
-- Repeated requests coalesce into the same single entry.
theorem requests_coalesce (queued : Requests) (key : String) :
    request (request queued key) key = request queued key := by
  funext collection -- Compare the two maps at any collection key.
  by_cases same : collection = key <;> simp [request, same] -- Only this key changes.
-- Taking removes the request, and a new insert makes it available again.
theorem request_rearms (queued : Requests) (key : String) :
    take (request queued key) key key = none ∧
    request (take (request queued key) key) key = request queued key := by
  constructor -- Check removal and reinsertion separately.
  · simp [take] -- The taken key is absent.
  · funext collection -- Compare every key, including unrelated requests.
    by_cases same : collection = key <;> simp [request, take, same] -- The other keys were untouched.
end OwedReindexSettlement
