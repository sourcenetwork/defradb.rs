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

`PincHybridIdentity.tla` models the two stored seed pairs, one origin proof,
the two signature checks, the source-key presence and binding checks, and the
two accepted origin forms. The RED configurations remove each signature,
key-presence, hybrid-binding or legacy-binding check separately, and one
configuration derives ML-DSA-65 from Ed25519 so a seed thief obtains both
halves. The GREEN configuration keeps every check and uses two pairs with the
same Ed25519 seed and different ML-DSA-65 seeds; a valid legacy origin needs no
ML-DSA signature and may omit its public key.

`proofs/lean/PincHybridIdentity.lean` proves the branch conditions, that the
same seed pair names the same identity, and that changing only the ML-DSA-65
seed names a different identity.

`PincLocalLinkIdentity.lean` proves the local-link kind/payload round trip,
that the tag alone determines the decoded kind, and that a legacy-sized
signature cannot be accepted as a hybrid proof. Exact-length payloads are
an input to the round trip; cryptographic acceptance is the separate law
above. The actual radio-link tests exercise both laws together.

## Boundary

The model does not prove Ed25519 or ML-DSA-65 soundness, pinc's cryptographic
node-id encoding, wire encoding, or transport authentication. Those are
properties of the cryptographic libraries and their call sites. The bounded
TLA+ instances exhaust the branch combinations for one proof; they are not a
proof of key generation for every byte string.
