-- A checkpoint signs one byte stream, not a list of symbolic fields.
-- Lengths and the previous-CID count are eight big-endian bytes; the root
-- is exactly 32 raw bytes. Reading those boundaries must recover every field.
-- Rust: crates/database/db/src/block/compaction/checkpoint.rs checkpoint_digest.
-- This proves separation of preimages, never injectivity of SHA-256.
import Std

namespace CheckpointDigestBytes

-- Emit the low n bytes in big-endian order, just like u64::to_be_bytes at n = 8.
def beBytes : Nat → Nat → List UInt8
  | 0, _ => []
  | n + 1, value => beBytes n (value / 256) ++ [UInt8.ofNat (value % 256)]

-- Read actual octets as a base-256 number, most significant byte first.
def beValue (bytes : List UInt8) : Nat :=
  bytes.foldl (fun value byte => value * 256 + byte.toNat) 0

-- An n-byte prefix has fixed width, regardless of the integer it contains.
theorem beBytes_length : ∀ n value, (beBytes n value).length = n
  | 0, _ => rfl
  | n + 1, value => by
    -- The recursive prefix has n bytes and the final octet adds one.
    simp [beBytes, beBytes_length n (value / 256)]

-- Appending one octet shifts the previous value by one base-256 digit.
theorem beValue_snoc (bytes : List UInt8) (byte : UInt8) :
    beValue (bytes ++ [byte]) = beValue bytes * 256 + byte.toNat := by
  -- A fold reads the appended last digit after all preceding digits.
  simp [beValue, List.foldl_append]

-- Values fitting in n bytes round-trip without truncation or wraparound.
theorem beValue_beBytes : ∀ n value, value < 256 ^ n → beValue (beBytes n value) = value
  | 0, value, bound => by
    -- Only zero fits in zero bytes.
    simp [beBytes, beValue] at *
    omega
  | n + 1, value, bound => by
    -- Removing the low octet leaves a value fitting in the remaining n bytes.
    have quotient : value / 256 < 256 ^ n := by
      rw [Nat.pow_succ] at bound
      exact (Nat.div_lt_iff_lt_mul (by decide)).2 bound
    -- The UInt8 conversion is lossless because the low digit is below 256.
    rw [beBytes, beValue_snoc, beValue_beBytes n (value / 256) quotient]
    simp only [UInt8.toNat_ofNat, Nat.mod_mod]
    -- Quotient and remainder reconstruct the original natural number.
    omega

-- A length accepted here fits in a Rust u64; 256^8 is exactly 2^64.
def FitsU64 (value : Nat) : Prop := value < 256 ^ 8

-- Eight base-256 digits cover exactly the same range as a 64-bit unsigned integer.
theorem u64_limit_eq : 256 ^ 8 = (2 ^ 64 : Nat) := by
  -- Both sides are concrete natural-number powers, so computation proves equality.
  decide

-- Equal fixed-width payloads followed by tails can be split at that width.
theorem separate_fixed {a b left right : List UInt8} (width : a.length = b.length)
    (encoded : a ++ left = b ++ right) : a = b ∧ left = right := by
  -- Taking the known width isolates the two payloads.
  have payload := congrArg (List.take a.length) encoded
  have same : a = b := by
    simpa [List.take_append_of_le_length, width] using payload
  -- Dropping that same width isolates the remaining streams.
  have tail := congrArg (List.drop a.length) encoded
  exact ⟨same, by simpa [List.drop_append_of_le_length, width] using tail⟩

-- Eight real octets uniquely determine a bounded u64 and where its tail starts.
theorem separate_u64 {a b : Nat} {left right : List UInt8}
    (ha : FitsU64 a) (hb : FitsU64 b)
    (encoded : beBytes 8 a ++ left = beBytes 8 b ++ right) :
    a = b ∧ left = right := by
  -- Both prefixes have width eight, so split them before decoding.
  have split := separate_fixed (by simp [beBytes_length]) encoded
  have decoded := congrArg beValue split.1
  -- Round-tripping each prefix recovers its original bounded integer.
  rw [beValue_beBytes 8 a ha, beValue_beBytes 8 b hb] at decoded
  exact ⟨decoded, split.2⟩

-- Rust hash_bytes emits an eight-byte length and then the actual payload octets.
def frame (bytes : List UInt8) : List UInt8 := beBytes 8 bytes.length ++ bytes

-- A byte-level frame uniquely separates its payload from every possible tail.
theorem separate_frame {a b left right : List UInt8}
    (ha : FitsU64 a.length) (hb : FitsU64 b.length)
    (encoded : frame a ++ left = frame b ++ right) : a = b ∧ left = right := by
  -- Decode the first eight bytes; their values are the two payload lengths.
  have sizes := separate_u64 ha hb (by simpa [frame, List.append_assoc] using encoded)
  -- Equal decoded lengths let us split the raw payload from its tail.
  exact separate_fixed sizes.1 sizes.2

-- Previous CIDs are emitted as successive byte-level frames, with no extra separator.
def frames : List (List UInt8) → List UInt8
  | [] => []
  | cid :: rest => frame cid ++ frames rest

-- All CID payload lengths fit in the same eight-byte length representation.
def BoundedFrames (cids : List (List UInt8)) : Prop :=
  ∀ cid ∈ cids, FitsU64 cid.length

-- A known count of framed CIDs uniquely separates the list and its trailing bytes.
theorem separate_frames {a b : List (List UInt8)} {left right : List UInt8}
    (count : a.length = b.length) (ha : BoundedFrames a) (hb : BoundedFrames b)
    (encoded : frames a ++ left = frames b ++ right) : a = b ∧ left = right := by
  -- Peel one complete CID frame at a time, keeping the trailing stream arbitrary.
  induction a generalizing b with
  | nil =>
    -- A zero count leaves no CID frames on either side.
    cases b with
    | nil => exact ⟨rfl, encoded⟩
    | cons _ _ => simp at count
  | cons cid rest ih =>
    -- A positive count guarantees a first CID on both sides.
    cases b with
    | nil => simp at count
    | cons other others =>
      -- The first length and payload recover exactly the first CID.
      have first := separate_frame (ha cid (by simp)) (hb other (by simp))
        (by simpa [frames, List.append_assoc] using encoded)
      -- Restrict the length bounds to the remaining CID frames.
      have tailA : BoundedFrames rest := fun value member => ha value (by simp [member])
      have tailB : BoundedFrames others := fun value member => hb value (by simp [member])
      -- Equal counts and equal remaining streams recover all later CIDs.
      have remaining := ih (by simpa using count) tailA tailB first.2
      exact ⟨by rw [first.1, remaining.1], remaining.2⟩

-- The checkpoint statement before Rust sorts its previous CID byte strings.
structure Statement where
  domain : List UInt8
  cut : List UInt8
  previous : List (List UInt8)
  historyRoot : List UInt8
  stateSummary : List UInt8
deriving DecidableEq

-- Rust Vec<u8> ordering is lexicographic unsigned-byte ordering; duplicates remain.
def sortedPrevious (previous : List (List UInt8)) : List (List UInt8) :=
  previous.mergeSort (fun a b => decide (a ≤ b))

-- Canonicalization changes only the previous-CID iteration order, not multiplicity.
def canonical (statement : Statement) : Statement :=
  { statement with previous := sortedPrevious statement.previous }

-- Exact UTF-8 octets of Rust's constant ASCII domain-separation tag.
def tag : List UInt8 := "defradb/compaction/checkpoint/v2".toUTF8.toList

-- Exact byte stream passed to Sha256::update, in checkpoint_digest's field order.
def preimage (statement : Statement) : List UInt8 :=
  tag ++ frame statement.domain ++ frame statement.cut ++
    beBytes 8 (sortedPrevious statement.previous).length ++
    frames (sortedPrevious statement.previous) ++ statement.historyRoot ++
    frame statement.stateSummary

-- Length casts are lossless under these bounds, and the unframed root is 32 bytes.
def WellFormed (statement : Statement) : Prop :=
  FitsU64 statement.domain.length ∧ FitsU64 statement.cut.length ∧
    FitsU64 statement.previous.length ∧ BoundedFrames statement.previous ∧
    statement.historyRoot.length = 32 ∧ FitsU64 statement.stateSummary.length

-- Sorting preserves every frame's length bound, since it only permutes the CIDs.
theorem sorted_bounded {previous : List (List UInt8)} (bounded : BoundedFrames previous) :
    BoundedFrames (sortedPrevious previous) := by
  -- Membership after merge sort is exactly membership before sorting.
  intro cid member
  exact bounded cid (by simpa [sortedPrevious] using member)

-- Equal digest preimage bytes recover every field, modulo the intended CID sorting.
theorem preimage_injective {a b : Statement} (ha : WellFormed a) (hb : WellFormed b)
    (encoded : preimage a = preimage b) : canonical a = canonical b := by
  -- First remove the identical, concrete version tag from the two streams.
  have tagged := List.append_cancel_left (as := tag)
    (by simpa [preimage, List.append_assoc] using encoded)
  -- The first actual u64-framed payload is the deployment domain.
  have domain := separate_frame ha.1 hb.1 tagged
  -- The second actual u64-framed payload is the cut CID's byte representation.
  have cut := separate_frame ha.2.1 hb.2.1 domain.2
  -- The next eight raw bytes are the number of sorted previous CID frames.
  have count := separate_u64
    (by simpa [sortedPrevious] using ha.2.2.1)
    (by simpa [sortedPrevious] using hb.2.2.1) cut.2
  -- That decoded count bounds exactly how many CID frames precede the root.
  have previous := separate_frames count.1
    (sorted_bounded ha.2.2.2.1) (sorted_bounded hb.2.2.2.1) count.2
  -- The next 32 raw octets recover the root without needing a length prefix.
  have root := separate_fixed (ha.2.2.2.2.1.trans hb.2.2.2.2.1.symm) previous.2
  -- The final u64-framed payload is the state summary, with an empty tail.
  have summary := separate_frame ha.2.2.2.2.2 hb.2.2.2.2.2
    (left := []) (right := []) (by simpa using root.2)
  -- Every field of the canonical statement has now been recovered from bytes.
  cases a
  cases b
  simp only [canonical, Statement.mk.injEq]
  exact ⟨domain.1, cut.1, previous.1, root.1, summary.1⟩

-- The converse also holds: precisely the normalized fields determine the bytes.
theorem preimage_eq_iff {a b : Statement} (ha : WellFormed a) (hb : WellFormed b) :
    preimage a = preimage b ↔ canonical a = canonical b := by
  -- Separation proved the forward direction; field substitution proves the reverse.
  constructor
  · exact preimage_injective ha hb
  · intro same
    -- Project each recovered field from the equality of canonical statements.
    have domain := congrArg Statement.domain same
    have cut := congrArg Statement.cut same
    have previous := congrArg Statement.previous same
    have root := congrArg Statement.historyRoot same
    have summary := congrArg Statement.stateSummary same
    -- Canonicalization preserves everything except the explicitly sorted CID list.
    simp only [canonical] at domain cut previous root summary
    simp only [preimage, domain, cut, previous, root, summary]

-- On already sorted CID lists, equal byte preimages imply equal whole statements.
theorem preimage_injective_on_sorted {a b : Statement}
    (ha : WellFormed a) (hb : WellFormed b)
    (sortedA : sortedPrevious a.previous = a.previous)
    (sortedB : sortedPrevious b.previous = b.previous)
    (encoded : preimage a = preimage b) : a = b := by
  -- Recover canonical statements, then use the given canonical CID ordering.
  have same := preimage_injective ha hb encoded
  simpa only [canonical, sortedA, sortedB] using same

-- The largest bounded u64 uses all eight bytes, rather than truncating a length.
theorem u64_max_bytes : beBytes 8 (2 ^ 64 - 1) = [255, 255, 255, 255, 255, 255, 255, 255] := by
  -- Evaluate the concrete base-256 digits at the upper admissible boundary.
  decide

-- An empty payload still has eight real zero octets as its frame prefix.
theorem empty_frame_bytes : frame [] = [0, 0, 0, 0, 0, 0, 0, 0] := by
  -- The payload contributes no bytes, but the fixed-width length remains.
  decide

-- A concrete whole-statement example fixes field order, CID sorting, and the raw root.
theorem wire_layout_example :
    preimage {
      domain := [17]
      cut := [34]
      previous := [[255], [1]]
      historyRoot := List.replicate 32 0
      stateSummary := [51] } =
    tag ++ [0, 0, 0, 0, 0, 0, 0, 1, 17,
            0, 0, 0, 0, 0, 0, 0, 1, 34,
            0, 0, 0, 0, 0, 0, 0, 2,
            0, 0, 0, 0, 0, 0, 0, 1, 1,
            0, 0, 0, 0, 0, 0, 0, 1, 255] ++
      List.replicate 32 0 ++ [0, 0, 0, 0, 0, 0, 0, 1, 51] := by
  -- Evaluation checks each actual octet, including both distinct u64 prefix roles.
  simp only [preimage, List.append_assoc, List.append_cancel_left_eq]
  have ordered : sortedPrevious [[255], [1]] = [[1], [255]] := by
    -- Expand merge sort, then check the concrete unsigned-octet comparison.
    simp [sortedPrevious, List.mergeSort, List.merge]
    decide
  rw [ordered]
  decide

end CheckpointDigestBytes
