-- Two teammates can share a category. A plain count includes both people,
-- but a count by category includes their category just once. Skipping one
-- teammate before counting still leaves the other in that category.
-- Rust: crates/engine/query/src/plan/aggregate/count.rs resolve, count
-- Rust: crates/engine/query/src/plan/groupby/rendering.rs compute_inline_aggregate
namespace GroupHostCount -- Reason about one host, regardless of its nesting depth.

abbrev Key := List (Option Nat) -- A tuple of field values; none also represents a missing value.

def distinct : List Key → Nat -- Count each tuple only at its last occurrence.
  | [] => 0 -- No selected members means no subgroups.
  | k :: ks => if k ∈ ks then distinct ks else distinct ks + 1 -- Only a new key adds a group.

def answer (grouped : Bool) (rows : List Key) : Nat := -- A sibling count reads the same rows.
  if grouped then distinct rows else rows.length -- Only a grouped target compares keys.

-- An extra matching member raises only the plain count, even for a null key.
theorem duplicate (k : Key) (rows : List Key) (h : k ∈ rows) : -- The key already occurs in the host.
    answer true (k :: rows) = answer true rows ∧ -- Distinct keys stay the same.
    answer false (k :: rows) = answer false rows + 1 := by -- The document count grows by one.
  simp [answer, distinct, h] -- Reduce each counter's step independently.

-- A key seen in another host but absent here must still count here.
theorem fresh (k : Key) (rows : List Key) (h : k ∉ rows) : -- Only this host's keys matter.
    answer true (k :: rows) = answer true rows + 1 := by -- This tuple adds one subgroup.
  simp [answer, distinct, h] -- Apply the new-key branch.

def page (rows : List Key) (keep : Key → Bool) (skip size : Nat) : Nat := -- Use a finite member window.
  distinct (((rows.filter keep).drop skip).take size) -- Selection precedes duplicate removal.

-- Skipping one of two matching copies must leave the other available.
theorem window (k : Key) (keep : Key → Bool) (h : keep k = true) : -- Both copies pass the filter.
    page [k, k] keep 1 1 = 1 := by -- Grouping first would incorrectly give zero.
  simp [page, distinct, h] -- Drop the first member and count the surviving tuple.
end GroupHostCount -- End of the host-local laws.
