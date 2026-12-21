/-
# A direct topic envelope preserves its fields and fits the stream limit

A hubless publisher sends a CBOR map with a text `topic` and byte-string
`payload`. The receiver recovers those two fields before checking its
subscription. Their CBOR headers must fit beside a maximum-size payload.

Rust anchors: `crates/database/pinc/src/topics.rs` `DirectTopicMessage` and
`Node::publish`; `crates/database/pinc/src/serve.rs` `Node::dispatch`;
`crates/database/pinc/src/services.rs` `MAX_TOPIC_NAME` and
`MAX_DIRECT_TOPIC_MESSAGE`; `crates/database/pinc/src/services.rs` `MAX_TOPIC_MESSAGE`.

This model proves the map's field round trip and its CBOR size bound. It does
not verify ciborium's byte encoder: the Rust boundary test checks the actual
encoded map, field names, header boundaries and decoding against this model.
-/

namespace DirectTopicEnvelope

-- A topic occupies at most 255 UTF-8 bytes, not 255 characters.
def maxTopic : Nat := 255
-- A raw topic payload occupies at most 64 KiB.
def maxPayload : Nat := 65536
-- The stream leaves 32 bytes beyond the topic and payload for CBOR framing.
def envelopeAllowance : Nat := 32

-- The fields use distinct CBOR types, so text cannot stand in for payload bytes.
inductive Field where
  -- The topic is a UTF-8 text string, represented here by its bytes.
  | text (bytes : List Nat)
  -- The payload is a CBOR byte string, not an array of integers.
  | bytes (bytes : List Nat)
  deriving DecidableEq

-- The two-key map follows the field order emitted for the Rust struct.
def encode (topic payload : List Nat) : List (String × Field) :=
  [("topic", .text topic), ("payload", .bytes payload)]

-- Read the field names and types independently of the encoder's inputs.
def decode : List (String × Field) → Option (List Nat × List Nat)
  -- A map with the expected names and types returns its original fields.
  | [("topic", .text topic), ("payload", .bytes payload)] => some (topic, payload)
  -- A different shape is not this canonical envelope.
  | _ => none

-- Promise: the canonical envelope recovers both fields without changing them.
theorem round_trip (topic payload : List Nat) :
    decode (encode topic payload) = some (topic, payload) := by
  -- The two field names and CBOR types select the decoder's successful branch.
  rfl

-- Promise: two different pairs cannot have the same canonical field map.
theorem encoding_injective (topic payload otherTopic otherPayload : List Nat)
    (same : encode topic payload = encode otherTopic otherPayload) :
    topic = otherTopic ∧ payload = otherPayload := by
  -- Decode each map; a decoder can return only one pair for equal inputs.
  have pairs : (topic, payload) = (otherTopic, otherPayload) := by
    simpa only [round_trip, Option.some.injEq] using congrArg decode same
  -- Equal pairs have equal first and second components.
  exact ⟨congrArg Prod.fst pairs, congrArg Prod.snd pairs⟩

-- CBOR puts short lengths in one byte, then uses 1, 2, 4 or 8 length bytes.
def headerSize (length : Nat) : Nat :=
  if length < 24 then 1 else
  if length < 256 then 2 else
  if length < 65536 then 3 else
  if length < 4294967296 then 5 else 9

-- One map header, `topic`'s six encoded bytes and `payload`'s eight make 15.
def encodedSize (topicBytes payloadBytes : Nat) : Nat :=
  15 + headerSize topicBytes + topicBytes + headerSize payloadBytes + payloadBytes

-- Promise: the topic's length header occupies at most two bytes.
theorem topic_header_bound (length : Nat) (fits : length ≤ maxTopic) :
    headerSize length ≤ 2 := by
  -- The topic is below 256; only CBOR's one- and two-byte headers are possible.
  unfold maxTopic at fits
  unfold headerSize
  split
  · omega
  · split
    · omega
    · omega

-- Promise: the payload's length header occupies at most five bytes.
theorem payload_header_bound (length : Nat) (fits : length ≤ maxPayload) :
    headerSize length ≤ 5 := by
  -- Even the maximum 65536-byte payload fits CBOR's four-byte length field.
  unfold maxPayload at fits
  unfold headerSize
  split
  · omega
  · split
    · omega
    · split
      · omega
      · split
        · omega
        · omega

-- Promise: every allowed topic and payload fits the configured direct stream.
theorem envelope_fits (topicBytes payloadBytes : Nat)
    (topicFits : topicBytes ≤ maxTopic) (payloadFits : payloadBytes ≤ maxPayload) :
    encodedSize topicBytes payloadBytes ≤ maxTopic + maxPayload + envelopeAllowance := by
  -- The actual framing needs at most 15 + 2 + 5 bytes, less than the 32 reserved.
  have topicHeader := topic_header_bound topicBytes topicFits
  have payloadHeader := payload_header_bound payloadBytes payloadFits
  unfold encodedSize envelopeAllowance
  omega

end DirectTopicEnvelope
