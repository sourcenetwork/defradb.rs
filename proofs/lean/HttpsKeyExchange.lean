/-!
# HTTPS key exchange: hybrid preference and classical compatibility

The node's TLS provider is `rustls::crypto::aws_lc_rs::default_provider()` in
`crates/building-blocks/net/src/tls.rs`. The rustls dependency in
`crates/building-blocks/net/Cargo.toml` unconditionally enables the
`prefer-post-quantum` group ordering. The server picks the first group in the
client's offer that it supports: a TLS 1.3 client offering hybrid first gets
X25519MLKEM768, a classical-only client falls back to X25519, and a TLS 1.2
client can use P-256.

These lemmas prove the preference rule itself. That rustls implements the
handshake, group selection and TLS 1.2 fallback is the library boundary; the
Testo test `https_negotiates_hybrid_and_accepts_classical_clients` binds it to
the running node and records the negotiated groups.
-/

namespace HttpsKeyExchange

/-- The key-exchange groups relevant to the node's TLS configuration. -/
inductive Group where
  /-- TLS 1.3 X25519MLKEM768, preferred by the node's provider. -/
  | hybrid
  /-- TLS 1.3 classical X25519. -/
  | x25519
  /-- TLS 1.2 classical P-256. -/
  | p256
  deriving DecidableEq, Repr

/-- The TLS 1.3 client offer order produced with `prefer-post-quantum`. -/
def tls13Preference : List Group := [.hybrid, .x25519]

/-- The TLS 1.2 classical group list exposed by the provider. -/
def tls12Preference : List Group := [.p256]

/-- Pick the first client-offered group the server supports. -/
def choose (offer supported : List Group) : Option Group :=
  offer.find? (fun group => supported.contains group)

/-- Promise: a hybrid-first TLS 1.3 client with hybrid support gets hybrid. -/
theorem hybrid_first : choose tls13Preference [.x25519, .hybrid] = some .hybrid := by
  decide

/-- Promise: a client that offers only classical X25519 still connects. -/
theorem classical_fallback : choose [.x25519] tls13Preference = some .x25519 := by
  decide

/-- Promise: a TLS 1.2 client offering P-256 uses the classical TLS 1.2 group. -/
theorem tls12_fallback : choose tls12Preference [.hybrid, .x25519, .p256] = some .p256 := by
  decide

/-- Promise: if the server supports hybrid and a TLS 1.3 client offers hybrid
first, the selection cannot downgrade to a classical group. -/
theorem hybrid_offer_never_downgrades
    (supported : List Group) (offersHybrid : .hybrid ∈ supported) :
    choose [.hybrid, .x25519] supported = some .hybrid := by
  unfold choose
  simp [offersHybrid]

end HttpsKeyExchange
