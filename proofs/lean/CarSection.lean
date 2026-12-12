/-!
# CarSection: a CAR section is read back exactly as it was written

The story, in plain words. An export writes a document's blocks into one CAR
byte stream: a header, then one *section* per block, each a length-prefixed
`CID ++ block bytes`. The reader of a backup has no index, so it finds every
section by reading the stream from the front: a LEB128 varint says how many
bytes the next section holds, the reader takes that many, a CID reader says how
many of those bytes the CID is, and the rest is the block's payload. No
separator and no stored boundary marks where a section ends.

Who acts: the writer, which lays the bytes out; the reader, which walks them.
What can happen: a stream is cut short, or its length prefix names more bytes
than are left. The reader then refuses the whole stream and returns no section.
What must never happen: a stream the writer produced reads back as anything
other than the same sections in the same order, one section swallowing the
next, or a section's payload starting inside its CID.

What is promised:
- the varint writer emits only bytes below 256, and only the shortest encoding,
  so its last byte is never a zero after a continuation byte (`encode_lt_256`,
  `encode_minimal`), and the reader gives back the number written plus every byte
  after it (`decode_encode`);
- the reader refuses a varint written longer than it needs to be: a final zero
  byte after a continuation byte adds nothing to the number, and the real reader
  rejects it as not minimal, so `[164, 0]` reads as nothing rather than as 36
  (`decode_not_minimal`, `decode_not_minimal_36`);
- a written CID says how long it is, so the reader splits a section at exactly
  the CID's end even when payload bytes follow (`cidLen_bytes`);
- reading written sections gives every section again, with the same CID bytes
  and the same payload bytes, in order (`decodeSections_encode`);
- the same for a whole CAR, whose header comes first (`decodeCar_encode`);
- sections built from real CIDs read back as those sections, so a backup's CIDs
  come back whole and in order (`decodeSections_carSection`).

What a refusal here does not cover: a file cut exactly at a section boundary,
before the trailer, is not refused by this reader. Its bytes are whole sections,
so it reads as the sections before the cut; nothing in the framing says a
trailer must follow. The trailer record is the last record of the stream, so
`ArchiveReader` in `crates/building-blocks/car/src/reader.rs` checks that the
sections it read end with one and reports `backup is truncated: no trailer` when
they do not, whatever the file stopped inside; resuming a truncated import is the
restore's (`crates/database/db/src/backup/car_import/restore.rs`, #4114). This
model proves the framing.

Assumed, not modelled: the block payload is opaque bytes (its DAG-CBOR is
modelled elsewhere) and the header bytes are not parsed (`{version, roots}` is
DAG-CBOR too). A CID is CIDv1 only, the shape a backup writes: version 1, a
codec code, a multihash code, a digest length and a digest. The real reader also
caps one section's length at `max_section` bytes (`SectionTooLong`) and refuses
a varint above `u64` (this model's numbers are `Nat`, with no upper bound); a
refused stream is `none` here, never a wrong section.

Rust anchors: `encode_into` and `decode` in
`crates/building-blocks/car/src/varint.rs` are the LEB128 varint of part 1, the
writer emitting only minimal encodings and the reader refusing a non-minimal one
as `Error::VarintNotMinimal` and an oversized one as `Error::VarintOverflow`, the
way `unsigned-varint` 0.8 reads it. `SectionReader` in
`crates/building-blocks/car/src/section.rs` is the framing of part 3: `next_section`
reads a section length, takes that many bytes, reads a CID off their front with
`cid_len` and `cid_at`, calls the remainder the block's payload, and reports no
section until the rest arrives, refusing a section shorter than its CID. The
CAR header it takes first is `CarHeader` in the same file, and the p2p CAR those
sections came from is still `decode_car` in `crates/database/p2p/src/sync/car.rs`.
The export that feeds this codec is `crates/database/db/src/backup/car_export`
(#4113), and the import that reads its sections is
`crates/database/db/src/backup/car_import` (#4114).
-/

namespace CarSection

/-! ## 1. The LEB128 varint: seven bits per byte, high bit means more -/

/-- A byte is a number below 256. The writer never emits anything else, which
`encode_lt_256` proves, so this abbreviation loses nothing. -/
abbrev Byte := Nat

/-- The varint writer. A value below 128 is its own single byte. A bigger value
writes its low seven bits with the continuation bit (`+ 128`) set, then the
value shifted down seven bits, until what is left fits in seven bits. -/
def encode (n : Nat) : List Byte :=
  if n < 128 then [n]
  else (n % 128 + 128) :: encode (n / 128)
termination_by n
-- The recursion goes down because dividing by 128 shrinks any value above 127.
decreasing_by exact Nat.div_lt_self (by omega) (by decide)

/-- The writer of a value below 128 is that one byte. -/
theorem encode_eq_small {n : Nat} (h : n < 128) : encode n = [n] := by
  -- The first branch of the writer.
  rw [encode]
  simp [h]

/-- The writer of a bigger value is its low seven bits with the continuation
bit, then the shifted value. -/
theorem encode_eq_big {n : Nat} (h : ¬ n < 128) :
    encode n = (n % 128 + 128) :: encode (n / 128) := by
  -- The second branch of the writer.
  rw [encode]
  simp [h]

/-- The continuation byte the writer puts first, `n % 128 + 128`, is a real
byte: seven bits plus the high bit stay below 256. -/
theorem cont_byte_lt (n : Nat) : n % 128 + 128 < 256 :=
  -- At most 127 plus 128.
  Nat.lt_of_lt_of_le (Nat.add_lt_add_right (Nat.mod_lt n (by decide)) 128) (by decide)

/-- The varint reader, from the byte it is at. A byte below 128 is the last one.
A byte with the continuation bit contributes its low seven bits below 128 times
what the rest of the varint says, so the last byte read is the most significant.
A final byte of zero after a continuation byte is refused: the same number is
written more shortly without it, so the encoding is not minimal, and the real
reader (`unsigned_varint::decode::u64` 0.8) refuses it as `NotMinimal` too. The
`continued` flag says whether a continuation byte came before, which is exactly
when a final zero is not minimal. -/
def decodeFrom (continued : Bool) : List Byte → Option (Nat × List Byte)
  -- No byte at all is an incomplete varint: the stream is refused.
  | [] => none
  -- One byte at the front, then the rest of the stream.
  | b :: rest =>
    if b < 128 then
      -- The last byte: a zero after a continuation byte adds nothing but length,
      -- so it is not a minimal encoding and the stream is refused.
      if continued ∧ b = 0 then none
      -- Otherwise the value, then whatever follows the varint.
      else some (b, rest)
    else
      -- A continuation byte: read the rest of the varint, then put this byte's
      -- seven bits below it.
      (decodeFrom true rest).map (fun p => (b - 128 + 128 * p.1, p.2))

/-- The varint reader: read from the front, where no continuation byte has come
before yet. -/
def decode (bytes : List Byte) : Option (Nat × List Byte) :=
  -- The front of the stream is the first byte of the varint.
  decodeFrom false bytes

/-- The reader's equation over one byte and the rest, spelled out so proofs can
rewrite one byte at a time. -/
theorem decodeFrom_cons (continued : Bool) (b : Byte) (rest : List Byte) :
    decodeFrom continued (b :: rest) =
      (if b < 128 then
         (if continued ∧ b = 0 then none else some (b, rest))
       else (decodeFrom true rest).map (fun p => (b - 128 + 128 * p.1, p.2))) := by
  -- The definition itself.
  rw [decodeFrom]

/-- The reader's equation from the front of the stream: a first byte below 128
is the value and the rest of the stream, and a continuation byte reads the rest
of the varint after it. -/
theorem decode_cons (b : Byte) (rest : List Byte) :
    decode (b :: rest) =
      (if b < 128 then some (b, rest)
       else (decodeFrom true rest).map (fun p => (b - 128 + 128 * p.1, p.2))) := by
  -- The first byte is not the continuation of anything, so a final zero is a
  -- fine single-byte varint for the value zero.
  unfold decode
  rw [decodeFrom_cons]
  by_cases h : b < 128
  · rw [if_pos h, if_pos h]
    simp
  · rw [if_neg h, if_neg h]

/-- Reading a continuation byte over a known tail read: the tail's value goes
below this byte's seven bits. -/
theorem map_cont (b : Byte) (v : Nat) (rest : List Byte) :
    Option.map (fun p : Nat × List Byte => (b - 128 + 128 * p.1, p.2)) (some (v, rest))
      = some (b - 128 + 128 * v, rest) :=
  -- Mapping over `some` applies the function.
  rfl

/-- The seven bits a continuation byte carried, plus 128 times the rest of the
varint, give back the shifted value. -/
theorem assemble (b v : Nat) : (b + 128) - 128 + 128 * v = b + 128 * v := by
  -- The continuation bit is added and then taken off again.
  rw [Nat.add_sub_cancel]

/-- The writer emits only real bytes, below 256. -/
theorem encode_lt_256 (n : Nat) : ∀ b ∈ encode n, b < 256 := by
  -- By induction on the value, following the writer's own recursion.
  induction n using Nat.strongRecOn with
  | _ n ih =>
    by_cases h : n < 128
    · -- A single byte is the value itself, below 128.
      rw [encode_eq_small h]
      intro b hb
      simp only [List.mem_singleton] at hb
      subst hb
      exact Nat.lt_trans h (by decide)
    · -- A continuation byte, then the writer of the shifted value.
      rw [encode_eq_big h]
      intro b hb
      simp only [List.mem_cons] at hb
      rcases hb with rfl | hb
      · -- The low seven bits with the continuation bit stay below 256.
        exact cont_byte_lt n
      · -- The shifted value's bytes are real bytes by induction.
        exact ih (n / 128) (Nat.div_lt_self (by omega) (by decide)) b hb

/-- A written varint is never empty, so reading one always consumes a byte. -/
theorem encode_ne_nil (n : Nat) : encode n ≠ [] := by
  -- Either branch puts at least one byte in front.
  by_cases h : n < 128
  · rw [encode_eq_small h]; simp
  · rw [encode_eq_big h]; simp

/-- The writer only writes minimal encodings: for any value above zero, the last
byte of its varint is not zero. A zero last byte after a continuation byte would
say nothing about the value, and the reader refuses exactly that, so this is why
`decode_encode` survives the reader's check. -/
theorem encode_minimal : ∀ n : Nat, 0 < n → (encode n).getLast? ≠ some 0 := by
  -- By induction on the value, following the writer's own recursion.
  intro n
  induction n using Nat.strongRecOn with
  | _ n ih =>
    intro hn
    by_cases h : n < 128
    · -- A value below 128 is its own single byte, and it is not zero.
      rw [encode_eq_small h]
      rw [show ([n] : List Byte).getLast? = some n from rfl]
      intro hc
      simp only [Option.some.injEq] at hc
      omega
    · -- The last byte is the shifted value's last byte, and the shifted value is
      -- above zero because this one is below 128 and above 127.
      rw [encode_eq_big h, List.getLast?_cons]
      intro hc
      cases hlast : (encode (n / 128)).getLast? with
      | none =>
        -- The writer never writes nothing.
        simp [hlast] at hc
      | some v =>
        -- The shifted value's last byte is this varint's last byte.
        simp only [hlast, Option.getD_some, Option.some.injEq] at hc
        have := ih (n / 128) (Nat.div_lt_self (by omega) (by decide)) (by omega)
        rw [hlast, hc] at this
        exact this rfl

/-- Reading what was written returns the value and leaves every byte after the
varint untouched, even when the reader is in the middle of a varint: the writer
only ever writes minimal encodings, so its last byte is never a zero that a
continuation byte preceded. -/
theorem decodeFrom_encode (n : Nat) (rest : List Byte) (continued : Bool)
    (h : continued = false ∨ 0 < n) :
    decodeFrom continued (encode n ++ rest) = some (n, rest) := by
  -- By induction on the value, following the writer's own recursion.
  induction n using Nat.strongRecOn generalizing rest continued with
  | _ n ih =>
    by_cases hs : n < 128
    · -- A single byte: the reader stops there and hands back the rest.
      rw [encode_eq_small hs, List.singleton_append, decodeFrom_cons, if_pos hs]
      by_cases hz : continued ∧ n = 0
      · -- A final zero is refused only after a continuation byte, which the
        -- caller's fact rules out for a value below 128.
        rw [if_pos hz]
        rcases h with hc | hn
        · rw [hc] at hz; simp at hz
        · omega
      · -- The value, then the rest of the stream.
        rw [if_neg hz]
    · -- A continuation byte: the reader recurses on the shifted value.
      rw [encode_eq_big hs, List.cons_append, decodeFrom_cons]
      -- The first byte is not final: its high bit is set.
      have hcont : ¬ n % 128 + 128 < 128 := by
        have := Nat.mod_lt n (by decide : 0 < 128); omega
      rw [if_neg hcont]
      -- The rest of the varint reads as the shifted value, by induction; it is
      -- positive because the value is above 127.
      rw [ih (n / 128) (Nat.div_lt_self (by omega) (by decide)) rest true (Or.inr (by omega))]
      -- The continuation step on that known read.
      rw [map_cont, Option.some.injEq, Prod.mk.injEq]
      -- Seven low bits plus 128 times the shifted value is the value again.
      exact ⟨by rw [assemble, Nat.mod_add_div], rfl⟩

/-- Reading what was written returns the value and leaves every byte after the
varint untouched. The writer's output is minimal, so the reader's refusal of a
final zero byte does not touch it. -/
theorem decode_encode (n : Nat) (rest : List Byte) :
    decode (encode n ++ rest) = some (n, rest) := by
  -- From the front of the stream, no continuation byte has come before.
  unfold decode
  exact decodeFrom_encode n rest false (Or.inl rfl)

/-- A varint read from any point always leaves fewer bytes than the whole stream
behind: the reader makes progress, so a stream of sections always ends. -/
theorem decodeFrom_shorter : ∀ (continued : Bool) (bytes : List Byte) (n : Nat) (rest : List Byte),
    decodeFrom continued bytes = some (n, rest) → rest.length < bytes.length := by
  -- By the shape of the stream.
  intro continued bytes
  induction bytes generalizing continued with
  | nil =>
    -- There is no varint in no bytes.
    intro n rest h
    rw [show decodeFrom continued ([] : List Byte) = none from rfl] at h
    simp at h
  | cons b bs ih =>
    intro n rest h
    rw [decodeFrom_cons] at h
    by_cases hb : b < 128
    · -- The last byte: the rest of the stream is exactly the tail, one shorter.
      rw [if_pos hb] at h
      by_cases hz : continued ∧ b = 0
      · -- A refused final zero reads nothing.
        rw [if_pos hz] at h
        simp at h
      · rw [if_neg hz] at h
        simp only [Option.some.injEq, Prod.mk.injEq] at h
        obtain ⟨-, rfl⟩ := h
        simp
    · -- A continuation byte: read the tail, so the leftover is no longer than it.
      rw [if_neg hb] at h
      cases hd : decodeFrom true bs with
      | none =>
        -- The tail is not a varint, so neither is this.
        rw [hd] at h
        simp at h
      | some p =>
        -- Name what reading the tail gave, then read it through the byte.
        rw [hd] at h
        rw [show Option.map (fun q : Nat × List Byte => (b - 128 + 128 * q.1, q.2)) (some (p.1, p.2))
              = some (b - 128 + 128 * p.1, p.2) from rfl] at h
        simp only [Option.some.injEq, Prod.mk.injEq] at h
        obtain ⟨-, rfl⟩ := h
        -- The tail's leftover is shorter by induction, and this byte adds one.
        have hs := ih true p.1 p.2 hd
        simp only [List.length_cons]
        omega

/-- A varint read always leaves fewer bytes than the whole stream behind: the
reader makes progress, so a stream of sections always ends. -/
theorem decode_shorter : ∀ (bytes : List Byte) (n : Nat) (rest : List Byte),
    decode bytes = some (n, rest) → rest.length < bytes.length := by
  -- The reader from the front is the reader with no continuation byte before it.
  intro bytes n rest h
  exact decodeFrom_shorter false bytes n rest h

/-- A varint ending in a zero byte after a continuation byte is refused: the
trailing zero adds nothing to the value, so the same number is written more
shortly, and the real reader refuses such an encoding as not minimal. -/
theorem decodeFrom_cont_zero : ∀ (pre rest : List Byte), (∀ b ∈ pre, 128 ≤ b) →
    decodeFrom true (pre ++ 0 :: rest) = none := by
  -- One continuation byte at a time, until the zero arrives.
  intro pre
  induction pre with
  | nil =>
    -- The zero is the last byte after a continuation byte: refused.
    intro rest _
    rw [show ([] : List Byte) ++ (0 :: rest) = 0 :: rest from rfl, decodeFrom_cons,
      if_pos (by decide)]
    simp
  | cons b bs ih =>
    intro rest hb
    have hb128 : 128 ≤ b := hb b (by simp)
    rw [show (b :: bs) ++ (0 :: rest) = b :: (bs ++ 0 :: rest) from rfl, decodeFrom_cons]
    -- This byte is a continuation byte.
    rw [if_neg (Nat.not_lt.mpr hb128)]
    -- The rest of the varint still ends in that zero.
    rw [ih rest (fun x hx => hb x (by simp [hx]))]
    rfl

/-- Any varint that ends with a zero byte after a continuation byte is refused,
whole: whatever the continuation bytes before it, the read gives nothing. -/
theorem decode_not_minimal : ∀ (pre rest : List Byte), pre ≠ [] →
    (∀ b ∈ pre, 128 ≤ b) → decode (pre ++ 0 :: rest) = none := by
  -- The first byte of `pre` is a continuation byte, so the reader goes on to
  -- the continuation bytes after it and refuses the final zero.
  intro pre
  induction pre with
  | nil => intro rest hne _; exact absurd rfl hne
  | cons b bs =>
    intro rest _ hb
    have hb128 : 128 ≤ b := hb b (by simp)
    rw [show (b :: bs) ++ (0 :: rest) = b :: (bs ++ 0 :: rest) from rfl, decode_cons]
    rw [if_neg (Nat.not_lt.mpr hb128)]
    rw [decodeFrom_cont_zero bs rest (fun x hx => hb x (by simp [hx]))]
    rfl

/-- A non-minimal encoding is refused: the byte 164 carries seven bits and asks
for more, and the 0 that ends it adds nothing, so `[164, 0]` is not how 36 is
written. -/
theorem decode_not_minimal_36 : decode [164, 0] = none :=
  -- The general refusal, at those two bytes.
  decode_not_minimal [164] [] (by simp) (by decide)

/-- A trailing zero after continuation bytes is refused even when the stream
goes on after it: a reader that took the long form would read the next section
from the wrong place, so it refuses the stream instead. -/
theorem decode_not_minimal_then_more (rest : List Byte) :
    decode ([164, 0] ++ rest) = none := by
  -- The refusal is about the varint's own bytes, not about what follows them.
  have h : ([164, 0] : List Byte) ++ rest = [164] ++ (0 :: rest) := by simp
  rw [h]
  exact decode_not_minimal [164] rest (by simp) (by decide)

/-! ## 2. A CID says how long it is -/

/-- A CIDv1 as a backup writes it: a codec code, a multihash code and a digest.
All three are data; only `bytes` puts them in order. -/
structure Cid where
  /-- The multicodec of the block's payload (DAG-CBOR for a backup block). -/
  codec : Nat
  /-- The multihash code (SHA2-256 for a backup block). -/
  hashCode : Nat
  /-- The digest bytes. -/
  digest : List Byte
deriving DecidableEq, Repr

/-- The CID's bytes in the order the CID spec writes them: the version, the
codec, the hash code, the digest length, then the digest. -/
def Cid.bytes (c : Cid) : List Byte :=
  encode 1 ++ encode c.codec ++ encode c.hashCode ++ encode c.digest.length ++ c.digest

/-- The CID reader's length: read the version, the codec, the hash code and the
digest length, then the CID ends after that many digest bytes. The answer is how
many bytes of the stream the CID took, so a reader splits a section between CID
and payload without having been told the CID. -/
def cidLen (bytes : List Byte) : Option Nat :=
  match decode bytes with
  -- No version: not a CID.
  | none => none
  | some (version, r1) =>
    if version = 1 then
      match decode r1 with
      -- No codec: not a CID.
      | none => none
      | some (_, r2) =>
        match decode r2 with
        -- No hash code: not a CID.
        | none => none
        | some (_, r3) =>
          match decode r3 with
          -- No digest length: not a CID.
          | none => none
          | some (digestLen, r4) =>
            -- The digest must fit in what is left; the CID's length is what was
            -- consumed plus the digest.
            if digestLen ≤ r4.length then some (bytes.length - r4.length + digestLen)
            else none
    else none

/-- A written CID says how long it is, even when more bytes follow it, so the
reader splits a section at exactly the CID's end. -/
theorem cidLen_bytes (c : Cid) (more : List Byte) :
    cidLen (c.bytes ++ more) = some c.bytes.length := by
  -- Read the four varints of the CID in turn; each stops exactly at its end.
  unfold cidLen Cid.bytes
  simp only [List.append_assoc, decode_encode, if_true]
  -- The digest fits: the digest and the bytes after the CID make it longer.
  rw [if_pos (by simp)]
  -- The bytes consumed are the four varints; adding the digest gives the whole
  -- CID, because `(v + a + d) - d + d = v + a + d`.
  simp only [List.length_append]
  congr 1
  omega

/-! ## 3. Sections: a length, a CID and the block's bytes -/

/-- One section as a reader meets it: the CID bytes it split off, and the block
bytes that were left. The `Cid` type above is made from these bytes by the real
`Cid::read_bytes`; the model keeps them raw. -/
structure Section where
  /-- The bytes of the CID naming the block. -/
  cid : List Byte
  /-- The block's DAG-CBOR payload. -/
  data : List Byte
deriving DecidableEq, Repr

/-- One section as an export writes it: a CID and a payload. -/
structure Written where
  /-- The CID naming the block. -/
  cid : Cid
  /-- The block's DAG-CBOR payload. -/
  data : List Byte
deriving DecidableEq, Repr

/-- What a written section looks like to a reader: the CID's bytes, then the
payload. -/
def Written.raw (w : Written) : Section := ⟨w.cid.bytes, w.data⟩

/-- One section's bytes: the length of `CID ++ data`, then the CID, then the
data. -/
def encodeSection (s : Section) : List Byte :=
  encode (s.cid.length + s.data.length) ++ s.cid ++ s.data

/-- Every written section's bytes, one after another. -/
def encodeSections : List Written → List Byte
  -- No blocks: no bytes.
  | [] => []
  -- One section, then the rest of them.
  | w :: ws => encodeSection w.raw ++ encodeSections ws

/-- Taking the CID and the payload off the front of `CID ++ payload ++ rest`
leaves exactly the CID and the payload. -/
theorem take_section_bytes (cid data more : List Byte) :
    (cid ++ (data ++ more)).take (cid.length + data.length) = cid ++ data := by
  -- Take the whole CID, then the whole payload.
  rw [List.take_append]
  simp

/-- Dropping the CID and the payload off the front leaves the rest of the
stream. -/
theorem drop_section_bytes (cid data more : List Byte) :
    (cid ++ (data ++ more)).drop (cid.length + data.length) = more := by
  -- Drop the whole CID, then the whole payload.
  rw [List.drop_append]
  -- Dropping `data.length` from `data ++ more` is `more`.
  have h := List.drop_append (l₁ := data) (l₂ := more) 0
  rw [Nat.add_zero, List.drop_zero] at h
  exact h

/-- Taking a list's own length off the front of it leaves the list. -/
theorem take_self (a b : List Byte) : (a ++ b).take a.length = a := by
  -- The length fits, so the take is the whole first part.
  simp

/-- Dropping a list's own length off the front leaves what follows. -/
theorem drop_self (a b : List Byte) : (a ++ b).drop a.length = b := by
  -- Dropping `a.length` from `a ++ b` is `b`.
  have h := List.drop_append (l₁ := a) (l₂ := b) 0
  rw [Nat.add_zero, List.drop_zero] at h
  exact h

/-- What one read step found: the stream is over, the stream is refused, or a
section was read and the bytes after it are named. -/
inductive Progress where
  /-- No bytes left: every section has been read. -/
  | done : Progress
  /-- The bytes are not a section: the stream is refused. -/
  | refuse : Progress
  /-- One section, and the bytes after it. -/
  | more (found : Section) (rest : List Byte) : Progress

/-- The step taken when bytes are left: read the length prefix, take that many
bytes, split a CID off their front by the CID's own length, and call the rest
the payload. -/
def stepFrom (bytes : List Byte) : Progress :=
  -- The length prefix is the first varint.
  match decode bytes with
  -- An unreadable length refuses the stream.
  | none => Progress.refuse
  | some (len, after) =>
    -- The section's bytes must be inside what is left.
    if len ≤ after.length then
      -- Split a CID off the front of the section's bytes.
      match cidLen (after.take len) with
      -- Section bytes that do not start with a CID refuse the stream.
      | none => Progress.refuse
      | some cl =>
        -- The CID's length must fit in the section.
        if cl ≤ (after.take len).length then
          Progress.more ⟨(after.take len).take cl, (after.take len).drop cl⟩ (after.drop len)
        else Progress.refuse
    else Progress.refuse

/-- One step of the section reader: no bytes left is the end; otherwise take the
length, the CID and the payload off the front. -/
def step : List Byte → Progress
  -- No bytes left: no more sections.
  | [] => Progress.done
  -- Bytes left: they must start with a section.
  | b :: bs => stepFrom (b :: bs)

/-- What a step on a non-empty stream is, spelled out. -/
theorem step_cons (b : Byte) (bs : List Byte) : step (b :: bs) = stepFrom (b :: bs) := by
  -- The second equation of the reader.
  rw [step]

/-- A step on a stream that starts with some bytes is the step on those bytes and
what follows: the reader only looks at the front. -/
theorem step_append (pre tail : List Byte) (hpre : pre ≠ []) :
    step (pre ++ tail) = stepFrom (pre ++ tail) := by
  -- `pre` is not empty, so the stream starts with its first byte.
  cases pre with
  | nil => exact absurd rfl hpre
  | cons b bs => exact step_cons b (bs ++ tail)

/-- A read step leaves strictly fewer bytes than it was handed, so the reader
below always finishes. -/
theorem step_shorter : ∀ {bytes found rest}, step bytes = Progress.more found rest →
    rest.length < bytes.length := by
  -- By the shape of the stream: the length prefix takes at least one byte.
  intro bytes found rest h
  cases bytes with
  | nil =>
    -- No bytes left is the done step, never a section.
    rw [show step ([] : List Byte) = Progress.done from rfl] at h
    cases h
  | cons b bs =>
    -- Open the step, then read its length prefix.
    rw [step_cons, stepFrom] at h
    cases hlen : decode (b :: bs) with
    | none =>
      -- No length: the step refuses.
      simp only [hlen] at h
      cases h
    | some p =>
      obtain ⟨len, after⟩ := p
      simp only [hlen] at h
      by_cases hle : len ≤ after.length
      · -- The section fits; split its CID off.
        cases hcl : cidLen (after.take len) with
        | none =>
          -- Section bytes with no CID refuse the stream.
          simp only [if_pos hle, hcl] at h
          cases h
        | some cl =>
          by_cases hclle : cl ≤ (after.take len).length
          · -- A section was read: the leftover starts after its bytes.
            simp only [if_pos hle, hcl, if_pos hclle, Progress.more.injEq] at h
            obtain ⟨-, rfl⟩ := h
            -- The length prefix is at least one byte, so what follows it is
            -- strictly shorter than the whole stream.
            have hs := decode_shorter (b :: bs) len after hlen
            have hdrop : (after.drop len).length ≤ after.length := by
              rw [List.length_drop]; omega
            simp only [List.length_cons] at hs ⊢
            omega
          · -- A CID longer than its section refuses the stream.
            simp only [if_pos hle, hcl, if_neg hclle] at h
            cases h
      · -- A length longer than what is left is refused.
        simp only [if_neg hle] at h
        cases h

-- The section reader. It steps until no bytes are left, collecting each
-- section; a refused step refuses the whole stream.
set_option linter.unusedVariables false in
def decodeSections (bytes : List Byte) : Option (List Section) :=
  match h : step bytes with
  -- No bytes left: every section was read.
  | Progress.done => some []
  -- A refused step refuses the stream.
  | Progress.refuse => none
  -- One section, then the rest of the stream.
  | Progress.more found rest => (decodeSections rest).map (found :: ·)
termination_by bytes.length
-- Every step consumes the length prefix, so the rest is strictly shorter.
decreasing_by exact step_shorter h

/-- An empty stream holds no sections. -/
theorem decodeSections_nil : decodeSections [] = some [] := by
  -- The reader's first step on no bytes is the done step.
  rw [decodeSections]
  rw [show step ([] : List Byte) = Progress.done from rfl]

/-- Reading one written section and then anything else gives that section and
the reader's answer for what follows it. -/
theorem decodeSections_cons (w : Written) (more : List Byte) :
    decodeSections (encodeSection w.raw ++ more) = (decodeSections more).map (w.raw :: ·) := by
  -- The length the writer put in front is the CID's length plus the payload's.
  have hlen : decode (encode (w.cid.bytes.length + w.data.length)
      ++ (w.cid.bytes ++ (w.data ++ more)))
      = some (w.cid.bytes.length + w.data.length, w.cid.bytes ++ (w.data ++ more)) :=
    decode_encode _ _
  -- The section's bytes are exactly the CID then the payload.
  have htake : (w.cid.bytes ++ (w.data ++ more)).take (w.cid.bytes.length + w.data.length)
      = w.cid.bytes ++ w.data :=
    take_section_bytes w.cid.bytes w.data more
  -- The CID reader finds the whole CID, whatever follows it, and says how long
  -- it is: not one byte of the payload is taken for the CID, and no CID byte is
  -- left to the payload.
  have hcid : cidLen (w.cid.bytes ++ w.data) = some w.cid.bytes.length :=
    cidLen_bytes w.cid w.data
  -- The CID's bytes are taken off the front, leaving the payload.
  have htakecid : (w.cid.bytes ++ w.data).take w.cid.bytes.length = w.cid.bytes :=
    take_self w.cid.bytes w.data
  have hdropcid : (w.cid.bytes ++ w.data).drop w.cid.bytes.length = w.data :=
    drop_self w.cid.bytes w.data
  -- The section is dropped whole, leaving the rest of the stream.
  have hdrop : (w.cid.bytes ++ (w.data ++ more)).drop
      (w.cid.bytes.length + w.data.length) = more :=
    drop_section_bytes w.cid.bytes w.data more
  -- The step finds exactly this section.
  have hstep : step (encodeSection w.raw ++ more) = Progress.more w.raw more := by
    -- The stream starts with the length varint, which is never empty.
    rw [show encodeSection w.raw ++ more =
        encode (w.cid.bytes.length + w.data.length) ++ (w.cid.bytes ++ (w.data ++ more)) from by
      -- The three parts of a section, then the rest of the stream.
      simp only [encodeSection, Written.raw, List.append_assoc]]
    rw [step_append _ _ (encode_ne_nil _)]
    -- Unfold the step over these bytes: the length, the CID, the payload.
    rw [stepFrom]
    -- The length prefix, and the branch that reads it: the section fits, since
    -- it is the CID and the payload and then some.
    simp only [hlen]
    rw [if_pos (by simp), htake]
    -- The CID reader takes the whole CID and says how long it is.
    simp only [hcid]
    -- The CID fits in the section: split it from the payload, and drop the
    -- whole section.
    rw [if_pos (by simp), htakecid, hdropcid, hdrop]
    -- The section found is the one the writer wrote, in reader form.
    rfl
  -- The reader takes that section and goes on with the rest: mapping the
  -- section in front is exactly what the reader does.
  rw [decodeSections, hstep]

/-- Reading written sections gives every section again, in order, with the same
CID bytes and the same block bytes. -/
theorem decodeSections_encode : ∀ ws : List Written,
    decodeSections (encodeSections ws) = some (ws.map Written.raw) := by
  -- One section at a time.
  intro ws
  induction ws with
  | nil =>
    -- No sections: the bytes are empty, and so is the list of sections.
    rw [show encodeSections [] = ([] : List Byte) from rfl, decodeSections_nil]
    -- Mapping over no sections adds nothing.
    rfl
  | cons w ws ih =>
    -- The first section, then the rest by induction.
    rw [show encodeSections (w :: ws) = encodeSection w.raw ++ encodeSections ws from rfl]
    rw [decodeSections_cons, ih]
    rfl

/-! ## 4. A whole CAR: the header first, then the sections -/

/-- A CAR's bytes: a varint length, the header bytes, then every section. -/
def encodeCar (header : List Byte) (ws : List Written) : List Byte :=
  encode header.length ++ header ++ encodeSections ws

/-- The CAR reader: a length and the header bytes, then the sections read off
what is left. -/
def decodeCar (bytes : List Byte) : Option (List Byte × List Section) :=
  match decode bytes with
  -- No header length: not a CAR.
  | none => none
  | some (headerLen, rest) =>
    -- The header must fit in what is left.
    if headerLen ≤ rest.length then
      -- The header bytes, then the sections.
      (decodeSections (rest.drop headerLen)).map fun sections => (rest.take headerLen, sections)
    else none

/-- A written CAR reads back as the same header bytes and every section, in
order. -/
theorem decodeCar_encode (header : List Byte) (ws : List Written) :
    decodeCar (encodeCar header ws) = some (header, ws.map Written.raw) := by
  -- Read the header's length, take the header's bytes, then the sections.
  unfold decodeCar encodeCar
  rw [List.append_assoc, decode_encode]
  -- Reduce the read of the header length to its branch.
  simp only
  -- The header's length is exactly its length, so taking and dropping it are
  -- the header and the sections.
  rw [show (header ++ encodeSections ws).take header.length = header from take_self header _,
    show (header ++ encodeSections ws).drop header.length = encodeSections ws from drop_self header _]
  rw [if_pos (by simp), decodeSections_encode]
  -- The pairs agree: the header, then the sections.
  rfl

/-! ## 5. Sections built from real CIDs -/

/-- A written section from a CID and a payload: the CID, then the block. -/
def carSection (c : Cid) (data : List Byte) : Written := ⟨c, data⟩

/-- A CID at the front of the bytes a reader is handed says exactly how long it
is, so the split the reader makes is the split the writer made. -/
theorem cidLen_carSection_cid (c : Cid) (data more : List Byte) :
    cidLen ((carSection c data).raw.cid ++ more) = some (carSection c data).raw.cid.length := by
  -- The CID's bytes, then whatever follows.
  exact cidLen_bytes c more

/-- Reading sections written from real CIDs gives those sections back, so a
backup's CIDs come back whole and in order. -/
theorem decodeSections_carSection (xs : List (Cid × List Byte)) :
    decodeSections (encodeSections (xs.map fun p => carSection p.1 p.2))
      = some ((xs.map fun p => carSection p.1 p.2).map Written.raw) := by
  -- The plain section round trip, at exactly these sections.
  exact decodeSections_encode _

end CarSection
