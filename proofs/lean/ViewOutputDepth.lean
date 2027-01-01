import ViewBlockEncoding

/-
# ViewOutputDepth: every view item a node may write is one every node can read

The story, in plain words. A view item holds an output document: a map, whose values may be
arrays and maps, whose values may be arrays and maps again. How many containers lie inside
each other is the document's depth; the document's own map counts as one.

Who acts: a node that writes view items, and any node that reads them back, itself included.
Writing has no limit. Reading does: the DAG-CBOR decoder (`serde_ipld_dagcbor` 0.7 over
`cbor4ii`) has a budget of 256 steps, so that hostile bytes cannot exhaust its stack. It
spends two steps to enter an array or a map (one to look at a value of any kind, one to open
the container) and gives them back when it leaves. A plain value costs one step.

What must never happen: a node writes an item that no node can read. So an output document
has a greatest depth, 126, checked both when a document is made from JSON and when one is
read from bytes. Why 126: the item's own map costs 2 steps, 126 containers cost 252, and the
value in the innermost one costs 1. That is 255, within 256. One container more is 257.

The proofs here:
- a value's steps are at most twice its depth and one more (`steps_le`);
- an item whose output is within the limit is within the budget (`within_limit_fits`), so its
  bytes read back as the item and a receiver accepts them (`within_limit_is_accepted`);
- RED: an output one container past the limit can be over the budget
  (`red_one_deeper_does_not_fit`), and so can every limit above 126 let one through
  (`red_no_higher_limit`), 128 included (`red_limit_of_128`).

Rust this stands for:
- `crates/foundation/defra-core/src/view_block/output.rs` `MAX_OUTPUT_DEPTH` (`maxDepth`),
  `check_output_depth`, `OutputDocument::from_json` and `OutputDocument::from_entries`, which
  refuse a deeper document, so no `OutputDocument` holds one;
- `crates/foundation/defra-core/src/view_block/item.rs` `ViewItem::decode`, through the
  decoder whose steps `steps` counts. The count is checked against the real decoder by that
  crate's tests, which read back a document at the limit and fail to read one past it.
-/
namespace ViewOutputDepth

open ViewBytes ViewCid ViewBlockEncoding

-- The decoder's budget: 256 steps (`cbor4ii`'s `SliceReader`).
def budget : Nat := 256

-- The greatest depth of an output document (`MAX_OUTPUT_DEPTH`).
def maxDepth : Nat := 126

mutual
-- How many containers lie inside each other in a value, itself included.
def depth : Cbor → Nat
  -- An array: itself, and its deepest item.
  | .array items => 1 + depthAll items
  -- A map: itself, and its deepest value.
  | .map es => 1 + depthEntries es
  -- Anything else is no container.
  | _ => 0
-- The deepest value of a list.
def depthAll : List Cbor → Nat
  -- None: no depth.
  | [] => 0
  -- The deeper of the first and the rest.
  | v :: rest => max (depth v) (depthAll rest)
-- The deepest value of a map's entries.
def depthEntries : List (Text × Cbor) → Nat
  -- None: no depth.
  | [] => 0
  -- The deeper of the first value and the rest.
  | (_, v) :: rest => max (depth v) (depthEntries rest)
end

mutual
-- The most steps the decoder has taken at once while it reads a value.
def steps : Cbor → Nat
  -- An array: one to look, one to open, then its costliest item.
  | .array items => 2 + stepsAll items
  -- A map: the same. A key costs no more than the value after it.
  | .map es => 2 + stepsEntries es
  -- Anything else: one to look.
  | _ => 1
-- The costliest value of a list: steps are given back between items.
def stepsAll : List Cbor → Nat
  -- None: no step.
  | [] => 0
  -- The costlier of the first and the rest.
  | v :: rest => max (steps v) (stepsAll rest)
-- The costliest value of a map's entries.
def stepsEntries : List (Text × Cbor) → Nat
  -- None: no step.
  | [] => 0
  -- The costlier of the first value and the rest.
  | (_, v) :: rest => max (steps v) (stepsEntries rest)
end

mutual
-- A value takes at most two steps for each container around its innermost value, and one more.
theorem steps_le : ∀ v : Cbor, steps v ≤ 2 * depth v + 1
  -- An array: two steps for itself, and its items by the same law.
  | .array items => by
    have h := stepsAll_le items
    simp only [steps, depth]; omega
  -- A map: the same.
  | .map es => by
    have h := stepsEntries_le es
    simp only [steps, depth]; omega
  -- Any other value: one step, no depth.
  | .uint _ => by simp [steps, depth]
  | .nint _ => by simp [steps, depth]
  | .float _ => by simp [steps, depth]
  | .bool _ => by simp [steps, depth]
  | .text _ => by simp [steps, depth]
  | .bytes _ => by simp [steps, depth]
  | .cid _ => by simp [steps, depth]
  | .null => by simp [steps, depth]
-- The same for the costliest value of a list.
theorem stepsAll_le : ∀ vs : List Cbor, stepsAll vs ≤ 2 * depthAll vs + 1
  -- None: nothing to count.
  | [] => by simp [stepsAll, depthAll]
  -- The first and the rest, each by its own law.
  | v :: rest => by
    have h1 := steps_le v
    have h2 := stepsAll_le rest
    simp only [stepsAll, depthAll]; omega
-- The same for the costliest value of a map's entries.
theorem stepsEntries_le : ∀ es : List (Text × Cbor), stepsEntries es ≤ 2 * depthEntries es + 1
  -- None: nothing to count.
  | [] => by simp [stepsEntries, depthEntries]
  -- The first value and the rest, each by its own law.
  | (_, v) :: rest => by
    have h1 := steps_le v
    have h2 := stepsEntries_le rest
    simp only [stepsEntries, depthEntries]; omega
end

-- An item costs two steps more than its output: its own map. Its other fields cost one each.
theorem item_steps (i : ViewItem) : steps i.toCbor = 2 + steps (.map i.output) := by
  -- Count the four fields; the output, a map, costs at least two, so it is the costliest.
  simp only [ViewItem.toCbor, steps, stepsEntries]; omega

-- GREEN: an item whose output is within the limit is within the decoder's budget.
theorem within_limit_fits (i : ViewItem) (h : depth (.map i.output) ≤ maxDepth) :
    steps i.toCbor ≤ budget := by
  -- Two for the item, at most 253 for the output.
  have hs := steps_le (.map i.output)
  rw [item_steps]
  simp only [maxDepth] at h
  simp only [budget]; omega

-- GREEN: with a decoder that reads back only what its budget allows, a receiver accepts the
-- bytes of every item whose output is within the limit. `hser` is `ViewBlockEncoding`'s first
-- hypothesis with the budget the real decoder has.
theorem within_limit_is_accepted (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)
    (hser : ∀ v, Canonical v = true → steps v ≤ budget → deser (ser v) = some v)
    (i : ViewItem) (ho : Canonical (.map i.output) = true)
    (h : depth (.map i.output) ≤ maxDepth) :
    acceptItem ser deser (encodeItem ser i) = some i := by
  -- The bytes decode to the item, which re-encodes to the same bytes.
  simp [acceptItem, decodeItem, encodeItem,
    hser _ (ViewItem.toCbor_canonical i ho) (within_limit_fits i h), ViewItem.ofCbor_toCbor]

-- A null inside `n` arrays, one in the other.
def nest : Nat → Cbor
  -- No array: the null alone.
  | 0 => .null
  -- One array more around it.
  | n + 1 => .array [nest n]

-- It is `n` deep.
theorem depth_nest : ∀ n, depth (nest n) = n
  -- A null has no depth.
  | 0 => by simp [nest, depth]
  -- Each array adds one.
  | n + 1 => by simp only [nest, depth, depthAll, depth_nest n]; omega

-- It costs two steps an array, and one for the null.
theorem steps_nest : ∀ n, steps (nest n) = 2 * n + 1
  -- The null alone.
  | 0 => by simp [nest, steps]
  -- Each array adds two.
  | n + 1 => by simp only [nest, steps, stepsAll, steps_nest n]; omega

-- An item whose output holds that value under one key, so the output is `n + 1` deep.
def deepItem (group view : CidV1) (n : Nat) : ViewItem := ⟨group, 0, [(kKey, nest n)], view⟩

-- RED: for every limit above 126 there is an output it admits whose item is over the budget.
theorem red_no_higher_limit (group view : CidV1) (limit : Nat) (h : maxDepth < limit) :
    ∃ i : ViewItem, depth (.map i.output) ≤ limit ∧ budget < steps i.toCbor := by
  -- The item whose output is exactly as deep as the limit.
  refine ⟨deepItem group view (limit - 1), ?_, ?_⟩
  -- It is within that limit.
  · simp only [deepItem, depth, depthEntries, depth_nest]; omega
  -- But it takes more steps than there are.
  · rw [item_steps]
    simp only [maxDepth] at h
    simp only [deepItem, steps, stepsEntries, steps_nest, budget]; omega

-- RED: an output one container past the limit can be over the budget.
theorem red_one_deeper_does_not_fit (group view : CidV1) :
    ∃ i : ViewItem, depth (.map i.output) ≤ maxDepth + 1 ∧ budget < steps i.toCbor :=
  -- The case of the next limit.
  red_no_higher_limit group view (maxDepth + 1) (by omega)

-- RED: the round number 128 is such a limit.
theorem red_limit_of_128 (group view : CidV1) :
    ∃ i : ViewItem, depth (.map i.output) ≤ 128 ∧ budget < steps i.toCbor :=
  -- 128 is above 126.
  red_no_higher_limit group view 128 (by decide)

end ViewOutputDepth
