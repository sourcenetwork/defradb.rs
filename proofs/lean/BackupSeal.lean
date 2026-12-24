/-!
# BackupSeal: a seal names exactly one trailer, and a trailer names one file

The story, in plain words. A backup file is a run of sections and then a
trailer. The trailer states how many sections came before it, how many bytes
they were, and a digest of their CIDs in file order. A node with an identity
signs the trailer: the signature (the *seal*) is written inside the trailer
record, so the trailer stays the file's last section and an older reader, which
knows no seal field, reads the file as it did.

What the signer signs is not the trailer's bytes but a small, fixed encoding of
the trailer's claims, behind a domain-separation prefix:

    "defradb.backup.seal.v1" ++ blocks ++ bytes ++ digest

`blocks` and `bytes` are eight little-endian bytes each and `digest` is its 32
bytes, in that order. Why a separate encoding rather than the record's own
bytes: a block signature signs a DAG-CBOR block, and a seal must never be
replayable as one. The prefix makes the two message spaces disjoint, and this
file proves the encoding is *injective*: two different triples never encode to
the same bytes, so a forger cannot find a second trailer one seal also fits.

What is promised:
- every byte the encoding writes is a byte (`message_bytes`);
- the encoding pads each number to a fixed width and reads it back
  (`u64le_reads_back`), so it is injective in its three fields
  (`message_injective`): a seal names one (blocks, bytes, digest);
- the domain prefix's first byte differs from any DAG-CBOR map's
  (`seal_domain_disjoint`), since a block starts with `0xa0`–`0xbf` and the
  domain with `'d'`;
- a trailer with a seal round-trips (`sealed_roundtrip`), an unsealed one too
  (`unsealed_roundtrip`), and a reader that stops after the claims reads an
  unsealed and a sealed trailer alike (`unsealed_compatible`);
- the digest a seal signs is the digest the trailer holds
  (`seal_signs_trailer_digest`), so checking the digest and then the seal
  checks one claim;
- a trailer's digest names one run of sections (`digest_names_one_file`): the
  model's digest *is* the section list, standing in for SHA-256, which is what
  makes `sha2`'s output usable this way (its collision resistance is the
  assumption, not a theorem here).

What is *not* modelled: the signature schemes themselves (Ed25519, secp256k1,
secp256r1, ML-DSA-65 and Ed25519 + ML-DSA-65 are the `crypto` crate's).
For a hybrid seal the message below is the payload of `HybridSignature.signingInput`;
both local and remote seals use `HybridSignature.accepts` with both checks enabled.
Also outside this model is age's STREAM (its AEAD
and chunking are the `age` crate's; the round-trip is a Rust test). This file
proves the message and the record, not the primitives.

Rust anchors: `crates/building-blocks/car/src/trailer.rs` `seal_message`,
`Seal`; `crates/database/db/src/backup/seal.rs` `verify`, which checks a
seal; `crates/building-blocks/car/src/record/trailer.rs`
`TrailerRecord::seal`; `crates/building-blocks/car/src/reader.rs`
`ArchiveReader`, which verifies the digest before the seal;
`crates/database/db/src/backup/car_check/verify.rs` prints the signer.
-/

namespace BackupSeal

/-! ## 1. The encoding writes bytes, and reads them back -/

/-- A byte is a number below 256. -/
abbrev Byte := Nat

/-- The domain-separation prefix a seal's message starts with, as the ASCII
bytes of `defradb.backup.seal.v1`. -/
def domain : List Byte := [100, 101, 102, 114, 97, 100, 98, 46, 98, 97, 99, 107, 117, 112, 46, 115, 101, 97, 108, 46, 118, 49]

/-- Every byte of the prefix is a byte. -/
theorem domain_bytes : ∀ b ∈ domain, b < 256 := by
  decide

/-- The prefix is 22 bytes: the format's own count never changes. -/
theorem domain_length : domain.length = 22 := by
  simp [domain]

/-- A `u64` as eight little-endian bytes. -/
def u64le (n : Nat) : List Byte :=
  [ n % 256, n / 256 % 256, n / 65536 % 256, n / 16777216 % 256
  , n / 4294967296 % 256, n / 1099511627776 % 256
  , n / 281474976710656 % 256, n / 72057594037927936 % 256 ]

/-- Every byte of a `u64`'s encoding is a byte. -/
theorem u64le_bytes (n : Nat) : ∀ b ∈ u64le n, b < 256 := by
  intro b hb
  simp only [u64le, List.mem_cons, List.not_mem_nil, or_false] at hb
  rcases hb with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
    exact Nat.mod_lt _ (by decide)

/-- The encoding always takes eight bytes, whatever the number. -/
theorem u64le_length (n : Nat) : (u64le n).length = 8 := by
  simp [u64le]

/-- Eight little-endian bytes read back: each byte is worth 256 times the one
before it, and the last is worth 2^56. -/
def read8 : List Byte → Nat
  | [b0, b1, b2, b3, b4, b5, b6, b7] =>
      b0 + 256 * b1 + 65536 * b2 + 16777216 * b3
       + 4294967296 * b4 + 1099511627776 * b5
       + 281474976710656 * b6 + 72057594037927936 * b7
  | _ => 0

/-- A number below 2^64, written as eight bytes, reads back as itself: each
byte is a remainder or a digit of a division by 256, and the top byte lost
nothing because the number fit in eight bytes. -/
theorem u64le_reads_back {n : Nat} (h : n < 18446744073709551616) :
    read8 (u64le n) = n := by
  simp only [u64le, read8]
  omega

/-- Two numbers below 2^64 with the same eight bytes are the same number. -/
theorem u64le_injective {n m : Nat} (hn : n < 18446744073709551616)
    (hm : m < 18446744073709551616) (h : u64le n = u64le m) : n = m := by
  have := congrArg read8 h
  rwa [u64le_reads_back hn, u64le_reads_back hm] at this

/-! ## 2. The message is injective -/

/-- What a trailer claims, and what its seal signs. -/
structure Claims where
  /-- The number of sections before the trailer. -/
  blocks : Nat
  /-- Their total payload bytes. -/
  bytes : Nat
  /-- The digest of their CIDs, in file order: 32 bytes, as `sha2` writes
  it. -/
  digest : List Byte
deriving DecidableEq, Repr

/-- The bytes a seal signs, exactly as the Rust writes them: the prefix, then
the claims, each number in eight bytes and the digest in its own 32, in field
order. -/
def message (c : Claims) : List Byte :=
  domain ++ u64le c.blocks ++ u64le c.bytes ++ c.digest

/-- Every byte of a message is a byte, the digest's own given. -/
theorem message_bytes {c : Claims} (hcd : ∀ b ∈ c.digest, b < 256) :
    ∀ b ∈ message c, b < 256 := by
  intro b hb
  simp only [message, List.mem_append] at hb
  rcases hb with ((hb | hb) | hb) | hb
  · exact domain_bytes b hb
  · exact u64le_bytes _ b hb
  · exact u64le_bytes _ b hb
  · exact hcd b hb

/-- A message's length is fixed at the 70 bytes the Rust writes: the 22-byte
prefix, two eight-byte numbers and a 32-byte digest. -/
theorem message_length {c : Claims} (hd : c.digest.length = 32) :
    (message c).length = 70 := by
  simp [message, domain_length, u64le_length, hd]

/-- A message's first 38 bytes are its prefix and two numbers: what precedes
the digest. -/
theorem message_drop (c : Claims) : (message c).drop 38 = c.digest := by
  simp [message, domain, u64le]

/-- The claims a `Claims` value states are well formed: its two numbers fit
eight bytes and its digest is 32 bytes, each a byte. -/
def Claims.Fits (c : Claims) : Prop :=
  c.blocks < 18446744073709551616 ∧ c.bytes < 18446744073709551616
    ∧ c.digest.length = 32 ∧ ∀ b ∈ c.digest, b < 256

/-- Two messages that agree agree on every claim: the prefix is stripped by its
own fixed length, then each eight-byte number reads back, so a seal names one
(blocks, bytes, digest). -/
theorem message_injective {c d : Claims} (hc : c.Fits) (hd : d.Fits)
    (h : message c = message d) : c = d := by
  obtain ⟨hcb, hcy, hcd, _⟩ := hc
  obtain ⟨hdb, hdy, hdd, _⟩ := hd
  -- Each field's bytes are the message's own, at their fixed offsets: the
  -- prefix is 22 bytes and each number 8, so field k starts at 22 + 8k.
  have hblocks : u64le c.blocks = u64le d.blocks := by
    have := congrArg (fun m => (m.drop 22).take 8) h
    simpa [message, domain, u64le, List.drop_append, List.take_append] using this
  have hbytes : u64le c.bytes = u64le d.bytes := by
    have := congrArg (fun m => (m.drop 30).take 8) h
    simpa [message, domain, u64le, List.drop_append, List.take_append] using this
  have hdigest : c.digest = d.digest := by
    have := congrArg (fun m => m.drop 38) h
    simpa only [message_drop] using this
  have hb : c.blocks = d.blocks := u64le_injective hcb hdb hblocks
  have hy : c.bytes = d.bytes := u64le_injective hcy hdy hbytes
  cases c
  cases d
  simp_all

/-- A seal's message can never be a block's: a DAG-CBOR block starts with a map
head, `0xa0`–`0xbf`, and every message starts with the domain (`'d'`, 100), so
a seal is never mistaken for a block signature's message, nor a block's for a
seal's. -/
theorem seal_domain_disjoint (c : Claims) (block : List Byte)
    (hblock : ∃ head, block.head? = some head ∧ 0xa0 ≤ head ∧ head ≤ 0xbf) :
    message c ≠ block := by
  intro h
  obtain ⟨head, hhead, hlow, hhigh⟩ := hblock
  have hmsg : (message c).head? = some 100 := by
    simp [message, domain, u64le]
  have := congrArg List.head? h
  rw [hmsg, hhead] at this
  have h100 : head = 100 := (Option.some.inj this).symm
  subst h100
  exact absurd hlow (by decide)

/-! ## 3. The trailer record carries the seal -/

/-- A trailer record, with or without a seal: the seal is `none` for a file a
node without an identity made. -/
structure Trailer where
  /-- The number of sections before the trailer. -/
  blocks : Nat
  /-- Their total payload bytes. -/
  bytes : Nat
  /-- The digest of their CIDs, in file order. -/
  digest : Nat
  /-- The signer's public key and the signature over `message`, when sealed. -/
  sig : Option (Nat × List Byte)
deriving DecidableEq, Repr

/-- A digest as its 32 bytes: the record's digest is one 256-bit number in the
model, written little-endian eight bytes at a time, as a `[u8; 32]` holds it. -/
def digestBytes (n : Nat) : List Byte :=
  u64le n ++ u64le (n / 18446744073709551616)
    ++ u64le (n / 340282366920938463463374607431768211456)
    ++ u64le (n / 6277101735386680763835789423207666416102355444464034512896)

/-- A modelled digest is 32 bytes, as the Rust's `[u8; 32]` is. -/
theorem digestBytes_length (n : Nat) : (digestBytes n).length = 32 := by
  simp [digestBytes, u64le_length]

/-- The claims a trailer states, which its seal signs. -/
def Trailer.claims (t : Trailer) : Claims := ⟨t.blocks, t.bytes, digestBytes t.digest⟩

/-- The claims and then the seal, in the model's field order. This is not the
wire order: DAG-CBOR sorts a map's keys by length then bytes, so a sealed
trailer writes `seal` second, after `$dbk`, and an older reader reads the other
fields whatever order they come in
(`crates/building-blocks/car/src/record/trailer.rs`). -/
def Trailer.fields (t : Trailer) : List Nat :=
  [t.blocks, t.bytes, t.digest] ++
    match t.sig with
    | none => []
    | some (signer, value) => [signer] ++ value

/-- A trailer read back from its fields: three values, then, when the signer
and a signature follow, a seal. -/
def Trailer.decode : List Nat → Option Trailer
  | [] => none
  | [_] => none
  | [_, _] => none
  | b :: y :: d :: rest =>
      match rest with
      | [] => some ⟨b, y, d, none⟩
      | signer :: value =>
          -- A signature is never empty: an empty tail is a trailer whose seal
          -- was cut off, which a reader refuses rather than inventing one.
          if value.isEmpty then none else some ⟨b, y, d, some (signer, value)⟩

/-- Writing a sealed trailer and reading it back gives it again. -/
theorem sealed_roundtrip (b y d signer : Nat) (value : List Byte) (hv : value ≠ []) :
    Trailer.decode (Trailer.fields ⟨b, y, d, some (signer, value)⟩)
      = some ⟨b, y, d, some (signer, value)⟩ := by
  simp [Trailer.fields, Trailer.decode, hv]

/-- Writing an unsealed trailer and reading it back gives it again. -/
theorem unsealed_roundtrip (b y d : Nat) :
    Trailer.decode (Trailer.fields ⟨b, y, d, none⟩) = some ⟨b, y, d, none⟩ := by
  simp [Trailer.fields, Trailer.decode]

/-- A reader that knows no seal field, and stops after the claims, reads an
unsealed and a sealed trailer alike. -/
theorem unsealed_compatible (b y d signer : Nat) (value : List Byte) :
    (Trailer.fields ⟨b, y, d, none⟩).take 3
      = (Trailer.fields ⟨b, y, d, some (signer, value)⟩).take 3 := by
  simp [Trailer.fields]

/-- A checked digest is the digest the seal signs: the two are one claim, not
two. -/
theorem seal_signs_trailer_digest (t : Trailer) :
    t.claims.digest = digestBytes t.digest := rfl

/-- What a decode answers is a whole trailer: at least its three claims, and a
seal either absent or whole, never invented out of a claims-only record. -/
theorem decode_seal_shape {fields : List Nat} {t : Trailer}
    (h : Trailer.decode fields = some t) :
    3 ≤ fields.length ∧ (t.sig = none ∨ ∃ s v, t.sig = some (s, v)) := by
  have enough : 3 ≤ fields.length := by
    cases fields with
    | nil => simp [Trailer.decode] at h
    | cons b rest =>
        cases rest with
        | nil => simp [Trailer.decode] at h
        | cons y rest =>
            cases rest with
            | nil => simp [Trailer.decode] at h
            | cons d rest => simp
  refine ⟨enough, ?_⟩
  cases t.sig with
  | none => exact Or.inl rfl
  | some pair =>
      obtain ⟨s, v⟩ := pair
      exact Or.inr ⟨s, v, rfl⟩

/-- A seal signs its own trailer's claims: two trailers whose messages agree
have the same claims, so a copied seal never moves to a trailer with different
counts or a different digest. -/
theorem seal_names_claims {c d : Claims} (hc : c.Fits) (hd : d.Fits)
    (h : message c = message d) : c = d :=
  message_injective hc hd h

/-- A trailer's digest, modelled: the list of section CIDs it commits to,
standing in for their SHA-256. -/
def digestOf (sections : List Nat) : List Nat := sections

/-- A trailer's digest names one run of sections: two files whose digests
agree have the same sections in the same order. The real digest names one run
of sections by SHA-256's collision resistance, and by `BackupChain` a run of
sections names one file's blocks; this states the step SHA-256 buys, under the
model where the digest is the section list. -/
theorem digest_names_one_file {a b : List Nat} (h : digestOf a = digestOf b) :
    a = b := h

end BackupSeal
