/-!
# CarReplyPages: bounded CAR pages cover the payload exactly once

The story, in plain words. A provider holds a list of blocks for one document.
One CAR reply may carry at most `pageBlocks` blocks, so the provider sends the
next prefix and names the remaining suffix as the continuation frontier. The
receiver asks again from that suffix until nothing remains.

What is promised:
- no page is larger than `pageBlocks` (`page_size_le`);
- cutting a list into bounded pages and gluing the pages back together gives
  the original list, in order (`pages_flatten`);
- the next frontier is exactly the suffix left after the current page
  (`next_frontier`).

Rust anchors: `encode_car_response_with_continuation`,
`decode_car_continuation`, `CarCollectOutcome::continuation_cids` in
`crates/database/p2p/src/sync/car.rs`; the page loops in
`crates/database/p2p/src/pinc/requests.rs` and
`crates/database/p2p/src/iroh/endpoint_rpc.rs`.
-/

namespace CarReplyPages

-- Cut `blocks` into pages of `pageBlocks` blocks, bounded by `fuel` so the
-- recursion is plainly finite. Running out of fuel or blocks makes no page;
-- otherwise take the next page and continue at the remaining frontier.
def pagesFuel {α : Type} (pageBlocks : Nat) : Nat → List α → List (List α)
  -- No fuel: no more pages.
  | 0, _ => []
  -- No blocks left: no more pages.
  | _ + 1, [] => []
  -- Blocks left: one bounded prefix, then the suffix.
  | fuel + 1, block :: blocks =>
      (block :: blocks).take pageBlocks ::
        pagesFuel pageBlocks fuel ((block :: blocks).drop pageBlocks)

-- The pages of `blocks`: one unit of fuel per block is always enough.
def pages {α : Type} (pageBlocks : Nat) (blocks : List α) : List (List α) :=
  pagesFuel pageBlocks blocks.length blocks

-- Gluing every page back together gives the original blocks, in order.
theorem pagesFuel_flatten {α : Type} (pageBlocks : Nat) (positive : 0 < pageBlocks) :
    ∀ (fuel : Nat) (blocks : List α), blocks.length ≤ fuel →
      (pagesFuel pageBlocks fuel blocks).flatten = blocks
  -- No fuel means there were no blocks, so there are no pages.
  | 0, blocks, enough => by
    have empty : blocks = [] := List.eq_nil_of_length_eq_zero (by omega)
    subst empty
    rfl
  -- No blocks means there are no pages to glue.
  | _ + 1, [], _ => rfl
  -- A nonempty list: glue the first page onto the pages of its suffix.
  | fuel + 1, block :: blocks, enough => by
    simp only [pagesFuel, List.flatten_cons]
    -- The suffix's pages glue back to the suffix.
    rw [pagesFuel_flatten pageBlocks positive fuel]
    -- The current page followed by its suffix is the whole list.
    · exact List.take_append_drop pageBlocks (block :: blocks)
    -- Dropping one or more blocks leaves a shorter suffix.
    · simp only [List.length_drop, List.length_cons] at enough ⊢
      omega

-- Every bounded page list reconstructs its payload exactly.
theorem pages_flatten {α : Type} (pageBlocks : Nat) (positive : 0 < pageBlocks)
    (blocks : List α) : (pages pageBlocks blocks).flatten = blocks :=
  -- The page list has as much fuel as the payload has blocks.
  pagesFuel_flatten pageBlocks positive blocks.length blocks (Nat.le_refl _)

-- No page carries more than `pageBlocks` blocks.
theorem page_size_le {α : Type} (pageBlocks : Nat) :
    ∀ (fuel : Nat) (blocks : List α) (page : List α),
      page ∈ pagesFuel pageBlocks fuel blocks → page.length ≤ pageBlocks
  -- No fuel: no page can be found.
  | 0, _, _, found => by simp [pagesFuel] at found
  -- No blocks: no page can be found.
  | _ + 1, [], _, found => by simp [pagesFuel] at found
  -- A nonempty list: the first page is a bounded take, later pages are
  -- bounded by the recursive promise on the suffix.
  | fuel + 1, block :: blocks, page, found => by
    simp only [pagesFuel, List.mem_cons] at found
    rcases found with first | later
    · rw [first, List.length_take]
      exact Nat.min_le_left _ _
    · exact page_size_le pageBlocks fuel _ page later

-- The next request starts at exactly the blocks left after this page.
theorem next_frontier {α : Type} (pageBlocks : Nat) (blocks : List α) :
    blocks.take pageBlocks ++ blocks.drop pageBlocks = blocks :=
  List.take_append_drop pageBlocks blocks

end CarReplyPages
