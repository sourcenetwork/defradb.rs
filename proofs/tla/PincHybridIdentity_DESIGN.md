# Pinc Hybrid Identity

## Claim

A pinc node keeps accepting legacy Ed25519 origins while building a hybrid
Ed25519 and ML-DSA-65 identity from two independently stored peer seeds. The
ML-DSA-65 seed is never derived from the Ed25519 seed, so stealing the Ed25519
seed does not yield the ML-DSA-65 half. A hybrid proof is accepted only when
both signatures verify, the source public key is present, and that key binds
to the claimed node id. A legacy origin can omit its key and use its node-id
bytes; if it carries a key, that key must bind to the ID.

## Source anchors

- `crates/database/pinc/src/seed.rs` defines `PeerSeeds`, persists both 32-byte
  seeds, and migrates a legacy 32-byte Ed25519 key file by generating one
  independent ML-DSA-65 seed.
- `crates/database/pinc/src/identity.rs` concatenates the two stored seeds
  without deriving either half and builds the tagged node id from both public
  keys.
- `crates/database/pinc/src/serve.rs` verifies a signed sender with the checks
  represented by the model.
- `crates/database/pinc/src/topics.rs` authenticates and verifies origins,
  including the legacy Ed25519 form and the hybrid form.
- `crates/database/pinc/src/local_link/proof.rs` binds local-link proofs to
  the complete peer identity and preserves the legacy message encodings.

## Model

`PincHybridIdentity.tla` models the concrete `NodeId::matches` and
`verify_node` rules: exact key lengths (32 bytes for Ed25519, 1,984 for the
hybrid key), mismatch before length/signature checks, both signature halves
(64-byte Ed25519, 3,373-byte hybrid signature), `04.` plus 64 lowercase hex for
hybrid node ids, and the 64- or 5,357-byte local-link proof forms. Acceptance is
computed from these operators over representative node, key and signature
records. Literal expected results check error precedence as well as success.
RED cases also exercise text parsing, proof lengths and restart stability.
Two stored seed pairs share an Ed25519 seed and differ in the ML-DSA-65 seed; a
thief who steals the Ed25519 seed computes what it can from it. One RED case
derives the ML-DSA-65 seed, so the thief obtains it.
P-256 (`02.`) and ML-DSA-65 (`03.`) are valid in pinc but outside this model.

`proofs/lean/PincHybridIdentity.lean` models `NodeId::matches`, `verify`,
`verify_node`, `verify_origin`, exact key/signature lengths, the hybrid node-id
encoding, and the identity named by two stored seeds: the same pair names the
same identity, and changing only the ML-DSA-65 seed changes it. It treats the
hash digest and signature half outcomes as crypto boundaries.

`PincLocalLinkIdentity.lean` proves the local-link kind/payload round trip,
that the tag alone determines the decoded kind, and that a legacy-sized
signature cannot be accepted as a hybrid proof. Exact-length payloads are
an input to the round trip; cryptographic acceptance is the separate law
above. The actual radio-link tests exercise both laws together.

## Boundary

The model does not prove Ed25519 or ML-DSA-65 soundness, BLAKE3 collision resistance, the pinc wire handshake, or transport
authentication. Those are properties of the cryptographic libraries and
upstream pinc.

## Upstream pinc proofs

DefraDB patches `pinc` 0.1.0 via `vendor/pinc` to add `Identity::from_seed_alg`.
These upstream proofs are pinned to the base revision in `vendor/pinc/.cargo_vcs_info.json`,
not a proof of the local patch:

- [Handshake.tla](https://github.com/sourcenetwork/pinc/blob/21e83b64b877ef3ee2489629b4827963a91b5316/proofs/tla/Handshake.tla)
  with `Handshake_xbroken.cfg`, `Handshake_pskleak.cfg` and
  `Handshake_bothbroken.cfg` model X25519 failure, pre-shared-secret leakage,
  and failure of both X25519 and ML-KEM respectively. Signatures remain ideal;
- [TraceHandshake.tla](https://github.com/sourcenetwork/pinc/blob/21e83b64b877ef3ee2489629b4827963a91b5316/proofs/tla/TraceHandshake.tla)
  validates a recorded handshake trace;
- [CryptoIdentity.tla](https://github.com/sourcenetwork/pinc/blob/21e83b64b877ef3ee2489629b4827963a91b5316/proofs/tla/CryptoIdentity.tla)
  and [CryptoIdentity.lean](https://github.com/sourcenetwork/pinc/blob/21e83b64b877ef3ee2489629b4827963a91b5316/proofs/lean/Pinc/CryptoIdentity.lean)
  model the identity primitives;
- [HandshakeHybrid.lean](https://github.com/sourcenetwork/pinc/blob/21e83b64b877ef3ee2489629b4827963a91b5316/proofs/lean/Pinc/HandshakeHybrid.lean)
  proves the hybrid handshake case.

DefraDB does not copy those proofs here. This model covers the extra checks
DefraDB applies when it turns a pinc transport identity into an origin, a
signed-sender authority or a local-link peer: exact lengths, `04.`+64-hex
text, and mismatch-first node-id binding. Pinc's `verify_node` and `NodeId`
are the shared pinned dependency.
