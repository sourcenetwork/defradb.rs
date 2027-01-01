import ViewBytes

/-
# ViewCid: a CID in its binary form, and why it ends where it says it ends

The story, in plain words. A CID names a block by its content. In its binary form (CIDv1)
it is four numbers and a digest: the version, the codec (0x71 for DAG-CBOR), the hash
function (0x12 for SHA-256), the digest's length, and then the digest itself. Each number is
an unsigned LEB128 varint: seven bits per byte, low bits first, with the top bit set on every
byte but the last.

What must hold: a CID's bytes say where they end. Reading a CID off the front of any bytes
gives back exactly that CID and leaves exactly the bytes after it. So two different CIDs are
never the same bytes, and no CID's bytes are the start of another CID's bytes. View keys
lean on this to put a header CID in the middle of a key with no separator after it, and view
blocks to sort parents by their binary bytes.

Rust this stands for: the `cid` crate's binary CIDv1 (`Cid::to_bytes`, and the reader
`Cid::try_from(&[u8])` that `crates/engine/storage/src/keys/blockstore.rs` uses), and
`crates/foundation/defra-core/src/block.rs` `generate_cid_from_bytes`, which builds the CIDv1
of a block's bytes. CIDv0 is not modelled: no view CID is one.
-/
namespace ViewCid

open ViewBytes

-- Unsigned LEB128: below 128, one byte; otherwise the low seven bits with the top bit set, then the rest.
def leb (n : Nat) : Bytes :=
  -- One byte holds it.
  if h : n < 128 then [n]
  -- The low seven bits, marked "more follows", then the number shifted down seven bits.
  else (n % 128 + 128) :: leb (n / 128)
termination_by n

-- Read an unsigned LEB128 number: a byte below 128 ends it.
def readLeb : Bytes → Option (Nat × Bytes)
  -- No bytes: nothing to read.
  | [] => none
  -- Look at the first byte.
  | b :: rest =>
    -- Below 128: the last byte, and the number.
    if b < 128 then some (b, rest)
    -- Otherwise its low seven bits, plus 128 times what follows.
    else
      match readLeb rest with
      -- Nothing follows: the number was cut short.
      | none => none
      -- The higher bits followed.
      | some (n, r) => some (b - 128 + 128 * n, r)

-- Reading a written number back gives it and leaves the rest (for every `n` below some bound `m`).
theorem readLeb_leb_aux : ∀ (m n : Nat) (rest : Bytes), n < m → readLeb (leb n ++ rest) = some (n, rest)
  -- No number is below zero.
  | 0, n, _, h => absurd h (Nat.not_lt_zero n)
  -- Numbers below `m + 1`.
  | m + 1, n, rest, h => by
    -- One byte or more.
    by_cases hn : n < 128
    -- One byte: the reader stops at it.
    · unfold leb
      -- Take the one-byte branch of the writer.
      rw [dif_pos hn]
      -- The reader takes its one-byte branch.
      simp [readLeb, hn]
    -- More bytes: the higher bits are a smaller number, read back by the same claim.
    · have ih := readLeb_leb_aux m (n / 128) rest (by omega)
      -- The first byte has its top bit set.
      have hb : ¬ (n % 128 + 128 < 128) := by omega
      -- Take the long branch of the writer.
      unfold leb
      -- Choose it.
      rw [dif_neg hn, List.cons_append]
      -- The reader reads the first byte, then the higher bits.
      simp only [readLeb, if_neg hb, ih]
      -- Seven low bits plus 128 times the higher bits is the number.
      exact congrArg (fun x => some (x, rest)) (by omega)

-- Reading a written LEB128 number gives it back and leaves the rest.
theorem readLeb_leb (n : Nat) (rest : Bytes) : readLeb (leb n ++ rest) = some (n, rest) :=
  -- Any bound above `n` will do.
  readLeb_leb_aux (n + 1) n rest (Nat.lt_succ_self n)

-- A binary CIDv1: version, codec, hash function, and the digest.
structure CidBin where
  -- The CID version (1).
  version : Nat
  -- The codec: 0x71 for DAG-CBOR, 0x55 for raw.
  codec : Nat
  -- The multihash function: 0x12 for SHA-256.
  hash : Nat
  -- The digest: 32 bytes for SHA-256.
  digest : Bytes

-- Whether a CID is one the `cid` crate reads and writes: version 1, numbers of 64 bits, and a
-- digest of at most 64 bytes, each a byte. It refuses any other version but 0, which is not
-- written this way and which no view block uses.
def CidBin.valid (c : CidBin) : Bool :=
  decide (c.version = 1) && decide (c.codec < 2 ^ 64) && decide (c.hash < 2 ^ 64) &&
    decide (c.digest.length ≤ 64) && c.digest.all (fun b => decide (b < 256))

-- A CID a block can link to: a valid CIDv1.
abbrev CidV1 := { c : CidBin // c.valid = true }

-- GREEN: the CID of any DAG-CBOR block under SHA-256 is one.
theorem sha256_dagCbor_valid (digest : Bytes) (hl : digest.length = 32)
    (hb : ∀ b ∈ digest, b < 256) : (CidBin.mk 1 0x71 0x12 digest).valid = true := by
  -- Version 1, small numbers, and 32 bytes.
  simpa [CidBin.valid, hl] using hb

-- RED: a CID of version 2 is not one, whatever else it holds: the reader would refuse it.
theorem red_version_two_invalid (codec hash : Nat) (digest : Bytes) :
    (CidBin.mk 2 codec hash digest).valid = false := by
  -- The version is checked first.
  simp [CidBin.valid]

-- The CID's binary bytes: the three numbers, the digest's length, then the digest.
def CidBin.bytes (c : CidBin) : Bytes :=
  -- Version, codec, hash function, length, digest.
  leb c.version ++ (leb c.codec ++ (leb c.hash ++ (leb c.digest.length ++ c.digest)))

-- Read a CID: four numbers, then as many digest bytes as the fourth says.
def readCid (bs : Bytes) : Option (CidBin × Bytes) :=
  -- The version.
  match readLeb bs with
  | none => none
  | some (v, r1) =>
    -- The codec.
    match readLeb r1 with
    | none => none
    | some (k, r2) =>
      -- The hash function.
      match readLeb r2 with
      | none => none
      | some (h, r3) =>
        -- The digest's length.
        match readLeb r3 with
        | none => none
        | some (n, r4) =>
          -- The digest, if all of it is there.
          if n ≤ r4.length then some (⟨v, k, h, r4.take n⟩, r4.drop n) else none

-- Reading a CID's bytes, with anything after them, gives the CID and leaves the rest.
theorem readCid_append (c : CidBin) (rest : Bytes) : readCid (c.bytes ++ rest) = some (c, rest) := by
  -- Name the CID's parts.
  obtain ⟨v, k, h, d⟩ := c
  -- The digest is all there.
  have hd : d.length ≤ (d ++ rest).length := by
    -- The row is the digest and the rest.
    rw [List.length_append]
    -- So it holds the digest.
    exact Nat.le_add_right _ _
  -- Read the four numbers, then the digest.
  simp only [CidBin.bytes, List.append_assoc, readCid, readLeb_leb, if_pos hd,
    take_len_append, drop_len_append]

-- The CID reader is a reader for the CID writer.
theorem cid_reads : Reads CidBin.bytes readCid := readCid_append

-- A CID with nothing after it reads back leaving nothing.
theorem readCid_self (c : CidBin) : readCid c.bytes = some (c, []) := by
  -- It is the case of an empty tail.
  simpa using readCid_append c []

-- Two CIDs with the same bytes are the same CID.
theorem bytes_inj {c d : CidBin} (h : c.bytes = d.bytes) : c = d := cid_reads.inj h

-- No CID's bytes, followed by anything, are another CID's bytes followed by anything else:
-- the bytes say where the CID ends.
theorem bytes_cancel {c d : CidBin} {s t : Bytes} (h : c.bytes ++ s = d.bytes ++ t) :
    c = d ∧ s = t := cid_reads.cancel h

end ViewCid
