/-!
# OrphanMarker.Value: a to-merge mark reads back as the time it holds

The story, in plain words. When a node stores a block a peer sent it, it
writes a to-merge mark beside the block. The mark's value is the time the
block was fetched: eight bytes, the unix seconds, most significant first.
A block a block backup import stores writes a nine-byte mark instead: the
same eight time bytes followed by the tag byte 1, so the import's sweep can
tell it from a peer's fetch. Go DefraDB writes a single byte, 0xff, with no
time in it, and so did older defradb.rs builds; Go only checks that a mark is
there. The orphan sweep reads the time to tell a fetch still in flight from
an abandoned one.

What must never happen:
* a time comes back different from the one written (`time_value`,
  `time_import_value`);
* a mark with no time, such as the older 0xff byte or a nine-byte mark with
  another tag, is read as having a time (`time_short`, `time_long`,
  `time_other_tag`, `time_legacy`), since the sweep must leave such a block
  alone.

Bytes are modelled as natural numbers below 256 and times as naturals below
2^64.

Rust anchors: `marker_value`, `import_marker_value`, `marker_time` in
`crates/engine/storage/src/stores/blockstore.rs`.
-/

namespace OrphanMarker

-- The base of one byte.
def B : Nat := 256

-- The tag after the time of a mark a block backup import wrote: the block
-- is the import's to merge until a peer's merge takes it
-- (`defra.backup.car.import.local`).
def IMPORTED : Nat := 1

-- A time as eight big-endian bytes, as `u64::to_be_bytes` writes it: the
-- byte for 256^7 first, the byte for 256^0 last.
def value (t : Nat) : List Nat :=
  [t / B ^ 7 % B, t / B ^ 6 % B, t / B ^ 5 % B, t / B ^ 4 % B,
   t / B ^ 3 % B, t / B ^ 2 % B, t / B % B, t % B]

-- An import's mark: the same eight time bytes followed by the tag 1, as
-- `import_marker_value` writes it.
def importValue (t : Nat) : List Nat :=
  value t ++ [IMPORTED]

-- Combine eight bytes, most significant first, into the time they hold.
def unpack (a b c d e f g h : Nat) : Nat :=
  (((((((a * B + b) * B + c) * B + d) * B + e) * B + f) * B + g) * B + h)

-- Read a mark as `marker_time` does: eight bytes give the time they hold;
-- nine bytes ending in the import tag give the first eight; any other
-- length or tag gives no time.
def time : List Nat → Option Nat
  -- Eight bytes: combine them, most significant first.
  | [a, b, c, d, e, f, g, h] => some (unpack a b c d e f g h)
  -- Nine bytes ending in the import tag: the first eight are the time.
  | [a, b, c, d, e, f, g, h, tag] =>
      if tag = IMPORTED then some (unpack a b c d e f g h) else none
  -- anything else carries no time.
  | _ => none

-- A time written as a mark reads back unchanged.
theorem time_value (t : Nat) (h : t < B ^ 8) : time (value t) = some t := by
  simp only [value, time, unpack, B, Option.some.injEq] at *
  omega

-- A time written as an import's mark reads back unchanged too.
theorem time_import_value (t : Nat) (h : t < B ^ 8) :
    time (importValue t) = some t := by
  -- The import mark is the eight time bytes and the tag; unfolding all of
  -- it gives the nine-element list the nine-byte branch reads.
  simp only [importValue, IMPORTED, value, time, List.cons_append, List.nil_append,
    ↓reduceIte, Option.some.injEq, unpack, B] at *
  omega

-- A mark shorter than eight bytes has no time.
theorem time_short (bytes : List Nat) (h : bytes.length < 8) : time bytes = none := by
  -- Every list of length below eight is one of the patterns the last case
  -- of `time` catches.
  match bytes, h with
  | [], _ => rfl
  | [_], _ => rfl
  | [_, _], _ => rfl
  | [_, _, _], _ => rfl
  | [_, _, _, _], _ => rfl
  | [_, _, _, _, _], _ => rfl
  | [_, _, _, _, _, _], _ => rfl
  | [_, _, _, _, _, _, _], _ => rfl

-- A mark longer than nine bytes has no time.
theorem time_long (bytes : List Nat) (h : 9 < bytes.length) : time bytes = none := by
  -- A list longer than nine starts with ten elements, which no case of
  -- `time` but the last matches.
  match bytes, h with
  | _ :: _ :: _ :: _ :: _ :: _ :: _ :: _ :: _ :: _ :: _, _ => rfl

-- A nine-byte mark whose last byte is not the import tag has no time.
theorem time_other_tag (a b c d e f g h tag : Nat) (hne : tag ≠ IMPORTED) :
    time [a, b, c, d, e, f, g, h, tag] = none := by
  -- The nine-byte branch asks for the tag to be 1; this one is not.
  simp [time, hne]

-- The older single 0xff byte has no time, so the sweep leaves its block.
theorem time_legacy : time [255] = none := rfl

end OrphanMarker
