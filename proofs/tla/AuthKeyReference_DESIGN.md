# AuthKeyReference

`AuthKeyReference.tla` models bearer-token key selection after the compact
ML-DSA-65 token form landed. A version 2 token carries its key reference in
the protected header's `kid` and omits the full key in `sub` and the DID in
`iss`; a legacy token keeps those two self-contained claims.

The Rust source the model follows is:

- `crates/building-blocks/identity/src/token/mod.rs` `new_token_with_format` and
  `from_token_with_resolver`: the token encoder chooses the compact form for
  ML-DSA-65 and the legacy form for every other key type; the decoder parses
  the protected header, resolves a key reference before verifying the
  signature, and retains the legacy `sub`/`iss` checks.
- `crates/building-blocks/identity/src/token/decoding.rs` `parse_header` and
  `verify_with_public_key`.
- `crates/building-blocks/identity/src/key_resolver.rs` `key_reference` and
  `ConfiguredKeys::resolve`: the key reference is the SHA-256 digest of the
  key type and public key; the configured-key resolver returns only a key
  whose public bytes produce that reference.
- `crates/foundation/defra-core/src/signing/identity_store.rs`
  `find_configured_public_key`: the process-wide configured signing identities
  are the default resolver.

The TLA+ model walks the receiver check by check: header version and
algorithm, configured-reference lookup, resolved-key type, reference
re-computation, absence of full-key identity claims, signature verification,
and the legacy issuer/DID check. `Mode = "Green"` keeps every guard; one
RED configuration removes each guard and the corresponding accepted-token
invariant fails. `AuthKeyReference.lean` proves the purely functional half:
the compact claim shape has zero identity-claim bytes independent of the
public key and DID, other key types retain the full-key encoding, and a
resolved key is accepted only when its type and computed reference match the
token.

The SHA-256 collision resistance and signature soundness are crypto
boundaries; the model binds the shape and order of the checks around them.
