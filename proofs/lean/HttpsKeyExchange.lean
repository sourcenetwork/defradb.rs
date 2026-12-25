-- A client offers groups in preference order. The node picks the first
-- group it supports. Hybrid goes first, with X25519 for classical peers.
-- Correspondence: crates/building-blocks/net/src/tls.rs, provider; the group
-- order comes from rustls with prefer-post-quantum enabled unconditionally by
-- the net crate's rustls dependency.

namespace HttpsKeyExchange

-- The groups relevant to the preference and fallback rules.
inductive Group where
  -- A TLS 1.3 hybrid X25519 and ML-KEM-768 exchange.
  | hybrid
  -- A classical X25519 exchange.
  | x25519
  deriving DecidableEq

-- The native client offers these groups in this order.
def preference : List Group := [.hybrid, .x25519]

-- Scan the client offer for the first group the server supports.
def choose (offer supported : List Group) : Option Group :=
  offer.find? (fun group => supported.contains group)

-- A client using the configured offer gets hybrid.
theorem hybrid_first : choose preference [.x25519, .hybrid] = some .hybrid := by
  decide

-- A peer supporting only classical X25519 gets X25519.
theorem classical_fallback : choose [.x25519] preference = some .x25519 := by
  decide

end HttpsKeyExchange
