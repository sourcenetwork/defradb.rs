-- The story, in plain words.
--
-- A node remembers queries by the exact text of the request. What it remembers
-- lives in a cache with a budget in bytes: every remembered thing has a size,
-- the cache keeps them oldest first, and when a new one does not fit it throws
-- the oldest away until it does.
--
-- Who acts: a request that stores something under a key, and a request that
-- looks a key up and then decides whether what it found is its own.
-- What can happen: the cache is full, a key is stored twice, a thing is too big
-- for the whole budget, and a request finds something that was remembered for
-- another collection, other limits, another way of reading, or without the
-- filter check the request needs.
-- What must never happen: the cache holds more bytes than its budget, a lookup
-- returns something that was never stored under that key, or a request uses a
-- remembered query that is not the one it would build for itself.
--
-- crates/building-blocks/inputs/src/cache.rs Cache::insert stores (its search
-- for room is Cache::reserve) and Cache::get looks up.
-- crates/engine/query/src/sagax_bridge/remembered.rs RememberedQuery::serves is
-- the decision. The threads, and the order they act in, are in
-- proofs/tla/ByteBoundedCache.tla and proofs/tla/RememberedQuery.tla; this file
-- is about the list and the decision themselves.

-- Everything here lives under one name so it cannot clash with other proofs.
namespace RememberedQueryCache

-- One remembered thing: the key it is stored under, its size in bytes, and
-- what it holds (a number stands for the contents).
structure Entry where
  -- The key: the text of the request, as a number.
  key : Nat
  -- The bytes charged for it.
  bytes : Nat
  -- What is remembered.
  value : Nat

-- The bytes a list of remembered things takes: the sum of their sizes.
def total : List Entry → Nat
  -- An empty list takes nothing.
  | [] => 0
  -- Otherwise the first one's bytes plus the rest's.
  | e :: rest => e.bytes + total rest

-- The bytes of two lists put together are the bytes of each added up.
theorem total_append (a b : List Entry) : total (a ++ b) = total a + total b := by
  -- Go through the first list one thing at a time.
  induction a with
  -- Nothing in front: both sides are the second list's bytes.
  | nil => simp [total]
  -- One more in front: its bytes are added on both sides.
  | cons e rest ih => simp [total, ih, Nat.add_assoc]

-- Making room: throw the oldest away (the list is oldest first) until `need`
-- more bytes fit in the budget.
def makeRoom (budget need : Nat) : List Entry → List Entry
  -- Nothing left to throw away.
  | [] => []
  -- If everything plus the new bytes fits, stop; otherwise drop the oldest
  -- and try again with the rest.
  | e :: rest =>
    if total (e :: rest) + need ≤ budget then e :: rest else makeRoom budget need rest

-- After making room, the new bytes fit: what is left plus `need` is within the
-- budget, as long as `need` alone is.
theorem makeRoom_fits (budget need : Nat) (h : need ≤ budget) (c : List Entry) :
    total (makeRoom budget need c) + need ≤ budget := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing left: only the new bytes count, and they fit by assumption.
  | nil => simpa [makeRoom, total] using h
  | cons e rest ih =>
    -- Either everything already fits, or the oldest is dropped.
    by_cases hfit : total (e :: rest) + need ≤ budget
    -- It fits: that is exactly what was asked.
    · simp [makeRoom, hfit]
    -- The oldest is dropped: the rest is handled the same way.
    · simpa [makeRoom, hfit] using ih

-- Making room invents nothing: whatever is left was there before.
theorem makeRoom_keeps_only (budget need : Nat) (c : List Entry) (x : Entry) :
    x ∈ makeRoom budget need c → x ∈ c := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing left: nothing can be in it.
  | nil => simp [makeRoom]
  | cons e rest ih =>
    -- Either everything already fits, or the oldest is dropped.
    by_cases hfit : total (e :: rest) + need ≤ budget
    -- It fits: the list is unchanged.
    · simp [makeRoom, hfit]
    -- The oldest is dropped: what is left comes from the rest.
    · intro hx
      -- So `x` is in what making room leaves of the rest.
      have inner : x ∈ makeRoom budget need rest := by simpa [makeRoom, hfit] using hx
      -- And then it was in the rest, hence in the whole list.
      exact List.mem_cons_of_mem e (ih inner)

-- Forgetting a key: take out whatever is stored under it.
def forget (k : Nat) : List Entry → List Entry
  -- Nothing to take out.
  | [] => []
  -- Drop the thing when its key is `k`, keep it otherwise.
  | e :: rest => if e.key = k then forget k rest else e :: forget k rest

-- Forgetting a key never adds bytes.
theorem forget_total_le (k : Nat) (c : List Entry) : total (forget k c) ≤ total c := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing there: nothing on either side.
  | nil => simp [forget, total]
  | cons e rest ih =>
    -- The first thing is either under `k` or not.
    by_cases hk : e.key = k
    -- Under `k`: it is dropped, so its bytes are gone.
    · simp [forget, hk, total]
      omega
    -- Not under `k`: it stays on both sides.
    · simp [forget, hk, total]
      omega

-- After forgetting a key, nothing is stored under it.
theorem forget_removes (k : Nat) (c : List Entry) (x : Entry) :
    x ∈ forget k c → x.key ≠ k := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing there: nothing can be in it.
  | nil => simp [forget]
  | cons e rest ih =>
    -- The first thing is either under `k` or not.
    by_cases hk : e.key = k
    -- Under `k`: it is dropped, and the rest is handled the same way.
    · simpa [forget, hk] using ih
    -- Not under `k`: `x` is that first thing, or it is in the rest.
    · intro hx
      -- Split the two places `x` can be.
      have place : x = e ∨ x ∈ forget k rest := by simpa [forget, hk] using hx
      cases place with
      -- It is the first thing, whose key is not `k`.
      | inl same => rw [same]; exact hk
      -- It is in the rest, which is handled the same way.
      | inr inner => exact ih inner

-- Forgetting a key invents nothing: whatever is left was there before.
theorem forget_keeps_only (k : Nat) (c : List Entry) (x : Entry) :
    x ∈ forget k c → x ∈ c := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing there: nothing can be in it.
  | nil => simp [forget]
  | cons e rest ih =>
    -- The first thing is either under `k` or not.
    by_cases hk : e.key = k
    -- Under `k`: it is dropped; what is left comes from the rest.
    · intro hx
      -- So `x` is in what forgetting leaves of the rest.
      have inner : x ∈ forget k rest := by simpa [forget, hk] using hx
      -- And then it was in the rest, hence in the whole list.
      exact List.mem_cons_of_mem e (ih inner)
    -- Not under `k`: `x` is that first thing, or it is in the rest.
    · intro hx
      -- Split the two places `x` can be.
      have place : x = e ∨ x ∈ forget k rest := by simpa [forget, hk] using hx
      cases place with
      -- It is the first thing, which is in the list.
      | inl same => rw [same]; exact List.mem_cons_self e rest
      -- It is in the rest, which is handled the same way.
      | inr inner => exact List.mem_cons_of_mem e (ih inner)

-- Storing: a thing bigger than the whole budget is not stored at all.
-- Otherwise room is made for it, whatever was under its key is forgotten, and
-- it goes at the end, as the newest.
def store (budget : Nat) (e : Entry) (c : List Entry) : List Entry :=
  if e.bytes ≤ budget then forget e.key (makeRoom budget e.bytes c) ++ [e] else c

-- Promise: storing never takes the cache over its budget.
theorem store_within (budget : Nat) (e : Entry) (c : List Entry) (hc : total c ≤ budget) :
    total (store budget e c) ≤ budget := by
  -- The thing either fits in the budget on its own or it does not.
  by_cases hfit : e.bytes ≤ budget
  -- It fits. After making room, what is left plus its bytes is within budget.
  · have room := makeRoom_fits budget e.bytes hfit c
    -- Forgetting its key afterwards only lowers the bytes.
    have less := forget_total_le e.key (makeRoom budget e.bytes c)
    -- The stored list is what is left, then the new thing.
    simp [store, hfit, total_append, total]
    -- So its bytes are at most the bytes after making room plus the new bytes.
    omega
  -- It does not fit: the cache is unchanged, and it was within budget.
  · simpa [store, hfit] using hc

-- Promise: a thing bigger than the whole budget changes nothing.
theorem too_big_changes_nothing (budget : Nat) (e : Entry) (c : List Entry)
    (h : budget < e.bytes) : store budget e c = c := by
  -- "Bigger than the budget" means "does not fit".
  have hfit : ¬ e.bytes ≤ budget := by omega
  -- So storing takes the branch that leaves the cache alone.
  simp [store, hfit]

-- Promise: storing invents nothing. Whatever is in the cache afterwards is the
-- new thing or was there before.
theorem store_keeps_only (budget : Nat) (e : Entry) (c : List Entry) (x : Entry) :
    x ∈ store budget e c → x = e ∨ x ∈ c := by
  -- The thing either fits in the budget on its own or it does not.
  by_cases hfit : e.bytes ≤ budget
  · intro hx
    -- `x` is in what was kept, or it is the new thing at the end.
    have place : x ∈ forget e.key (makeRoom budget e.bytes c) ∨ x = e := by
      simpa [store, hfit] using hx
    cases place with
    -- Kept: it survived forgetting, so it survived making room, so it was there.
    | inl kept =>
      exact Or.inr (makeRoom_keeps_only budget e.bytes c x
        (forget_keeps_only e.key (makeRoom budget e.bytes c) x kept))
    -- It is the new thing.
    | inr same => exact Or.inl same
  -- It does not fit: the cache is unchanged.
  · intro hx
    -- So `x` was there before.
    exact Or.inr (by simpa [store, hfit] using hx)

-- Looking up: the first thing stored under the key, if any.
def find (k : Nat) : List Entry → Option Entry
  -- Nothing stored: nothing found.
  | [] => none
  -- Found when the key matches, otherwise keep looking.
  | e :: rest => if e.key = k then some e else find k rest

-- Promise: a lookup returns only a thing stored under the key asked for.
theorem find_key (k : Nat) (c : List Entry) (e : Entry) : find k c = some e → e.key = k := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing stored: nothing is found, so there is nothing to show.
  | nil => simp [find]
  | cons d rest ih =>
    intro h
    -- The first thing is either under `k` or not.
    by_cases hd : d.key = k
    -- Under `k`: it is the one found.
    · simp [find, hd] at h
      -- So the found thing is that first thing, whose key is `k`.
      rw [← h]
      exact hd
    -- Not under `k`: the lookup went on into the rest.
    · simp [find, hd] at h
      exact ih h

-- Promise: a lookup returns only a thing that is in the cache.
theorem find_mem (k : Nat) (c : List Entry) (e : Entry) : find k c = some e → e ∈ c := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing stored: nothing is found, so there is nothing to show.
  | nil => simp [find]
  | cons d rest ih =>
    intro h
    -- The first thing is either under `k` or not.
    by_cases hd : d.key = k
    -- Under `k`: it is the one found, and it is in the list.
    · simp [find, hd] at h
      rw [← h]
      exact List.mem_cons_self d rest
    -- Not under `k`: the lookup went on into the rest.
    · simp [find, hd] at h
      exact List.mem_cons_of_mem d (ih h)

-- With a key forgotten and a thing under that key put at the end, a lookup of
-- the key finds exactly that thing.
theorem find_after_forget (k : Nat) (c : List Entry) (e : Entry) (h : e.key = k) :
    find k (forget k c ++ [e]) = some e := by
  -- Go through the list one thing at a time.
  induction c with
  -- Nothing before it: the new thing is first, and its key matches.
  | nil => simp [forget, find, h]
  | cons d rest ih =>
    -- The first thing is either under `k` or not.
    by_cases hd : d.key = k
    -- Under `k`: it was forgotten, so the rest decides.
    · simpa [forget, hd] using ih
    -- Not under `k`: the lookup passes over it, so the rest decides.
    · simpa [forget, hd, find] using ih

-- Promise: what was just stored is what a lookup of its key returns.
theorem store_then_find (budget : Nat) (e : Entry) (c : List Entry) (hfit : e.bytes ≤ budget) :
    find e.key (store budget e c) = some e := by
  -- The thing fits, so it was stored at the end with its key forgotten before.
  simpa [store, hfit] using find_after_forget e.key (makeRoom budget e.bytes c) e rfl

-- What a request sees: the collection as its transaction sees it, the limits
-- of its node, whether its reads may use indexes, and whether its filters
-- must be checked against the schema. Numbers stand for the first two.
structure Sees where
  -- The collection the request sees.
  collection : Nat
  -- The limits the request runs under.
  limits : Nat
  -- Whether the request's reads may use indexes.
  indexes : Bool
  -- Whether the request's filters must be checked.
  checksFilters : Bool

-- A remembered query: what it was built for and whether its filters were
-- checked when it was remembered.
structure Remembered where
  -- The collection it was built for.
  collection : Nat
  -- The limits it was built under.
  limits : Nat
  -- Whether it reads an index.
  indexes : Bool
  -- Whether its filters were checked.
  filtersChecked : Bool

-- The decision: whether a remembered query is the one the request would build
-- for itself. Same collection, same limits, same way of reading, and its
-- filters were checked when the request's must be.
def serves (r : Remembered) (v : Sees) : Bool :=
  r.collection == v.collection && r.limits == v.limits && r.indexes == v.indexes
    && (r.filtersChecked || !v.checksFilters)

-- What a request remembers after doing the work itself: exactly what it saw.
def remember (v : Sees) : Remembered :=
  -- Its collection, its limits, its way of reading, and whether it checked.
  ⟨v.collection, v.limits, v.indexes, v.checksFilters⟩

-- Promise: a remembered query that serves a request was built for that
-- request's collection, limits and way of reading, and if the request's
-- filters must be checked, the remembered query's were.
theorem serves_sound (r : Remembered) (v : Sees) (h : serves r v = true) :
    r.collection = v.collection ∧ r.limits = v.limits ∧ r.indexes = v.indexes
      ∧ (v.checksFilters = true → r.filtersChecked = true) := by
  -- Open the decision up into its four parts.
  simp only [serves, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.not_eq_true'] at h
  -- Name the four parts.
  obtain ⟨⟨⟨hc, hl⟩, hi⟩, hf⟩ := h
  -- The first three are what was asked; the fourth needs one more step.
  refine ⟨hc, hl, hi, ?_⟩
  -- Suppose the request's filters must be checked.
  intro hv
  -- The fourth part says: checked, or the request needs no check.
  cases hf with
  -- Checked: done.
  | inl checked => exact checked
  -- "Needs no check" contradicts what was supposed.
  | inr unneeded => rw [hv] at unneeded; exact absurd unneeded (by decide)

-- Promise: what a request remembers serves a request that sees the same.
theorem remember_serves (v : Sees) : serves (remember v) v = true := by
  -- Whether the filters must be checked is either yes or no; both work out.
  cases hv : v.checksFilters <;> simp [serves, remember, hv]

end RememberedQueryCache
