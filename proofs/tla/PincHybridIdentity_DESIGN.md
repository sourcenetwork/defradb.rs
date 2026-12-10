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

`PincHybridIdentity.tla` models one origin proof, the two signature checks, the
source-key presence and binding checks, and the two accepted origin forms. The
RED configurations remove each signature, key-presence, hybrid-binding or
legacy-binding check separately. The GREEN configuration keeps every check;
a valid legacy origin needs no ML-DSA signature and may omit its public key.

`proofs/lean/PincHybridIdentity.lean` proves the branch conditions and records
the exact domain separator. It deliberately treats the SHA-256 digest as an
input: the proof covers identity derivation structure and origin acceptance,
not the cryptographic hash primitive.

`PincLocalLinkIdentity.lean` proves the local-link kind/payload round trip,
that the tag alone determines the decoded kind, and that a legacy-sized
signature cannot be accepted as a hybrid proof. Exact-length payloads are
an input to the round trip; cryptographic acceptance is the separate law
above. The actual radio-link tests exercise both laws together.

## Boundary

The model does not prove Ed25519 or ML-DSA-65 soundness, SHA-256 collision
resistance, wire encoding, or transport authentication. Those are properties of
the cryptographic libraries and their call sites. The bounded TLA+ instances
exhaust the branch combinations for one proof; they are not a proof of key
generation for every byte string.
