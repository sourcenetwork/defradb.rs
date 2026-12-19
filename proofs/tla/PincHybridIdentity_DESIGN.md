# Pinc Hybrid Identity

## Claim

A pinc node keeps accepting legacy Ed25519 origins while deriving a hybrid
Ed25519 and ML-DSA-65 identity from one stored peer seed. A hybrid proof is
accepted only when both signatures verify, the source public key is present,
and that key binds to the claimed node id. A legacy origin can omit its key
and use its node-id bytes; if it carries a key, that key must bind to the ID.

## Source anchors

- `crates/database/pinc/src/identity.rs:12` defines
  `HYBRID_SEED_CONTEXT` as `defradb/pinc/hybrid-ml-dsa-65-seed/v1`.
- `crates/database/pinc/src/identity.rs:61` feeds that domain separator and the
  stored seed to SHA-256 for the ML-DSA-65 seed.
- `crates/database/pinc/src/identity.rs` derives both identity halves and the
  tagged node id from one seed.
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
records. The RED configurations plant one concrete regression each (skip the
Ed25519 half, skip ML-DSA-65, accept a missing hybrid key, skip key binding, or
skip legacy key binding); the GREEN configuration keeps every check.

`proofs/lean/PincHybridIdentity.lean` models `NodeId::matches`, `verify`,
`verify_node`, `verify_origin`, exact key/signature lengths, the hybrid node-id
encoding, and the current deterministic one-seed identity. It treats the hash
digest and signature half outcomes as crypto boundaries. The independent
ML-DSA-65 seed and stolen-Ed25519-seed property are tracked by #4443 and will
replace this one-seed section when that change lands.

`PincLocalLinkIdentity.lean` proves the local-link kind/payload round trip,
that the tag alone determines the decoded kind, and that a legacy-sized
signature cannot be accepted as a hybrid proof. Exact-length payloads are
an input to the round trip; cryptographic acceptance is the separate law
above. The actual radio-link tests exercise both laws together.

## Boundary

The model does not prove Ed25519 or ML-DSA-65 soundness, SHA-256 collision
resistance, BLAKE3 collision resistance, the pinc wire handshake, or transport
authentication. Those are properties of the cryptographic libraries and
upstream pinc.

## Upstream pinc proofs

DefraDB consumes pinc 0.1.0 rather than implementing its handshake. The
upstream repository carries the handshake and identity proofs this layer relies
on:

- [Handshake.tla](https://github.com/sourcenetwork/pinc/blob/master/proofs/tla/Handshake.tla)
  with `Handshake_xbroken.cfg`, `Handshake_pskleak.cfg` and
  `Handshake_bothbroken.cfg` cover broken signature halves, pre-shared-secret
  leakage and both halves;
- [TraceHandshake.tla](https://github.com/sourcenetwork/pinc/blob/master/proofs/tla/TraceHandshake.tla)
  validates a recorded handshake trace;
- [CryptoIdentity.tla](https://github.com/sourcenetwork/pinc/blob/master/proofs/tla/CryptoIdentity.tla)
  and [CryptoIdentity.lean](https://github.com/sourcenetwork/pinc/blob/master/proofs/lean/Pinc/CryptoIdentity.lean)
  model the identity primitives;
- [HandshakeHybrid.lean](https://github.com/sourcenetwork/pinc/blob/master/proofs/lean/Pinc/HandshakeHybrid.lean)
  proves the hybrid handshake case.

DefraDB does not copy those proofs here. This model covers the extra checks
DefraDB applies when it turns a pinc transport identity into an origin, a
signed-sender authority or a local-link peer: exact lengths, `04.`+64-hex
text, and mismatch-first node-id binding. Pinc's `verify_node` and `NodeId`
are the shared pinned dependency.
