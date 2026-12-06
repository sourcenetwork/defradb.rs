--------------------------- MODULE HttpsKeyExchange ---------------------------
\* A client asks a node to agree on a key exchange. The native client offers hybrid first. The server uses the client’s offer
\* order and can still serve older clients.
\* Correspondence: net/src/tls.rs provider and ClientTls::config,
\* and http/src/tls.rs TlsConfig::from_pem_file. Rustls runs the handshake.

\* Each switch lets a check plant a single TLS configuration bug.
CONSTANTS ClientOffersHybridFirst, ServerSupportsHybrid, ServerSupportsClassical, ServerAllowsTls12
\* Remember which kind of client arrived and what the handshake selected.
VARIABLES client, group

\* Try peers with hybrid and classical shares, or with a TLS 1.2 offer.
Init ==
    /\ client \in {"hybrid", "classical", "tls12"}
    \* The handshake has not run yet.
    /\ group = "pending"

\* Pick the first usable group in the client offer or fail if the server has no match.
Negotiate ==
    /\ group = "pending"
    /\ group' =
        \* A TLS 1.2 peer can only use a classical group.
        IF client = "tls12" THEN IF ServerAllowsTls12 /\ ServerSupportsClassical THEN "p256" ELSE "failed"
        \* A modern peer can use hybrid if it offered it and the client put it first.
        ELSE IF client = "hybrid" /\ ServerSupportsHybrid /\ (ClientOffersHybridFirst \/ ~ServerSupportsClassical) THEN "hybrid"
        \* A peer with only a classical share can still agree on X25519.
        ELSE IF ServerSupportsClassical THEN "x25519" ELSE "failed"
    \* The same peer completes the handshake.
    /\ UNCHANGED client

\* After the handshake, the choice stands.
Next == Negotiate \/ (group # "pending" /\ UNCHANGED <<client, group>>)

\* A hybrid peer completes the handshake with the hybrid group.
HybridPreferred == client = "hybrid" => group \in {"pending", "hybrid"}
\* A classical TLS 1.3 peer completes the handshake with X25519.
ClassicalConnects == client = "classical" => group \in {"pending", "x25519"}
\* A TLS 1.2 peer completes the handshake with P-256.
Tls12Connects == client = "tls12" => group \in {"pending", "p256"}
=============================================================================
