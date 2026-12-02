-- The story: a write needs one vector per text, in the order it asked. It
-- cuts its texts into windows of at most `size` texts, asks the service for
-- each window's vectors in turn, and puts the answers back together.
-- What must never happen: an answer lands against the wrong text, a text is
-- skipped or asked twice, or a window carries more than `size` texts.
-- Correspondence: crates/database/db/src/write/prepare/embedding_batches.rs
-- resolve_in_windows (`requests.chunks(WINDOW)`, answers pushed in order).

namespace ChunkEmbeddingWindows

-- Cut a list into windows of `size` items, the last one possibly shorter.
-- `fuel` bounds the recursion; the list's length is always enough.
def windows {α : Type} (size : Nat) : Nat → List α → List (List α)
  -- Out of fuel or out of items: no more windows.
  | 0, _ => []
  | _ + 1, [] => []
  -- Take one window off the front and cut the rest.
  | fuel + 1, items => items.take size :: windows size fuel (items.drop size)

-- Gluing the windows back together gives the texts back, in order, when
-- there is enough fuel and windows are not empty.
theorem join_windows {α : Type} (size : Nat) (hsize : 0 < size) :
    ∀ (fuel : Nat) (items : List α), items.length ≤ fuel →
      (windows size fuel items).flatten = items
  -- By induction on the fuel.
  | 0, items, h => by
    -- No fuel means no items.
    have : items = [] := List.eq_nil_of_length_eq_zero (Nat.le_zero.mp h)
    simp [windows, this]
  | fuel + 1, [], _ => by simp [windows]
  | fuel + 1, x :: xs, h => by
    -- The first window, then the windows of what is left.
    have hrest : ((x :: xs).drop size).length ≤ fuel := by
      simp only [List.length_drop, List.length_cons] at h ⊢
      omega
    simp only [windows, List.flatten_cons]
    rw [join_windows size hsize fuel _ hrest]
    exact List.take_append_drop size (x :: xs)

-- No window carries more than `size` texts.
theorem window_bounded {α : Type} (size : Nat) :
    ∀ (fuel : Nat) (items : List α), ∀ w ∈ windows size fuel items, w.length ≤ size
  | 0, _, w, hw => by simp [windows] at hw
  | _ + 1, [], w, hw => by simp [windows] at hw
  | fuel + 1, x :: xs, w, hw => by
    -- Either the first window, cut to `size`, or one of the rest.
    simp only [windows, List.mem_cons] at hw
    rcases hw with rfl | hw
    · exact List.length_take_le size (x :: xs)
    · exact window_bounded size fuel _ w hw

-- Answering each window in turn and gluing the answers gives every text its
-- own answer, in the order the texts were asked.
theorem answers_in_order {α β : Type} (answer : α → β) (size : Nat) (hsize : 0 < size)
    (items : List α) :
    ((windows size items.length items).map (List.map answer)).flatten = items.map answer := by
  -- Mapping each window and gluing is mapping the glued windows.
  rw [← List.map_flatten, join_windows size hsize items.length items (Nat.le_refl _)]

end ChunkEmbeddingWindows
