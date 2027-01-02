import Std

/-!
# ChunkOnlyText: chunk boundaries are computed from the merged text, and joining the chunks gives it back

The story, in plain words. An article has a `@chunk` text field. In this design
(#4401) the article stores no copy of the text at all: it stores only the
ordered list of the IDs of its chunks, and each chunk is a Text CRDT document
of its own. Reading the field joins the chunks in that list order, so the join
has to give back the text, character for character.

Why the boundaries need not travel or be merged. Every character of a text is a
Text CRDT item with an item ID, and merging two edits gives one text: the same
characters, with the same item IDs, in the same order, on every node. The
cutter then cuts the text greedily into chunks of at most the cutter's max
size, and a chunk's ID is the hash of the parent's DocID and the item ID of the
chunk's first character. So the chunk list is a function of the merged text
alone: two nodes holding the same text store the same chunk IDs in the same
order, since a chunk's ID names no writer, no write and no time. This model
packs the whole text as one segment, so it promises nothing about which chunks
an edit keeps. The real cutter packs each segment alone, and
ChunkSplit/Local.lean (`local_edit`) proves that an edit inside one paragraph
that moves no segment boundary leaves the chunks of every other segment as they
were.

What this file proves:
* `cut_deterministic` and `listOf_deterministic`: the same text and the same max
  size always give the same chunks and so the same chunk IDs, in the same order;
  `chunkId_is_first_character` says an ID names only the parent and the item ID
  of the chunk's first character.
* `read_through_list`: joining the chunks in the order of the parent's stored
  chunk list gives back the parent's text — the round trip a read does.
* `cut_bounded`: no chunk is longer than the cutter's max size.
* `cut_no_mergeable_neighbours`: this model's cutter has no heading or segment
  boundary and packs every character greedily, so no two neighbouring chunks
  would fit in one chunk. The field's real cutter may keep a smaller chunk at
  a heading or segment boundary, where neighbours fit together
  (`defra.chunk.only.pack`).
* `a_kept_list_loses_characters`: why the list is derived and never merged on
  its own. A node that holds the chunks of the merged text but keeps the list
  it wrote for an older text joins the wrong text. This is the `DeriveList`
  guard of `proofs/tla/ChunkOnlyText.tla`.

The hash in a chunk's ID is the assumed collision-free boundary, as in
`ChunkDocId.lean`: here the pair of the parent's DocID and the item ID of the
chunk's first character stands for the hash, since the model only needs two
nodes to derive the same ID from the same text.

Rust anchors (planned: these change for #4401):
* `crates/database/db/src/chunk/id.rs` `chunk_doc_id` (planned: the chunk ID as
  the hash of the parent DocID and the item ID of the chunk's first character).
  Modeled by `chunkId`.
* the chunk list's code this issue adds (#4401), written later: `derive_list`
  derives the parent's ordered chunk list and `join_chunks` is the join a read
  does. Modeled by `cut`, `listOf` and `joinByIds`.
* `crates/building-blocks/chunk-split/src/split/mod.rs` `split`, `pack` (the
  cutter's max size and greedy packing). Modeled by `cut`.

Verify: `cd proofs/lean && lake build -R ChunkOnlyText`
-/

namespace ChunkOnlyText

/-- One character of the text: the Text CRDT item ID its writer gave it (a Fugue
item ID in the code; only equality of IDs matters here), and the character
itself. -/
structure Item where
  /-- The Text CRDT item ID the writer gave this character. -/
  itemId : Nat
  /-- The character, a number standing for it. -/
  ch : Nat
  -- Two characters can be compared.
  deriving DecidableEq, Repr

/-- A text is its characters in the one order the Text CRDT merges them into. -/
abbrev Text := List Item

/-- One chunk: the characters it holds, in order. -/
abbrev Chunk := List Item

/-- A chunk's ID: the parent's DocID and the item ID of the chunk's first
character. The pair stands for the hash the code takes of the two. -/
abbrev ChunkId := Nat × Nat

/-- The items named `ids`, each item's ID doubling as its character, written out
for the counterexample at the end. -/
def items (ids : List Nat) : Text :=
  -- One item per ID, in the order given.
  ids.map (fun i => ⟨i, i⟩)

/-- A chunk's ID: the parent's DocID and the item ID of the chunk's first
character. No writer, no write and no time take part: the ID is the same on
every node that starts a chunk at that character. -/
def chunkId (parent : Nat) (c : Chunk) : ChunkId :=
  -- Read the item ID off the front of the chunk; a chunk never comes without one.
  match c with
  | [] => (parent, 0)
  | x :: _ => (parent, x.itemId)

/-! ## The cutter: greedy packing, one character at a time -/

/-- `packFrom n xs cur done` cuts the characters `xs` into chunks of at most
`n` characters each, filling every chunk before starting the next. `cur` is the
chunk being filled, newest character first; `done` holds the finished chunks,
newest first, so the walk is a plain recursion on the characters left. -/
def packFrom (n : Nat) : Text → Chunk → List Chunk → List Chunk
  -- No character left and nothing being filled: the finished chunks are the answer.
  | [], [], done => done
  -- No character left but a chunk being filled: it is finished too, in front of the rest.
  | [], y :: ys, done => (y :: ys).reverse :: done
  -- One more character `x`:
  | x :: xs, cur, done =>
    -- While the chunk being filled has room, `x` joins it.
    if cur.length < n then packFrom n xs (x :: cur) done
    -- Once it is full, it is finished and `x` starts the next chunk.
    else packFrom n xs [x] (cur.reverse :: done)

/-- The chunks of the text `t` as the cutter cuts it: at most `maxChars`
characters each, every chunk filled before the next one starts. A `maxChars`
below one would never fill a chunk, so the walk uses one character as the
smallest chunk. -/
def cut (maxChars : Nat) (t : Text) : List Chunk :=
  -- The walk finished the chunks newest first, so read them from the front.
  (packFrom (max maxChars 1) t [] []).reverse

/-! ## The join: the chunks read in list order, one after the other -/

/-- What reading the field does: join the chunks the parent's list names, in
list order, looking each one up in the store of chunk documents. A chunk the
store lacks counts as nothing, which is how a list that no longer matches the
text loses characters. -/
def joinByIds (store : ChunkId → Chunk) (ids : List ChunkId) : Text :=
  -- Each ID gives its chunk's characters, and the chunks follow one another.
  (ids.map store).flatten

/-- The ordered chunk list the parent stores for the text `t`: one ID per
chunk, in the order the chunks are read, each the hash of the parent and the
chunk's first character. -/
def listOf (parent : Nat) (maxChars : Nat) (t : Text) : List ChunkId :=
  -- The ID of each chunk the cutter makes, in the cutter's order.
  (cut maxChars t).map (chunkId parent)

/-- The chunk documents a node stores for the text `t`, as the lookup a read
does: the chunk whose ID is asked for, or nothing when no chunk has it. -/
def storeOf (parent : Nat) (maxChars : Nat) (t : Text) : ChunkId → Chunk :=
  -- Find the chunk the list names.
  fun id =>
    match (cut maxChars t).find? (fun c => chunkId parent c = id) with
    -- Found: its characters.
    | some c => c
    -- Not found: no characters, so a join through a stale list loses text.
    | none => []

/-! ## The same text always gives the same chunks -/

/-- Promise (deterministic): the same text and the same max size always give the
same chunks. In Lean every function is a function of its inputs alone, so this
holds by construction; the Rust code keeps it by reading nothing but the text
and the settings — no clock, no randomness, no node identity. -/
theorem cut_deterministic (maxChars : Nat) (t₁ t₂ : Text) (h : t₁ = t₂) :
    -- Equal texts, equal chunks.
    cut maxChars t₁ = cut maxChars t₂ := by
  -- Replace one text by the other.
  rw [h]

/-- Two nodes that hold the same text store the same chunk IDs, in the same
order, and so the same chunk documents. -/
theorem listOf_deterministic (parent maxChars : Nat) (t₁ t₂ : Text) (h : t₁ = t₂) :
    -- Equal texts, equal stored chunk lists.
    listOf parent maxChars t₁ = listOf parent maxChars t₂ := by
  -- Unfold the stored list, and cut equal texts alike.
  simp only [listOf]
  rw [cut_deterministic maxChars t₁ t₂ h]

/-- A chunk's ID is decided by the item ID of its first character, beside the
parent's DocID: an edit that leaves the character a chunk starts at unchanged
leaves the chunk's ID unchanged. -/
theorem chunkId_is_first_character (parent : Nat) (x : Item) (rest : Chunk) :
    -- The ID of a chunk beginning at `x` names `x`'s item ID.
    chunkId parent (x :: rest) = (parent, x.itemId) := by
  -- Read the ID off the front of the chunk.
  rfl

/-! ## The join of the stored chunks is the text (the round trip) -/

/-- Promise (round trip, stepping stone): reading the chunks the rest of the
walk makes from the front gives the finished chunks' text, then the chunk being
filled, then the characters still to cut. -/
theorem packFrom_flatten (n : Nat) :
    -- For any characters still to cut, chunk being filled and finished chunks,
    ∀ (xs : Text) (cur : Chunk) (done : List Chunk),
      -- the walk's chunks read from the front are exactly the text it was given.
      (packFrom n xs cur done).reverse.flatten = done.reverse.flatten ++ cur.reverse ++ xs := by
  -- Take the characters still to cut.
  intro xs
  -- Go through them one at a time.
  induction xs with
  -- Nothing left to cut:
  | nil =>
    -- Take the chunk being filled and the finished chunks.
    intro cur done
    -- Look at whether a chunk was being filled.
    cases cur with
    -- Nothing being filled: the finished chunks are the answer.
    | nil => simp [packFrom]
    -- A chunk being filled: it is finished too, in front of the finished ones.
    | cons y ys => simp [packFrom]
  -- One more character `x`:
  | cons x xs ih =>
    -- Take the chunk being filled and the finished chunks.
    intro cur done
    -- Step the walk on that character.
    have hstep : packFrom n (x :: xs) cur done
        = if cur.length < n then packFrom n xs (x :: cur) done
          else packFrom n xs [x] (cur.reverse :: done) := rfl
    rw [hstep]
    -- Look at whether the chunk being filled has room for `x`.
    by_cases hroom : cur.length < n
    -- It has room: `x` joins the chunk being filled, which ends with `x`.
    · rw [if_pos hroom, ih (x :: cur) done]
      -- The chunk being filled ends with `x`, which is the character just taken off.
      simp
    -- It is full: the chunk being filled is finished and `x` starts the next chunk.
    · rw [if_neg hroom, ih [x] (cur.reverse :: done)]
      -- The finished chunks are the old ones, then the chunk just filled, then `x`.
      simp

/-- Promise (round trip): joining the chunks the cutter makes, in list order,
gives back the text it cut. This is what reading a chunked field does. -/
theorem cut_join (maxChars : Nat) (t : Text) :
    -- Reading the chunks of `t` in order gives `t`.
    (cut maxChars t).flatten = t := by
  -- The walk, read from the front with nothing filled and nothing finished, is `t`.
  have h := packFrom_flatten (max maxChars 1) t [] []
  -- What the empty chunk and the empty finished list contribute.
  simpa [cut] using h

/-- Promise (round trip, through the parent's list): the parent stores only its
ordered chunk list, and a read looks each chunk up and joins them in that
order. When the store holds the chunks of the text the list was derived from,
the read gives the text back. -/
theorem read_through_list (parent maxChars : Nat) (t : Text)
    -- `store` is any store of chunk documents holding the chunks of `t` under their IDs.
    (store : ChunkId → Chunk)
    (hstore : ∀ c ∈ cut maxChars t, store (chunkId parent c) = c) :
    -- Joining the chunks the parent's list names gives back the parent's text.
    joinByIds store (listOf parent maxChars t) = t := by
  -- A read joins the chunks the stored list names, in list order.
  simp only [joinByIds, listOf]
  -- One lookup per chunk, in one pass over the cut.
  rw [List.map_map]
  -- The store holds every chunk of the text under the ID the list names.
  have hid : List.map (store ∘ chunkId parent) (cut maxChars t) = List.map id (cut maxChars t) := by
    -- Chunk by chunk, the lookup gives the chunk back.
    apply List.map_congr_left
    -- For each chunk of the cut, `hstore` says the store holds it.
    intro c hc
    exact hstore c hc
  rw [hid, List.map_id]
  -- Joining the cut's chunks in order gives the text back.
  exact cut_join maxChars t

/-! ## The cutter's bounds and its packing -/

/-- Promise (bounded, stepping stone): the walk never makes a chunk longer than
`n`, provided the chunk it started with fits and every chunk already finished
fits. -/
theorem packFrom_chunks_le (n : Nat) (hn : 1 ≤ n) :
    -- For any characters still to cut, chunk being filled and finished chunks,
    ∀ (xs : Text) (cur : Chunk) (done : List Chunk),
      -- the chunk being filled has room,
      cur.length ≤ n →
      -- and every finished chunk fits,
      (∀ c ∈ done, c.length ≤ n) →
      -- then every chunk the rest of the walk makes fits too.
      ∀ c ∈ packFrom n xs cur done, c.length ≤ n := by
  -- Take the characters still to cut.
  intro xs
  -- Go through them one at a time.
  induction xs with
  -- Nothing left to cut:
  | nil =>
    -- Take the chunk being filled, the finished chunks and the two fit conditions.
    intro cur done hcur hdone c hc
    -- Look at whether a chunk was being filled.
    cases cur with
    -- Nothing being filled: only the finished chunks are there.
    | nil => simp only [packFrom] at hc; exact hdone c hc
    -- A chunk being filled: it is finished too, and the finished ones fit.
    | cons y ys =>
      have hstep : packFrom n [] (y :: ys) done = (y :: ys).reverse :: done := rfl
      rw [hstep, List.mem_cons] at hc
      -- Either the chunk just finished or a finished chunk.
      rcases hc with hc | hc
      · -- The chunk just finished had room by assumption.
        rw [hc]
        simp only [List.length_reverse]
        exact hcur
      · exact hdone c hc
  -- One more character `x`:
  | cons x xs ih =>
    -- Take the chunk being filled, the finished chunks and the two fit conditions.
    intro cur done hcur hdone c hc
    -- Step the walk on that character.
    have hstep : packFrom n (x :: xs) cur done
        = if cur.length < n then packFrom n xs (x :: cur) done
          else packFrom n xs [x] (cur.reverse :: done) := rfl
    rw [hstep] at hc
    -- Look at whether the chunk being filled has room for `x`.
    by_cases hroom : cur.length < n
    -- It has room: `x` joins the chunk being filled, which still fits.
    · rw [if_pos hroom] at hc
      -- The step before applies to the bigger chunk being filled.
      refine ih (x :: cur) done ?_ hdone c hc
      -- One more character, and there was room for one more.
      simp only [List.length_cons]
      omega
    -- It is full: the chunk being filled is finished and a new chunk begins at `x`.
    · rw [if_neg hroom] at hc
      -- The chunk just filled fits, and so does the one-character chunk starting now.
      refine ih [x] (cur.reverse :: done) ?_ ?_ c hc
      -- One character fits, since a chunk holds at least one.
      · simp only [List.length_singleton]
        omega
      -- Every finished chunk fits: the old ones by assumption, the new one by `hcur`.
      · intro d hd
        rw [List.mem_cons] at hd
        rcases hd with hd | hd
        · rw [hd]
          simp only [List.length_reverse]
          exact hcur
        · exact hdone d hd

/-- Promise (bounded): no chunk is longer than the cutter's max size. -/
theorem cut_bounded (maxChars : Nat) (hm : 1 ≤ maxChars) (t : Text) :
    -- Every chunk of `t` is at most `maxChars` characters long.
    ∀ c ∈ cut maxChars t, c.length ≤ maxChars := by
  -- The walk uses `maxChars` itself as the chunk size, since it is at least one.
  have hn : max maxChars 1 = maxChars := by omega
  -- Take a chunk of the cut.
  intro c hc
  -- It is a chunk of the walk, with nothing filled and nothing finished yet.
  simp only [cut, List.mem_reverse] at hc
  rw [hn] at hc
  exact packFrom_chunks_le maxChars hm t [] [] (by simp) (by simp) c hc

/-- Neighbouring chunks, read from the end of the list, would not fit in one
chunk. The packing walk finishes the chunks newest first, so this is the
direction it checks; adding lengths is symmetric, so it is the same statement
read from the front. The walk places no heading or segment boundary; the
field's cutter may, and then neighbours can fit together (`defra.chunk.only.pack`). -/
def PackedFromEnd (n : Nat) : List Chunk → Prop
  -- No chunk, or one chunk: no neighbours to put together.
  | [] => True
  | [_] => True
  -- Two neighbours: together they are longer than a chunk, and the rest hold too.
  | c₁ :: c₂ :: rest => n < c₁.length + c₂.length ∧ PackedFromEnd n (c₂ :: rest)

/-- Promise (packing, stepping stone): this walk, which places no heading or
segment boundary, never leaves two neighbours that would fit in one chunk,
because it fills a chunk to its max size before starting the next one. -/
theorem packFrom_packed (n : Nat) (hn : 1 ≤ n) :
    -- For any characters still to cut, chunk being filled and finished chunks,
    ∀ (xs : Text) (cur : Chunk) (done : List Chunk),
      -- the chunk being filled fits,
      cur.length ≤ n →
      -- every finished chunk is full,
      (∀ c ∈ done, c.length = n) →
      -- and no two finished neighbours would fit in one chunk,
      PackedFromEnd n done →
      -- then no two chunks the rest of the walk makes would fit in one chunk either.
      PackedFromEnd n (packFrom n xs cur done) := by
  -- Take the characters still to cut.
  intro xs
  -- Go through them one at a time.
  induction xs with
  -- Nothing left to cut:
  | nil =>
    -- Take the chunk being filled, the finished chunks and the three conditions.
    intro cur done hcur hdone hpacked
    -- Look at whether a chunk was being filled.
    cases cur with
    -- Nothing being filled: the finished chunks are packed right already.
    | nil => simp only [packFrom]; exact hpacked
    -- A chunk being filled: it is one more neighbour in front of the finished ones.
    | cons y ys =>
      have hstep : packFrom n [] (y :: ys) done = (y :: ys).reverse :: done := rfl
      rw [hstep]
      -- A chunk with a character has at least one character.
      have hpos : 1 ≤ (y :: ys).reverse.length := by simp
      -- Look at what follows it.
      cases done with
      -- Nothing follows it: no neighbours to put together.
      | nil => simp [PackedFromEnd]
      -- A finished neighbour `d` follows it, and it is a full chunk.
      | cons d rest =>
        have hd : d.length = n := hdone d (by simp)
        -- The pair does not fit in one chunk, and the rest is packed right already.
        refine ⟨?_, hpacked⟩
        -- Both are at least one character and one of them is a full chunk.
        omega
  -- One more character `x`:
  | cons x xs ih =>
    -- Take the chunk being filled, the finished chunks and the three conditions.
    intro cur done hcur hdone hpacked
    -- Step the walk on that character.
    have hstep : packFrom n (x :: xs) cur done
        = if cur.length < n then packFrom n xs (x :: cur) done
          else packFrom n xs [x] (cur.reverse :: done) := rfl
    rw [hstep]
    -- Look at whether the chunk being filled has room for `x`.
    by_cases hroom : cur.length < n
    -- It has room: `x` joins the chunk being filled, which still fits.
    · rw [if_pos hroom]
      -- The step before applies to the bigger chunk being filled.
      refine ih (x :: cur) done ?_ hdone hpacked
      -- One more character, and there was room for one more.
      simp only [List.length_cons]
      omega
    -- It is full: the chunk being filled is finished and a new chunk begins at `x`.
    · rw [if_neg hroom]
      -- The chunk just filled is a full chunk.
      have hfull : cur.length = n := by omega
      -- The step before applies with the chunk just filled added to the finished ones.
      refine ih [x] (cur.reverse :: done) ?_ ?_ ?_
      -- One character fits, since a chunk holds at least one.
      · simp only [List.length_singleton]
        omega
      -- Every finished chunk is full: the old ones by assumption, the new one by `hfull`.
      · intro c hc
        rw [List.mem_cons] at hc
        rcases hc with hc | hc
        · rw [hc]
          simp only [List.length_reverse]
          exact hfull
        · exact hdone c hc
      -- No two finished neighbours fit in one chunk, and the new one is full too.
      · have hcurlen : cur.reverse.length = n := by
          -- Its length is `cur`'s length, which is a full chunk.
          simp only [List.length_reverse]
          exact hfull
        -- Look at what follows the chunk just filled.
        cases done with
        -- Nothing follows it: no neighbours to put together.
        | nil => simp [PackedFromEnd]
        -- A finished neighbour `d` follows it, and it is a full chunk as well.
        | cons d rest =>
          have hd : d.length = n := hdone d (by simp)
          -- Two full chunks together are longer than a chunk, since a chunk has a character.
          refine ⟨?_, hpacked⟩
          -- Both lengths are `n`, which is at least one.
          omega

/-- Promise (packing): in this model's greedy cut, which has no heading or
segment boundary, no two neighbouring chunks of a text would fit in one chunk,
so a small chunk has been put together with its neighbour. -/
theorem cut_no_mergeable_neighbours (maxChars : Nat) (t : Text) :
    -- Every pair of neighbouring chunks of `t` is longer than the chunk size together.
    PackedFromEnd (max maxChars 1) (cut maxChars t).reverse := by
  -- The cut read from the end is exactly the walk's own output.
  have hrev : (cut maxChars t).reverse = packFrom (max maxChars 1) t [] [] := by
    simp [cut]
  rw [hrev]
  -- Nothing is filled and nothing is finished yet, so the walk starts packed right.
  exact packFrom_packed (max maxChars 1) (by omega) t [] [] (by simp) (by simp) (by simp [PackedFromEnd])

/-! ## Why the list is derived and never merged on its own -/

/-- The `DeriveList` guard of `proofs/tla/ChunkOnlyText.tla`, as a counterexample:
a node that holds the chunks of the merged text but keeps the chunk list it
wrote for an older text joins the wrong text. The chunk under the ID the old
list still names lost its first character in the edit, so the join misses the
rest of the text. This is why no node stores a list that disagrees with its
text, and why the list is derived after every merge. -/
theorem a_kept_list_loses_characters :
    -- There are a parent, a chunk size and two texts such that
    ∃ (parent maxChars : Nat) (before after : Text),
      -- the text after an edit is longer than the text before it,
      before.length < after.length ∧
      -- joining the chunks of the text after the edit, in the order of the list stored
      -- for the text before it, does not give the text after the edit.
      joinByIds (storeOf parent maxChars after) (listOf parent maxChars before) ≠ after := by
  -- A parent, chunks of at most two characters, and a one-character edit in the middle.
  refine ⟨7, 2, items [1, 2, 3], items [1, 4, 2, 3], by decide, ?_⟩
  -- Before the edit the chunks are `[1 2]` and `[3]`, so the stored list names the
  -- chunk beginning at item `1` and the one beginning at item `3`. After the edit the
  -- chunks are `[1 4]` and `[2 3]`: nothing begins at item `3` any more. Joining the
  -- chunk beginning at `1` gives `1 4`, and no chunk is stored under the ID the list
  -- names next, so the join is `[1 4]`, which is not `[1 4 2 3]`.
  decide

end ChunkOnlyText
