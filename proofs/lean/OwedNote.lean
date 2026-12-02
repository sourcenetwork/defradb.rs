/-!
# OwedNote: an owed item and its log position read back as written

The story, in plain words. A write that owes work leaves a note in the
target's log: one entry holding the item it owes, such as a document's short
id, as eight big-endian bytes. The log gives each entry the next position,
written at the end of the entry's key as twenty decimal digits. The drain
reads both back: the item to know what to work on, the position to know what
to truncate once the work is done.

What must never happen:
* an item reads back as another item (`item_itemBytes`), so the drain works
  on the wrong document and leaves the right one owed;
* an entry of the wrong size is read as an item instead of refused
  (`item_wrong_length`);
* a position reads back as another position (`position_digits`), so the
  drain truncates entries it never planned.

Bytes and digits are modelled as natural numbers below 256 and below 10.

Rust anchors: `item_bytes`, `item` and `position` in
`crates/database/db/src/owed/log.rs`.
-/

namespace OwedNote

-- `n` as `width` big-endian base-`b` digits, most significant first.
def digits (b : Nat) : Nat → Nat → List Nat
  -- No width left: no digits.
  | 0, _ => []
  -- The higher digits, then the lowest one.
  | width + 1, n => digits b width (n / b) ++ [n % b]

-- Read big-endian base-`b` digits back as a number.
def parse (b : Nat) (ds : List Nat) : Nat :=
  -- Shift left one digit and add the next.
  ds.foldl (fun acc d => acc * b + d) 0

-- Reading one more digit at the end shifts and adds it.
theorem parse_snoc (b : Nat) (ds : List Nat) (d : Nat) :
    parse b (ds ++ [d]) = parse b ds * b + d := by
  -- A fold over an append is the fold of the tail after the fold of the head.
  simp [parse, List.foldl_append]

-- There are exactly `width` digits.
theorem digits_length (b width n : Nat) : (digits b width n).length = width := by
  -- One digit per step of the width.
  induction width generalizing n with
  -- No width: no digits, by definition.
  | zero => rfl
  -- One more step: one more digit after the others.
  | succ w ih => simp [digits, ih]

-- Promise: digits read back as the number, reduced to what the width holds.
theorem parse_digits (b width n : Nat) :
    parse b (digits b width n) = n % b ^ width := by
  -- One digit at a time, from the lowest.
  induction width generalizing n with
  -- No width.
  | zero =>
    -- No digits read as zero, and anything modulo one is zero.
    simp [digits, parse, Nat.mod_one]
  -- One more digit than a width that already reads back.
  | succ w ih =>
    -- Peel the lowest digit, then use what holds for the rest.
    rw [digits, parse_snoc, ih (n / b), Nat.pow_succ, Nat.mul_comm (b ^ w) b, Nat.mod_mul]
    -- What is left: shifting the higher digits back up and adding the lowest.
    rw [Nat.mul_comm (n / b % b ^ w) b, Nat.add_comm]

-- `item_bytes`: an item as eight big-endian bytes.
def itemBytes (n : Nat) : List Nat := digits 256 8 n

-- `item`: exactly eight bytes read as an item, anything else refused.
def item (bytes : List Nat) : Option Nat :=
  -- Eight bytes: the item; any other size: not an item.
  if bytes.length = 8 then some (parse 256 bytes) else none

-- Promise: every item a `u64` can hold reads back as itself.
theorem item_itemBytes (n : Nat) (h : n < 256 ^ 8) : item (itemBytes n) = some n := by
  -- The entry has eight bytes, which read back as the item.
  simp [item, itemBytes, digits_length, parse_digits 256 8 n, Nat.mod_eq_of_lt h]

-- Promise: an entry of any other size is refused.
theorem item_wrong_length (bytes : List Nat) (h : bytes.length ≠ 8) : item bytes = none := by
  -- The size check fails.
  simp [item, h]

-- Promise: two items with the same entry are the same item.
theorem itemBytes_injective (m n : Nat) (hm : m < 256 ^ 8) (hn : n < 256 ^ 8)
    -- Given equal entries,
    (h : itemBytes m = itemBytes n) :
    -- the items are equal.
    m = n := by
  -- Both read back as themselves, from the same bytes.
  have hm' := item_itemBytes m hm
  -- The same for the other item.
  have hn' := item_itemBytes n hn
  -- The first entry is the second one,
  rw [h] at hm'
  -- so both items read from the same bytes,
  rw [hm'] at hn'
  -- and two equal answers hold equal items.
  exact Option.some.inj hn'

-- `position`: the last twenty digits of an entry key, or nothing for a key
-- too short to end in them.
def position (key : List Nat) : Option Nat :=
  -- Long enough: read the last twenty digits; too short: no position.
  if 20 ≤ key.length then some (parse 10 (key.drop (key.length - 20))) else none

-- Promise: a key that ends in a position's twenty digits reads back as that
-- position, whatever comes before them.
theorem position_digits (pre : List Nat) (n : Nat) (h : n < 10 ^ 20) :
    position (pre ++ digits 10 20 n) = some n := by
  -- The key is long enough, and its last twenty digits are the position's.
  have hlen : (pre ++ digits 10 20 n).length = pre.length + 20 := by
    simp [digits_length]
  -- Dropping all but the last twenty leaves exactly the digits.
  have hdrop : (pre ++ digits 10 20 n).drop (pre.length + 20 - 20) = digits 10 20 n := by
    simp
  -- They read back as the position.
  simp only [position, hlen, Nat.le_add_left, if_true]
  rw [hdrop, parse_digits 10 20 n, Nat.mod_eq_of_lt h]

end OwedNote
