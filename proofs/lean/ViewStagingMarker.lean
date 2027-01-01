import ViewBytes

/-
# ViewStagingMarker: what a staged version's marker holds

The story, in plain words. A node keeps a view version it cannot admit yet under a marker key.
The marker's value says five things, one after the other: whether the version was pushed
directly, was only broadcast, or is being dropped (one byte), the tag of its last push (8 bytes), the view's collection ID,
the peer that pushed it (each as two length bytes and then its text), and the version's header
(everything that is left).

Who acts: a push that writes the marker, the fetch and the drop that read it, and a restart
that reads every marker to go on where it stopped.

What must never happen: a marker read back as something else than was written. A drop read as
"being brought in" would be fetched again while its items go; a direct push read as a broadcast
would be given up while its sender is away (`ViewStagedOwner`); a tag read wrong would let a drop
take a version that was pushed again; a peer or a collection ID cut in the wrong place would ask
the wrong node for the wrong view.

The proofs:
- `decode_encode`: every marker reads back exactly as it was written;
- `encode_injective`: two different markers never have the same bytes;
- `state_byte_known`: a marker with a state byte this node does not know is refused;
- `index_fits`: a header that names at most 4,294,967,295 outputs gives every one an index of
  32 bits, and none the last index, which stands for a group with no output;
- `red_no_state_byte`: without the state byte, a version being dropped and one being brought in
  are written the same.

Rust this stands for: `crates/database/views/src/sync/staging.rs` `Marker::encode`,
`Marker::decode`, `read_text`. The two length bytes and the 8 tag bytes stand here for
themselves: the Rust writes and reads them with `to_be_bytes` and `from_be_bytes`.
`crates/foundation/defra-core/src/view_block/header.rs` `GroupHeader::MAX_OUTPUTS` is
`maxOutputs`.
-/
namespace ViewStagingMarker

open ViewBytes

-- What the node is doing with the version.
inductive State where
  -- It is being brought in, and a peer that pushed it was told it was taken.
  | direct
  -- It is being brought in, and was only broadcast: nobody was told anything.
  | broadcast
  -- Its item keys are going, a page at a time.
  | dropping
deriving DecidableEq, Repr

-- The state's byte: 0 for a direct push, 1 for a broadcast, 2 for dropping.
def State.byte : State → Nat
  | .direct => 0
  | .broadcast => 1
  | .dropping => 2

-- Read the state's byte: any other byte is refused.
def readState : Bytes → Option (State × Bytes)
  | 0 :: rest => some (.direct, rest)
  | 1 :: rest => some (.broadcast, rest)
  | 2 :: rest => some (.dropping, rest)
  | _ => none

-- A text of at most 65535 bytes: its length fits in the two length bytes.
structure Text where
  -- The text's bytes.
  bytes : Bytes
  -- Its length fits.
  fits : bytes.length < 65536
deriving DecidableEq

-- Write a text: its length's high byte, its length's low byte, then the text.
def writeText (t : Text) : Bytes :=
  (t.bytes.length / 256) :: (t.bytes.length % 256) :: t.bytes

-- Read a text: the two length bytes, then that many bytes; fewer are refused.
def readText : Bytes → Option (Bytes × Bytes)
  | high :: low :: rest =>
    let len := high * 256 + low
    if len ≤ rest.length then some (rest.take len, rest.drop len) else none
  | _ => none

-- Promise: a text followed by anything reads back as that text, and leaves the rest.
theorem readText_append (t : Text) (rest : Bytes) :
    readText (writeText t ++ rest) = some (t.bytes, rest) := by
  -- The two length bytes give the length back.
  have len : t.bytes.length / 256 * 256 + t.bytes.length % 256 = t.bytes.length := by omega
  -- So exactly the text's bytes are taken, and there are enough of them.
  simp [writeText, readText, len]

-- What a marker holds.
structure Marker where
  -- Pushed directly, only broadcast, or being dropped.
  state : State
  -- The tag of the last push: 8 bytes.
  tag : Fixed 8
  -- The view's collection ID.
  collection : Text
  -- The peer that pushed the version.
  peer : Text
  -- The version's header bytes.
  header : Bytes

-- What reading a marker gives: the same five things, the texts as bytes.
abbrev Read := State × Bytes × Bytes × Bytes × Bytes

-- The five things a marker holds, as a reader gives them.
def Marker.facts (m : Marker) : Read :=
  (m.state, m.tag.val, m.collection.bytes, m.peer.bytes, m.header)

-- Write a marker: its five parts, one after the other.
def encode (m : Marker) : Bytes :=
  m.state.byte :: (m.tag.val ++ (writeText m.collection ++ (writeText m.peer ++ m.header)))

-- Read a marker: each part in turn; whatever is left is the header.
def decode (bs : Bytes) : Option Read :=
  match readState bs with
  | none => none
  | some (state, rest) =>
    match readFixed 8 rest with
    | none => none
    | some (tag, rest) =>
      match readText rest with
      | none => none
      | some (collection, rest) =>
        match readText rest with
        | none => none
        | some (peer, header) => some (state, tag.val, collection, peer, header)

-- Promise: every marker reads back exactly as it was written.
theorem decode_encode (m : Marker) : decode (encode m) = some m.facts := by
  -- Each state's byte reads back as that state; then each part reads back in turn.
  cases h : m.state <;>
    simp [decode, encode, readState, State.byte, readFixed_append, readText_append,
      Marker.facts, h]

-- Promise: two markers with the same bytes hold the same five things.
theorem encode_injective (a b : Marker) (same : encode a = encode b) : a.facts = b.facts := by
  -- Reading the same bytes gives the same answer, and each answer is what was written.
  have read : some a.facts = some b.facts := by
    rw [← decode_encode a, ← decode_encode b, same]
  exact Option.some.inj read

-- Promise: a marker whose state byte is not 0, 1 or 2 is refused.
theorem state_byte_known (byte : Nat) (rest : Bytes) (unknown : 3 ≤ byte) :
    decode (byte :: rest) = none := by
  -- The byte is three or more, so it is none of the known ones.
  match byte, unknown with
  | _ + 3, _ => simp [decode, readState]

-- RED: a writer that leaves the state byte out.
def encodeStateless (m : Marker) : Bytes :=
  m.tag.val ++ (writeText m.collection ++ (writeText m.peer ++ m.header))

-- Promise: without the state byte, a version being dropped is written as one being brought in,
-- so a restart in the middle of a drop would fetch it again.
theorem red_no_state_byte (m : Marker) :
    encodeStateless { m with state := .direct } = encodeStateless { m with state := .dropping } :=
  -- The state is nowhere in the bytes, so both sides are the same.
  rfl

-- The most outputs a header may name: 2^32 - 1, which is also the index that is kept for
-- "this group has no output".
def maxOutputs : Nat := 4294967295

-- Promise: every output of a header that names at most that many has an index below the one kept
-- for empty groups, so it fits in 32 bits and is never mistaken for it.
theorem index_fits (count index : Nat) (allowed : count ≤ maxOutputs) (named : index < count) :
    index < maxOutputs ∧ index < 2 ^ 32 := by
  -- The index is below the count, and the count is at most the limit, itself below 2^32.
  unfold maxOutputs at *
  omega

end ViewStagingMarker
