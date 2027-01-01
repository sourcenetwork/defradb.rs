/-!
# ViewGenerationRecord: the first byte of a view's generation record reads back as written

The story, in plain words. A node keeps one small record per view, the key
`h/vg/`. It says which build of the view queries read, which build is running,
and a few yes-or-no facts: whether the view was truncated, whether it owes a build
all the same, whether each build is filled from peers, and whether
the view still runs live until its first stored output is built. The yes-or-no
facts, and whether each of the two builds is there at all, are packed in the
record's first byte, one bit each. The rest of the record is the builds
themselves.

Who acts: a writer, which packs seven facts in the byte, and a reader, which
unpacks them. What can happen: any mix of the seven facts, and a byte a newer
version wrote that uses the eighth bit. What must never happen: two different
mixes share a byte, a fact reads back changed, or the unknown eighth bit is
dropped without an error.

What is promised:
- every mix of facts reads back exactly (`decode_encode`);
- two different mixes never share a byte (`encode_injective`);
- a byte with the unknown bit is refused, and every other byte is read
  (`decode_none_iff`);
- a record from before the seventh fact existed reads as a view that does not
  run live, with every other fact unchanged (`old_record_not_live`);
- as a RED check, giving the seventh fact the sixth one's bit would make two
  different mixes share a byte (`red_shared_bit`).

Code it models: `crates/database/views/src/generation/record.rs`, the constants
`SERVING` to `LIVE_UNTIL_BUILT` and `KNOWN`, and the flags byte of
`GenerationRecord::encode` and `GenerationRecord::decode`. What follows the byte, each
generation's ID, version ID and sources, is not modelled here; the record's round trip is
tested in `crates/database/views/tests/generation.rs`.
-/

namespace ViewGenerationRecord

-- The seven facts the byte holds.
structure Flags where
  -- A build is served to queries.
  serving : Bool
  -- A build is running.
  building : Bool
  -- The view was truncated.
  truncated : Bool
  -- It was truncated, and it owes a build all the same.
  buildOwed : Bool
  -- The served build was filled from peers.
  servingViewOnly : Bool
  -- The running build is filled from peers.
  buildingViewOnly : Bool
  -- The view runs live until a build completes.
  liveUntilBuilt : Bool
  -- Two mixes can be compared for equality.
  deriving DecidableEq

-- The value a fact adds to the byte: its bit when it holds, nothing otherwise.
def bit (holds : Bool) (value : Nat) : Nat := if holds then value else 0

-- The writer: each fact has a bit of its own, from 1 to 64.
def encode (f : Flags) : Nat :=
  -- The first four facts, as the code's shifts 0 to 3.
  bit f.serving 1 + bit f.building 2 + bit f.truncated 4 + bit f.buildOwed 8
    -- The last three, as the code's shifts 4 to 6.
    + bit f.servingViewOnly 16 + bit f.buildingViewOnly 32 + bit f.liveUntilBuilt 64

-- Whether the bit worth `value` is set in `byte`.
def has (byte value : Nat) : Bool := byte / value % 2 == 1

-- The reader: a byte with the eighth bit is refused, any other gives its facts.
def decode (byte : Nat) : Option Flags :=
  -- 128 is the first value that needs the unknown eighth bit.
  if byte < 128 then
    -- Each fact is read from its own bit.
    some ⟨has byte 1, has byte 2, has byte 4, has byte 8, has byte 16, has byte 32, has byte 64⟩
  -- The eighth bit is set, and nobody here knows what it means.
  else none

-- Promise: whatever facts are written, the same facts are read.
theorem decode_encode (f : Flags) : decode (encode f) = some f := by
  -- Take the mix apart into its seven facts.
  obtain ⟨a, b, c, d, e, g, h⟩ := f
  -- Try both values of each fact: every one of the 128 mixes computes.
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases g <;> cases h <;> rfl

-- Promise: two mixes that share a byte are the same mix.
theorem encode_injective (f g : Flags) (same : encode f = encode g) : f = g := by
  -- Reading the shared byte gives both mixes, so they are one.
  have read := decode_encode f
  -- Read the other mix's byte instead, as it is the same byte.
  rw [same, decode_encode g] at read
  -- Both answers are the same answer.
  exact (Option.some.inj read).symm

-- Promise: a byte is refused exactly when it has the unknown eighth bit.
theorem decode_none_iff (byte : Nat) : decode byte = none ↔ 128 ≤ byte := by
  -- Look at how the reader decides.
  unfold decode
  -- It decides on this comparison alone.
  split <;> simp <;> omega

-- Promise: a byte written before the seventh fact existed reads as "does not
-- run live", and writing what was read gives the same byte back.
theorem old_record_not_live (byte : Fin 64) :
    ∃ f, decode byte.val = some f ∧ f.liveUntilBuilt = false ∧ encode f = byte.val := by
  -- Every old byte is below 64; check each of the 64.
  revert byte
  -- The reader's answer is the witness, and each case computes.
  intro byte
  refine ⟨⟨has byte 1, has byte 2, has byte 4, has byte 8, has byte 16, has byte 32, false⟩, ?_⟩
  -- Let the computer check all 64.
  revert byte
  decide

-- RED: a writer that gives the seventh fact the sixth one's bit.
def encodeShared (f : Flags) : Nat :=
  -- The last fact reuses the value 32, but only when the sixth does not hold.
  encode { f with liveUntilBuilt := false } + bit (f.liveUntilBuilt && !f.buildingViewOnly) 32

-- Promise: with a shared bit, "a build from peers runs" and "the view runs
-- live" are written the same, so a reader could not tell them apart.
theorem red_shared_bit :
    ∃ f g : Flags, f ≠ g ∧ encodeShared f = encodeShared g :=
  -- The two mixes: only the sixth fact, and only the seventh.
  ⟨⟨false, false, false, false, false, true, false⟩,
   ⟨false, false, false, false, false, false, true⟩, by decide, by decide⟩

end ViewGenerationRecord
