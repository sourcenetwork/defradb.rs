/-!
# BackupRecordWalk: the walk that steps over a record's values, and the budget it admits records by

The story, in plain words. Before the reader builds anything out of a block, it
walks the block's bytes without building them. That walk does two jobs. The
first is finding a record's marker: a map names its kind with a `$dbk` key, and
when the strict decoder cannot read the map (its keys out of order, say) the
reader still has to see whether a `$dbk` is in there, so it scans the keys and
steps over each value between them. The second is the decode budget: the walk
hears every item it steps over, charges each one a slot of 96 bytes plus a
string's own bytes and a map's B-tree nodes (a map of even one entry is a node
of eleven slots, over a kilobyte), and a record charged more than 32 MiB is
refused before any of it is decoded. The writer runs the same check before it writes a record, so
no archive it writes holds a record its reader refuses.

The walk keeps no stack for a definite list or map: it counts the items left
to step over, and a container's head only adds its items to that count. Only an
indefinite container (which DAG-CBOR forbids, but a hostile block can hold) has
no count to add, since a break byte ends it; the walk keeps the count to resume
for each open one in a fixed array of 128 slots, and refuses to go deeper.

Who acts: the reader, scanning a block for its marker and weighing a record;
the writer, weighing a record before writing it. What can happen: a value of
any depth and width, definite or indefinite, cut short, or nested past the
fixed array. What must never happen: the walk stopping anywhere but the end of
the value it was given (a key after it would be missed, or read from the middle
of a value), a value's item charged twice or not at all, a record the writer
wrote refused by the reader, or the walk keeping more than 128 open levels.

What is promised:
- the walk steps over exactly one DAG-CBOR value, whatever its depth, and
  answers the bytes after it; it hears each of the value's items once and
  charges it (`crawl_item`), and a definite value of any depth costs it no
  stack (`items_steps` keeps the stack it was given);
- a map's scan finds a `$dbk` key wherever it is among the map's pairs, every
  value before it stepped over exactly (`scan_finds_marker`, `namesKind_map`),
  and a map without one names none (`scan_without_marker`); a key that is not a
  definite text head, an indefinite list's opener say, is stepped over with its
  value like any other key that is not text;
- a map's nodes are at most an internal node and a fifth of one for each pair
  (`mapNodes_le`), so no value is charged more than 1,680 bytes for each of its
  bytes on the wire (`item_cost_le_bytes`), a ratio to the record's length would
  refuse nothing, and a record of at most 19,972 bytes is never refused
  (`small_record_admitted`);
- a record is admitted exactly when its charge is within the budget
  (`check_item`), and the writer's check is the reader's, so a record the
  writer wrote is one the reader admits (`written_is_admitted`);
- the walk never holds more than 128 open indefinite levels
  (`step_stack_bounded`, `stack_bounded`), and one more is refused as too deep
  (`too_deep`).

Assumed, not modelled: bytes. A head is one token carrying its major type, the
number in it and a string's payload, so a head's width (1 to 9 bytes) is only
counted (`headLen`), and the payload is read whole. Numbers are `Nat`: the Rust
walk refuses a count that would overflow `u64` (`checked_add`), which no
section's bytes can reach. The decoder that follows an admitted record, and the
`$dbk` value's own reading, are `BackupRecordKind`'s.

Rust anchors: `crawl`, `skip_indefinite_string`, `names_kind` and `scan_pairs` in
`crates/building-blocks/car/src/record/kind.rs` are `step`, `skipIndefString`,
`namesKind` and `scanPairs`; `MAX_NESTING` there is `maxNesting`. `cost`, `check`,
`ITEM_BYTES`, `MAX_DECODE`, `MAP_LEAF`, `MAP_INTERNAL` and `map_nodes` in
`crates/building-blocks/car/src/record/budget.rs` are `crawl`'s charge, `check`,
`itemBytes`, `maxDecode`, `mapLeaf`, `mapInternal` and `mapNodes`, at their
values on a 64-bit target.
`decode_record` in `crates/building-blocks/car/src/record/mod.rs` runs `check`
before every decode,
and `ArchiveWriter::header` and `ArchiveWriter::record` in
`crates/building-blocks/car/src/writer.rs` run it before writing.
-/

namespace BackupRecordWalk

/-! ## The bytes, as the walk reads them -/

/-- One thing the walk reads at a time. -/
inductive Token where
  -- A head: its major type, the number it carries (an int's value, a string's
  -- or a container's length, a tag's number) and a string's payload.
  | head (major value : Nat) (payload : List Nat)
  -- An indefinite-length string, list or map begins: its end is a break.
  | indefOpen (major : Nat)
  -- The break byte, which ends the innermost indefinite value.
  | brk
  deriving DecidableEq, Repr

/-- The bytes a head's number takes: one byte under 24, then one, two, four or
eight more. -/
def headLen (value : Nat) : Nat :=
  -- The widths CBOR gives a head, smallest first.
  if value < 24 then 1
  else if value < 256 then 2
  else if value < 65536 then 3
  else if value < 4294967296 then 5
  else 9

/-- The bytes a token takes on the wire. -/
def Token.bytes : Token → Nat
  -- A head and its payload.
  | .head _ value payload => headLen value + payload.length
  -- An indefinite opener is one byte.
  | .indefOpen _ => 1
  -- So is a break.
  | .brk => 1

/-- The bytes of a list of tokens. -/
def bytesOf : List Token → Nat
  -- Nothing takes nothing.
  | [] => 0
  -- The first token's bytes, then the rest's.
  | token :: rest => token.bytes + bytesOf rest

/-! ## DAG-CBOR values -/

/-- The three heads that are all of their value: a non-negative int, a negative
int and a simple value or float. -/
inductive Atom where
  -- Major type 0.
  | uint
  -- Major type 1.
  | nint
  -- Major type 7.
  | simple
  deriving DecidableEq, Repr

/-- The major type an atom's head carries. -/
def Atom.major : Atom → Nat
  -- A non-negative int.
  | .uint => 0
  -- A negative int.
  | .nint => 1
  -- A simple value or a float.
  | .simple => 7

mutual
/-- A DAG-CBOR value: definite lengths only, as DAG-CBOR has them. -/
inductive Item where
  -- An int, a simple value or a float: one head.
  | atom (kind : Atom) (value : Nat)
  -- A byte string.
  | bytes (payload : List Nat)
  -- A text string.
  | text (payload : List Nat)
  -- A list of values.
  | arr (items : Items)
  -- A map of key and value pairs.
  | map (pairs : Pairs)
  -- A tag and the one value it names.
  | tag (number : Nat) (inner : Item)
/-- The values of a list. -/
inductive Items where
  -- No more values.
  | nil
  -- A value, then the rest.
  | cons (head : Item) (tail : Items)
/-- The pairs of a map. -/
inductive Pairs where
  -- No more pairs.
  | nil
  -- A key and its value, then the rest.
  | cons (key value : Item) (tail : Pairs)
end

mutual
/-- How many values a list holds. -/
def Items.len : Items → Nat
  -- None.
  | .nil => 0
  -- One more than the rest.
  | .cons _ tail => tail.len + 1
end

/-- How many pairs a map holds. -/
def Pairs.len : Pairs → Nat
  -- None.
  | .nil => 0
  -- One more than the rest.
  | .cons _ _ tail => tail.len + 1

mutual
/-- The tokens a value is written as: its head, then its items in order. -/
def Item.enc : Item → List Token
  -- One head.
  | .atom kind value => [.head kind.major value []]
  -- A byte string's head carries its bytes.
  | .bytes payload => [.head 2 payload.length payload]
  -- A text string's too.
  | .text payload => [.head 3 payload.length payload]
  -- A list's head says how many values follow.
  | .arr items => .head 4 items.len [] :: items.enc
  -- A map's head says how many pairs follow.
  | .map pairs => .head 5 pairs.len [] :: pairs.enc
  -- A tag's head, then its value.
  | .tag number inner => .head 6 number [] :: inner.enc
/-- A list's values, one after another. -/
def Items.enc : Items → List Token
  -- Nothing.
  | .nil => []
  -- The first value, then the rest.
  | .cons head tail => head.enc ++ tail.enc
/-- A map's pairs, each key before its value. -/
def Pairs.enc : Pairs → List Token
  -- Nothing.
  | .nil => []
  -- The key, its value, then the rest.
  | .cons key value tail => key.enc ++ value.enc ++ tail.enc
end

/-! ## The budget's numbers -/

/-- What one decoded item is charged: an `Ipld` value's slot, the widest a
record keeps one in (`ITEM_BYTES`). -/
def itemBytes : Nat := 96

/-- The most one record's decode may be charged: one section's 32 MiB
(`MAX_DECODE`). -/
def maxDecode : Nat := 33554432

/-- The bytes of one leaf node of a `BTreeMap<String, Ipld>`: eleven key and
value slots and its links, rounded to 16 (`MAP_LEAF`). -/
def mapLeaf : Nat := 1344

/-- The bytes of one internal node: a leaf's and twelve child links
(`MAP_INTERNAL`). -/
def mapInternal : Nat := 1440

/-- A map's node storage, `n` entries (`map_nodes`). -/
def mapNodes (n : Nat) : Nat :=
  -- An empty map allocates nothing, up to eleven entries fit one leaf, and past
  -- that every node but the root holds at least five entries.
  if n = 0 then 0 else if n ≤ 11 then mapLeaf else (1 + n / 5) * mapInternal

/-- What the walk charges a head: a slot, a string's bytes on top, and a map's
nodes on top. -/
def charge (major value : Nat) : Nat :=
  -- A byte or text string's bytes are copied into the value that holds them.
  if major = 2 ∨ major = 3 then itemBytes + value
  -- A map's entries live in its B-tree nodes.
  else if major = 5 then itemBytes + mapNodes value
  -- Anything else is its slot.
  else itemBytes

/-- What a list of tokens is charged: each head once, nothing for an opener or
a break. -/
def costOf : List Token → Nat
  -- Nothing is charged nothing.
  | [] => 0
  -- A head is charged; an opener or a break is not.
  | .head major value _ :: rest => charge major value + costOf rest
  | .indefOpen _ :: rest => costOf rest
  | .brk :: rest => costOf rest

/-! ## The walk -/

/-- The most open indefinite values the walk follows (`MAX_NESTING`). -/
def maxNesting : Nat := 128

/-- The items left to step over: a number, or "until a break" inside an
indefinite value (`INDEFINITE`, `u64::MAX` in Rust). -/
inductive Count where
  -- This many items left.
  | fin (n : Nat)
  -- Items until a break.
  | indef
  deriving DecidableEq, Repr

/-- `left` plus `more`; inside an indefinite value nothing is added, since each
item there is consumed one at a time until the break (`add`). -/
def Count.add : Count → Nat → Count
  -- A number grows.
  | .fin n, more => .fin (n + more)
  -- "Until a break" stays so.
  | .indef, _ => .indef

/-- The walk's state between two passes of its loop. -/
structure St where
  -- The items left to step over here.
  left : Count
  -- The count to resume for each open indefinite value, innermost first; Rust
  -- keeps it in a fixed array of `maxNesting` slots.
  stack : List Count
  -- The tokens not yet read.
  rest : List Token
  -- What the items stepped over were charged so far.
  cost : Nat

/-- Why the walk stopped before its value ended. -/
inductive Unfollowed where
  -- An indefinite value nests past `maxNesting`.
  | tooDeep
  -- Tokens the walk cannot follow.
  | malformed
  deriving DecidableEq, Repr

/-- What one pass of the loop does. -/
inductive Out where
  -- The value ended: the tokens after it, and what it was charged.
  | done (rest : List Token) (cost : Nat)
  -- Another pass, from this state.
  | next (s : St)
  -- The walk stops here.
  | fail (why : Unfollowed)

/-- Steps over an indefinite string's chunks to its break: each chunk is a head
of the string's own major type (`skip_indefinite_string`). -/
def skipIndefString (major : Nat) : List Token → Option (List Token)
  -- Cut short.
  | [] => none
  -- The break ends the string.
  | .brk :: rest => some rest
  -- A chunk of the same type, then more.
  | .head chunk _ _ :: rest => if chunk = major then skipIndefString major rest else none
  -- Anything else is not a chunk.
  | .indefOpen _ :: _ => none

/-- How a head changes the count: a list adds its values, a map its keys and
values, a tag its one value; anything else was all of itself. -/
def grow (major value : Nat) (left : Count) : Count :=
  -- The container kinds add their items.
  if major = 4 then left.add value
  else if major = 5 then left.add (2 * value)
  else if major = 6 then left.add 1
  else left

/-- One pass of the loop once an item is due: `left` is already one smaller
(or "until a break"), and the next token is read. -/
def consume (left : Count) (s : St) : Out :=
  match s.rest with
  -- Nothing to read: cut short.
  | [] => .fail .malformed
  -- A break ends the innermost indefinite value, and is one only inside it.
  | .brk :: after =>
    match s.stack with
    | [] => .fail .malformed
    | resume :: outer => .next ⟨resume, outer, after, s.cost⟩
  -- An indefinite value begins.
  | .indefOpen major :: after =>
    -- A string: its chunks, to its break.
    if major = 2 ∨ major = 3 then
      match skipIndefString major after with
      | some rest => .next ⟨left, s.stack, rest, s.cost⟩
      | none => .fail .malformed
    -- A list or a map: its items until a break, with the count to resume kept,
    -- unless the fixed array is full.
    else if major = 4 ∨ major = 5 then
      if s.stack.length = maxNesting then .fail .tooDeep
      else .next ⟨.indef, left :: s.stack, after, s.cost⟩
    -- An indefinite int, tag or simple value: nothing to follow.
    else .fail .malformed
  -- A head: charged, and its items, if any, join the count.
  | .head major value _ :: after =>
    .next ⟨grow major value left, s.stack, after, s.cost + charge major value⟩

/-- One pass of the loop (`crawl`'s `loop`). -/
def step (s : St) : Out :=
  match s.left with
  -- Nothing left here: the value ended, or an enclosing indefinite value goes on.
  | .fin 0 =>
    match s.stack with
    | [] => .done s.rest s.cost
    | resume :: outer => .next ⟨resume, outer, s.rest, s.cost⟩
  -- One item is due, and is taken off the count.
  | .fin (n + 1) => consume (.fin n) s
  -- Inside an indefinite value nothing is taken off.
  | .indef => consume .indef s

/-- `n` passes of the loop, or where it stopped before them. -/
def advanceN : Nat → St → Out
  -- No pass: the state as it is.
  | 0, s => .next s
  -- One pass, then the rest from where it leads.
  | n + 1, s =>
    match step s with
    | .next t => advanceN n t
    | other => other

/-- The walk over one value of `tokens`: its loop run long enough for any
input, since each pass reads a token or closes an indefinite value an earlier
token opened. -/
def crawl (tokens : List Token) : Out :=
  -- One item due, no indefinite value open, nothing charged.
  advanceN (2 * tokens.length + 2) ⟨.fin 1, [], tokens, 0⟩

/-! ## The walk steps over one value exactly -/

/-- Passes compose: `a` passes, then `b` more from where they led. -/
theorem advanceN_add (a b : Nat) (s t : St) (h : advanceN a s = .next t) :
    advanceN (a + b) s = advanceN b t := by
  -- One pass at a time, from any state.
  induction a generalizing s with
  | zero =>
    -- No pass: the state is the one the rest starts from.
    simp [advanceN] at h
    subst h
    simp
  | succ a ih =>
    -- The first pass, then the rest by the same argument.
    rw [Nat.succ_add]
    simp only [advanceN] at h ⊢
    cases hs : step s with
    | next u => rw [hs] at h; exact ih u h
    | done r c => rw [hs] at h; cases h
    | fail w => rw [hs] at h; cases h

/-- A finished walk stays finished, however many passes more it is given. -/
theorem advanceN_done (a b : Nat) (s : St) (r : List Token) (c : Nat)
    (h : advanceN a s = .done r c) : advanceN (a + b) s = .done r c := by
  -- One pass at a time, from any state.
  induction a generalizing s with
  -- No pass never finishes a walk.
  | zero => simp [advanceN] at h
  | succ a ih =>
    -- The first pass, then the rest by the same argument.
    rw [Nat.succ_add]
    simp only [advanceN] at h ⊢
    cases hs : step s with
    | next u => rw [hs] at h; exact ih u h
    | done r' c' => rw [hs] at h; exact h
    | fail w => rw [hs] at h; cases h

/-- What a list of tokens is charged splits at any point. -/
theorem costOf_append (a b : List Token) : costOf (a ++ b) = costOf a + costOf b := by
  -- Token by token from the front.
  induction a with
  -- Nothing in front: the second list's charge.
  | nil => simp [costOf]
  -- One token's charge, then the rest's.
  | cons token rest ih =>
    cases token <;> simp [costOf, ih] <;> omega

/-- What a list of tokens weighs splits at any point. -/
theorem bytesOf_append (a b : List Token) : bytesOf (a ++ b) = bytesOf a + bytesOf b := by
  -- Token by token from the front.
  induction a with
  -- Nothing in front: the second list's bytes.
  | nil => simp [bytesOf]
  -- One token's bytes, then the rest's.
  | cons token rest ih => simp [bytesOf, ih]; omega

mutual
/-- Promise: with one item due, the walk steps over exactly one value's tokens,
one pass a token, charges what they are charged, and leaves the stack it was
given as it was: a definite value of any depth needs none of it. -/
theorem item_steps (v : Item) (k : Nat) (stack : List Count) (rest : List Token)
    (cost : Nat) :
    advanceN v.enc.length ⟨.fin (k + 1), stack, v.enc ++ rest, cost⟩ =
      .next ⟨.fin k, stack, rest, cost + costOf v.enc⟩ := by
  match v with
  | .atom kind value =>
    -- One head, which adds nothing to the count.
    have major : kind.major ≠ 4 ∧ kind.major ≠ 5 ∧ kind.major ≠ 6 := by
      cases kind <;> simp [Atom.major]
    simp [Item.enc, advanceN, step, consume, grow, major, costOf]
  | .bytes payload =>
    -- One head, charged its bytes.
    simp [Item.enc, advanceN, step, consume, grow, costOf]
  | .text payload =>
    -- One head, charged its bytes.
    simp [Item.enc, advanceN, step, consume, grow, costOf]
  | .arr items =>
    -- The head adds the list's values, which are then stepped over in turn.
    have tail := items_steps items k stack rest (cost + charge 4 items.len)
    simp only [Item.enc, List.length_cons, List.cons_append]
    simp only [advanceN, step, consume, grow, if_pos, Count.add]
    simp [tail, costOf]
    omega
  | .map pairs =>
    -- The head adds the map's keys and values, stepped over in turn.
    have tail := pairs_steps pairs k stack rest (cost + charge 5 pairs.len)
    simp only [Item.enc, List.length_cons, List.cons_append]
    simp only [advanceN, step, consume, grow, Count.add]
    simp [tail, costOf]
    omega
  | .tag number inner =>
    -- The head adds the one value it names.
    have tail := item_steps inner k stack rest (cost + charge 6 number)
    simp only [Item.enc, List.length_cons, List.cons_append]
    simp only [advanceN, step, consume, grow, Count.add]
    simp [tail, costOf]
    omega

/-- Promise: with a list's values due, the walk steps over all of them. -/
theorem items_steps (items : Items) (k : Nat) (stack : List Count) (rest : List Token)
    (cost : Nat) :
    advanceN items.enc.length ⟨.fin (k + items.len), stack, items.enc ++ rest, cost⟩ =
      .next ⟨.fin k, stack, rest, cost + costOf items.enc⟩ := by
  match items with
  | .nil =>
    -- Nothing due, nothing read.
    simp [Items.enc, Items.len, advanceN, costOf]
  | .cons head tail =>
    -- The first value, from one more than the rest, then the rest.
    have first := item_steps head (k + tail.len) stack (tail.enc ++ rest) cost
    have others := items_steps tail k stack rest (cost + costOf head.enc)
    have count : k + (tail.len + 1) = k + tail.len + 1 := by omega
    simp only [Items.enc, Items.len, List.length_append, List.append_assoc, count]
    rw [advanceN_add _ _ _ _ first, others, costOf_append]
    simp [Nat.add_assoc]

/-- Promise: with a map's keys and values due, the walk steps over all of them,
each key before its value. -/
theorem pairs_steps (pairs : Pairs) (k : Nat) (stack : List Count) (rest : List Token)
    (cost : Nat) :
    advanceN pairs.enc.length ⟨.fin (k + 2 * pairs.len), stack, pairs.enc ++ rest, cost⟩ =
      .next ⟨.fin k, stack, rest, cost + costOf pairs.enc⟩ := by
  match pairs with
  | .nil =>
    -- Nothing due, nothing read.
    simp [Pairs.enc, Pairs.len, advanceN, costOf]
  | .cons key value tail =>
    -- The key, the value, then the rest.
    have first := item_steps key (k + 2 * tail.len + 1) stack
      (value.enc ++ (tail.enc ++ rest)) cost
    have second := item_steps value (k + 2 * tail.len) stack (tail.enc ++ rest)
      (cost + costOf key.enc)
    have others := pairs_steps tail k stack rest
      (cost + costOf key.enc + costOf value.enc)
    have count : k + 2 * (tail.len + 1) = k + 2 * tail.len + 1 + 1 := by omega
    simp only [Pairs.enc, Pairs.len, List.length_append, List.append_assoc, count]
    rw [advanceN_add _ _ _ _ first, advanceN_add _ _ _ _ second, others,
      costOf_append, costOf_append]
    simp [Nat.add_assoc]
end

/-- Promise: the walk over a value followed by anything answers exactly what
follows the value, and the value's charge: it never stops inside a value, and
never runs past one into the next. -/
theorem crawl_item (v : Item) (rest : List Token) :
    crawl (v.enc ++ rest) = .done rest (costOf v.enc) := by
  -- The value's tokens take one pass each; one more finds nothing left.
  have steps := item_steps v 0 [] rest 0
  have fuel : 2 * (v.enc ++ rest).length + 2 =
      v.enc.length + (1 + (v.enc.length + 2 * rest.length + 1)) := by
    simp [List.length_append]; omega
  unfold crawl
  rw [fuel, advanceN_add _ _ _ _ steps]
  -- The pass after the value finds nothing due and no level open.
  apply advanceN_done 1
  simp [advanceN, step]

/-! ## A map's scan finds its marker -/

/-- The `$dbk` key's bytes. -/
def dbkKey : List Nat := [36, 100, 98, 107]

/-- What a map's keys say about its kind (`Named`). -/
inductive Named where
  -- A `$dbk` key is there.
  | kind
  -- No `$dbk` key was seen.
  | none
  -- An indefinite value nests past what the walk follows.
  | unscannable
  deriving DecidableEq, Repr

/-- What a walk that stopped says to the scan: too deep is its own answer, and
anything else names no kind (`names_kind`). -/
def stopped : Out → Named
  -- Nested past the fixed array.
  | .fail .tooDeep => .unscannable
  -- Anything else the scan cannot follow is a payload's.
  | _ => .none

/-- The scan over a definite map's pairs, `n` of them left (`scan_pairs`). -/
def scanPairs : Nat → List Token → Named
  -- Every pair scanned, none named a kind.
  | 0, _ => .none
  | n + 1, tokens =>
    match tokens with
    -- A break where a key should be: no kind.
    | .brk :: _ => .none
    -- A text key: named before its value is stepped over.
    | .head 3 _ key :: after =>
      if key = dbkKey then .kind
      else
        match crawl after with
        | .done rest _ => scanPairs n rest
        | other => stopped other
    -- Any other key, an indefinite list or string among them, whose head the
    -- Rust scan cannot read as definite text: it and its value are stepped over.
    | tokens =>
      match crawl tokens with
      | .done afterKey _ =>
        match crawl afterKey with
        | .done rest _ => scanPairs n rest
        | other => stopped other
      | other => stopped other

/-- What a block's tokens say about its kind: a definite map is scanned; an
indefinite one is `names_kind`'s too, and not modelled here. -/
def namesKind : List Token → Named
  -- A definite map's pairs.
  | .head 5 n _ :: rest => scanPairs n rest
  -- Anything else names no kind here.
  | _ => .none

/-- Whether no key among a map's pairs is the `$dbk` key. -/
def Pairs.noDbk : Pairs → Prop
  -- No pairs, no marker.
  | .nil => True
  -- This key is not the marker, and neither is any after it.
  | .cons key _ tail => key ≠ .text dbkKey ∧ tail.noDbk

/-- Two maps' pairs, one after the other. -/
def Pairs.append : Pairs → Pairs → Pairs
  -- Nothing before: the second.
  | .nil, later => later
  -- One pair, then the rest and the second.
  | .cons key value tail, later => .cons key value (tail.append later)

theorem Pairs.len_append (a b : Pairs) : (a.append b).len = a.len + b.len := by
  -- Pair by pair from the front.
  match a with
  -- Nothing in front: the second map's count.
  | .nil => simp [Pairs.append, Pairs.len]
  -- One pair more than the rest.
  | .cons key value tail =>
    simp [Pairs.append, Pairs.len, Pairs.len_append tail b]; omega

theorem Pairs.enc_append (a b : Pairs) : (a.append b).enc = a.enc ++ b.enc := by
  -- Pair by pair from the front.
  match a with
  -- Nothing in front: the second map's tokens.
  | .nil => simp [Pairs.append, Pairs.enc]
  -- One pair's tokens, then the rest's.
  | .cons key value tail => simp [Pairs.append, Pairs.enc, Pairs.enc_append tail b]

/-- The scan steps over one pair whose key is not the marker, whatever the key's
type and the value's depth, and goes on with the pairs after it. -/
theorem scan_skips_pair (key value : Item) (n : Nat) (rest : List Token)
    (notDbk : key ≠ .text dbkKey) :
    scanPairs (n + 1) (key.enc ++ value.enc ++ rest) = scanPairs n rest := by
  -- The value is stepped over exactly, by `crawl_item`, after the key.
  have overValue := crawl_item value rest
  cases key with
  | text payload =>
    -- A text key that is not the marker: its value is stepped over.
    have other : payload ≠ dbkKey := fun same => notDbk (by rw [same])
    simp [Item.enc, scanPairs, other, overValue]
  | atom kind number =>
    -- Any other key: it and its value are stepped over.
    have overKey := crawl_item (.atom kind number) (value.enc ++ rest)
    have major : kind.major ≠ 3 := by cases kind <;> simp [Atom.major]
    simp only [Item.enc, List.singleton_append, List.append_assoc] at overKey ⊢
    simp [scanPairs, major, overKey, overValue]
  | bytes payload =>
    -- A key that is not text: it and its value are stepped over.
    have overKey := crawl_item (.bytes payload) (value.enc ++ rest)
    simp only [Item.enc, List.singleton_append, List.append_assoc] at overKey ⊢
    simp [scanPairs, overKey, overValue]
  | arr items =>
    -- A key that is not text: it and its value are stepped over.
    have overKey := crawl_item (.arr items) (value.enc ++ rest)
    simp only [Item.enc, List.cons_append, List.append_assoc] at overKey ⊢
    simp [scanPairs, overKey, overValue]
  | map pairs =>
    -- A key that is not text: it and its value are stepped over.
    have overKey := crawl_item (.map pairs) (value.enc ++ rest)
    simp only [Item.enc, List.cons_append, List.append_assoc] at overKey ⊢
    simp [scanPairs, overKey, overValue]
  | tag number inner =>
    -- A key that is not text: it and its value are stepped over.
    have overKey := crawl_item (.tag number inner) (value.enc ++ rest)
    simp only [Item.enc, List.cons_append, List.append_assoc] at overKey ⊢
    simp [scanPairs, overKey, overValue]

/-- Promise: the scan finds a `$dbk` key wherever it sits among a map's pairs,
every pair before it stepped over exactly, whatever their keys and the depth of
their values. -/
theorem scan_finds_marker (before : Pairs) (value : Item) (after : Pairs)
    (noDbk : before.noDbk) (n : Nat) (rest : List Token) :
    scanPairs (before.len + (n + 1))
      (before.enc ++ ((Item.text dbkKey).enc ++ rest)) = .kind := by
  match before with
  | .nil =>
    -- The marker is the next key.
    simp [Pairs.len, Pairs.enc, Item.enc, scanPairs]
  | .cons key v tail =>
    -- One pair that is not the marker, then the rest.
    simp only [Pairs.noDbk] at noDbk
    have count : tail.len + 1 + (n + 1) = (tail.len + (n + 1)) + 1 := by omega
    have later := scan_finds_marker tail value after noDbk.2 n rest
    have skip := scan_skips_pair key v (tail.len + (n + 1))
      (tail.enc ++ ((Item.text dbkKey).enc ++ rest)) noDbk.1
    simp only [Pairs.len, Pairs.enc, count, List.append_assoc] at skip ⊢
    rw [skip]
    exact later

/-- Promise: a map naming `$dbk` anywhere names a kind. -/
theorem namesKind_map (before : Pairs) (value : Item) (after : Pairs)
    (noDbk : before.noDbk) :
    namesKind (Item.map (before.append (.cons (.text dbkKey) value after))).enc =
      .kind := by
  -- The map's head says how many pairs follow; the scan reaches the marker.
  have found := scan_finds_marker before value after noDbk after.len
    (value.enc ++ after.enc)
  simp only [Item.enc, namesKind, Pairs.len_append, Pairs.len, Pairs.enc_append,
    Pairs.enc, List.append_assoc] at found ⊢
  simpa [List.append_assoc] using found

/-- Promise: a map with no `$dbk` key names none: every pair is stepped over and
the scan runs out of pairs. -/
theorem scan_without_marker (pairs : Pairs) (noDbk : pairs.noDbk) (rest : List Token) :
    scanPairs pairs.len (pairs.enc ++ rest) = .none := by
  match pairs with
  -- No pairs left: no kind.
  | .nil => simp [Pairs.len, scanPairs]
  | .cons key v tail =>
    -- One pair that is not the marker, then the rest.
    simp only [Pairs.noDbk] at noDbk
    have skip := scan_skips_pair key v tail.len (tail.enc ++ rest) noDbk.1
    simp only [Pairs.len, Pairs.enc, List.append_assoc] at skip ⊢
    rw [skip]
    exact scan_without_marker tail noDbk.2 rest

-- An example: `{[_ ]: 0, "$dbk": "doc"}`, an indefinite empty list as the
-- first key: the scan steps over it and its value and finds the marker.
example :
    namesKind [.head 5 2 [], .indefOpen 4, .brk, .head 0 0 [], .head 3 4 dbkKey,
      .head 3 3 [100, 111, 99]] = .kind := by
  -- The walk closes the list at its break, steps over the `0`, then reads `$dbk`.
  rfl

/-! ## The budget -/

/-- A head's number takes at least its one byte. -/
theorem headLen_pos (value : Nat) : 1 ≤ headLen value := by
  -- Every width CBOR gives a head is at least one.
  unfold headLen
  split
  · omega
  · split
    · omega
    · split
      · omega
      · split <;> omega

/-- The most one byte on the wire is charged: a slot, an internal node for a
map's head, and a tenth of a node more, which the pairs' slack pays. -/
def perByte : Nat := 1680

/-- What each item leaves unspent of its bytes' worth, which pays for a fifth
of a node for each pair of the map holding it: two items a pair. -/
def slack : Nat := 144

/-- A map's nodes are at most one internal node and a fifth of one a pair. -/
theorem mapNodes_le (n : Nat) : mapNodes n ≤ mapInternal + 288 * n := by
  -- Empty, one leaf, or a node for every five entries and the root.
  unfold mapNodes mapLeaf mapInternal
  split
  · omega
  · split
    · omega
    · have fifth : n / 5 * 1440 ≤ 288 * n := by omega
      rw [Nat.add_mul]
      omega

mutual
/-- Promise: no value is charged more than 1,680 bytes for each byte it takes on
the wire: every item takes at least one byte of its own plus a string's bytes,
and is charged one slot plus those bytes, and a map its nodes, which its head's
byte and its pairs' slack pay for. Each item leaves `slack` unspent. -/
theorem item_cost_le_bytes (v : Item) :
    costOf v.enc + slack ≤ perByte * bytesOf v.enc := by
  match v with
  | .atom kind value =>
    -- One head, charged one slot, taking at least a byte.
    have wide := headLen_pos value
    have major : ¬(kind.major = 2 ∨ kind.major = 3) := by cases kind <;> simp [Atom.major]
    have notMap : kind.major ≠ 5 := by cases kind <;> simp [Atom.major]
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, major, notMap, itemBytes,
      slack, perByte]
    omega
  | .bytes payload =>
    -- One head, charged a slot and its bytes, taking a byte and its bytes.
    have wide := headLen_pos payload.length
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, itemBytes, slack, perByte]
    omega
  | .text payload =>
    -- The same, for text.
    have wide := headLen_pos payload.length
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, itemBytes, slack, perByte]
    omega
  | .arr items =>
    -- The list's head, then its values.
    have wide := headLen_pos items.len
    have inner := items_cost_le_bytes items
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, itemBytes, slack,
      perByte] at inner ⊢
    omega
  | .map pairs =>
    -- The map's head and its nodes, then its pairs, whose slack pays a fifth of
    -- a node each.
    have wide := headLen_pos pairs.len
    have nodes := mapNodes_le pairs.len
    have inner := pairs_cost_le_bytes pairs
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, itemBytes, slack, perByte,
      mapInternal] at inner nodes ⊢
    omega
  | .tag number inner =>
    -- The tag's head, then its value.
    have wide := headLen_pos number
    have named := item_cost_le_bytes inner
    simp [Item.enc, costOf, bytesOf, Token.bytes, charge, itemBytes, slack,
      perByte] at named ⊢
    omega

/-- The same for a list's values, each leaving its slack. -/
theorem items_cost_le_bytes (items : Items) :
    costOf items.enc + slack * items.len ≤ perByte * bytesOf items.enc := by
  match items with
  -- Nothing is charged nothing.
  | .nil => simp [Items.enc, Items.len, costOf, bytesOf]
  | .cons head tail =>
    -- The first value, then the rest.
    have first := item_cost_le_bytes head
    have others := items_cost_le_bytes tail
    simp only [Items.enc, Items.len, costOf_append, bytesOf_append, slack,
      perByte] at first others ⊢
    omega

/-- The same for a map's pairs, each key and value leaving its slack. -/
theorem pairs_cost_le_bytes (pairs : Pairs) :
    costOf pairs.enc + 2 * slack * pairs.len ≤ perByte * bytesOf pairs.enc := by
  match pairs with
  -- Nothing is charged nothing.
  | .nil => simp [Pairs.enc, Pairs.len, costOf, bytesOf]
  | .cons key value tail =>
    -- The key, its value, then the rest.
    have first := item_cost_le_bytes key
    have second := item_cost_le_bytes value
    have others := pairs_cost_le_bytes tail
    simp only [Pairs.enc, Pairs.len, costOf_append, bytesOf_append, slack,
      perByte] at first second others ⊢
    omega
end

/-- Whether a record may be decoded. -/
inductive Verdict where
  -- Its charge is within the budget, or the walk cannot follow it and the
  -- decoder that follows says why.
  | admit
  -- Its charge is over the budget: `RecordTooLarge`.
  | refuse
  deriving DecidableEq, Repr

/-- The budget's check on a record's tokens (`check`): the walk's charge
against `maxDecode`. Tokens the walk cannot follow are not refused here. -/
def check (tokens : List Token) : Verdict :=
  match crawl tokens with
  -- Charged over the budget: refused before anything is built.
  | .done _ cost => if cost > maxDecode then .refuse else .admit
  -- The decoder that follows refuses what the walk could not follow.
  | _ => .admit

/-- Promise: a record is admitted exactly when what its items are charged is
within the budget. -/
theorem check_item (v : Item) : check v.enc = .admit ↔ costOf v.enc ≤ maxDecode := by
  -- The walk steps over the whole record and answers its charge.
  have walked := crawl_item v []
  simp only [List.append_nil] at walked
  unfold check
  rw [walked]
  by_cases over : costOf v.enc > maxDecode <;> simp [over] <;> omega

/-- Promise: a record of at most 19,972 bytes is never refused for its size:
1,680 bytes for each of them is within the 32 MiB budget. -/
theorem small_record_admitted (v : Item) (small : bytesOf v.enc ≤ 19972) :
    check v.enc = .admit := by
  -- Its charge is at most 1,680 bytes a byte, which is under the budget.
  have bound := item_cost_le_bytes v
  rw [check_item]
  simp only [perByte, slack, maxDecode] at bound ⊢
  omega

/-- The writer's test before it writes a record (`ArchiveWriter::header`,
`ArchiveWriter::record`): the reader's own check. -/
def writerAccepts (v : Item) : Prop := check v.enc = .admit

/-- The reader's test before it decodes a record (`decode_record`). -/
def readerAdmits (v : Item) : Prop := check v.enc = .admit

/-- Promise: a record the writer wrote is one the reader admits: both weigh it
with the one check. -/
theorem written_is_admitted (v : Item) (written : writerAccepts v) : readerAdmits v :=
  -- One check, one answer.
  written

/-! ## The walk's fixed stack -/

/-- Promise: one pass of the walk never takes it past `maxNesting` open
indefinite values: Rust's fixed array is never overrun. -/
theorem step_stack_bounded (s t : St) (bounded : s.stack.length ≤ maxNesting)
    (moved : step s = .next t) : t.stack.length ≤ maxNesting := by
  -- Every way a pass can go on keeps the stack, pops it, or pushes onto one
  -- with room.
  unfold step at moved
  split at moved
  -- Nothing left here: the walk ends, or pops one level.
  · split at moved
    · cases moved
    · cases moved; simp_all; omega
  -- An item due: the token decides.
  all_goals
    unfold consume at moved
    split at moved
    -- Cut short: the walk stops.
    · cases moved
    -- A break pops one level, or stops outside any.
    · split at moved
      · cases moved
      · cases moved; simp_all; omega
    -- An opener: a string keeps the stack; a list or map pushes only with room.
    · split at moved
      · split at moved
        · cases moved; simp_all
        · cases moved
      · split at moved
        · split at moved
          · cases moved
          · cases moved; simp_all; omega
        · cases moved
    -- A head keeps the stack.
    · cases moved; simp_all

/-- Promise: however many passes the walk takes, its stack stays within
`maxNesting`. -/
theorem stack_bounded (n : Nat) (s t : St) (bounded : s.stack.length ≤ maxNesting)
    (moved : advanceN n s = .next t) : t.stack.length ≤ maxNesting := by
  -- One pass at a time.
  induction n generalizing s with
  -- No pass: the state it started in.
  | zero => simp [advanceN] at moved; subst moved; exact bounded
  -- One pass keeps the bound, then the rest by the same argument.
  | succ n ih =>
    simp only [advanceN] at moved
    cases passed : step s with
    | next u =>
      rw [passed] at moved
      exact ih u (step_stack_bounded s u bounded passed) moved
    | done r c => rw [passed] at moved; cases moved
    | fail w => rw [passed] at moved; cases moved

/-- Promise: with the fixed array full, one more indefinite list or map is
refused as too deep, not followed. -/
theorem too_deep (s : St) (full : s.stack.length = maxNesting) (major : Nat)
    (container : major = 4 ∨ major = 5) (after : List Token)
    (next : s.rest = .indefOpen major :: after) (due : s.left ≠ .fin 0) :
    step s = .fail .tooDeep := by
  -- An item is due, the opener is read, and the array has no room.
  have notString : ¬(major = 2 ∨ major = 3) := by omega
  unfold step
  split
  -- Nothing due is ruled out.
  · contradiction
  -- An item due meets the opener with the array full.
  all_goals simp [consume, next, notString, container, full]

-- An example: 128 nested indefinite lists are followed to their end. The
-- walk's loop runs a few hundred passes, past the elaborator's default depth.
set_option maxRecDepth 100000 in
example :
    crawl (List.replicate 128 (.indefOpen 4) ++ List.replicate 128 .brk) =
      .done [] 0 := by
  -- The walk opens each level, then closes each at its break.
  rfl

-- An example: one level more is refused as too deep.
set_option maxRecDepth 100000 in
example :
    crawl (List.replicate 129 (.indefOpen 4) ++ List.replicate 129 .brk) =
      .fail .tooDeep := by
  -- The 129th opener finds the fixed array full.
  rfl

end BackupRecordWalk
