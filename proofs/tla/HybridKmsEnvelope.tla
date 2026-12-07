---- MODULE HybridKmsEnvelope ----
\* A requester asks for a document key. An upgraded responder refuses the
\* old request and wraps a reply to a hybrid request. An observer who knows
\* only one private key cannot open that reply.
\* Rust anchors: crates/database/p2p/src/kms/pubsub_transport.rs dispatch_incoming;
\* crates/foundation/crypto/src/encryption/hybrid_ecies.rs derive_keys, open.
CONSTANT AllowLegacyRelease, RequireBoth
VARIABLES request, reply, opened
vars == <<request, reply, opened>>

\* Start before either a request or a reply exists.
Init == /\ request = "None"
        /\ reply = "None"
        /\ opened = "None"

\* The requester can choose the hybrid or legacy topic at the start.
Ask(topic) == /\ request = "None"
              /\ request' = topic
              /\ UNCHANGED <<reply, opened>>

\* Model only the envelope decision for a key that policy permits serving.
Answer == /\ request # "None"
          /\ reply = "None"
          /\ reply' = IF request = "Hybrid" THEN "HybridKey"
                      ELSE IF AllowLegacyRelease THEN "ClassicalKey"
                      ELSE "Refused"
          /\ UNCHANGED <<request, opened>>

\* Cryptography is abstracted by what private inputs are needed to open a reply.
Open(keys) == /\ reply = "HybridKey"
              /\ opened = "None"
              /\ IF RequireBoth THEN keys = "Both" ELSE keys # "Neither"
              /\ opened' = keys
              /\ UNCHANGED <<request, reply>>

\* A request, reply, or attempt to open is the next step.
Next == Ask("Legacy") \/ Ask("Hybrid") \/ Answer
        \/ Open("Both") \/ Open("OnlyX25519") \/ Open("OnlyMlKem") \/ Open("Neither")
Spec == Init /\ [][Next]_vars

\* No successful reply may carry a classical envelope.
NoClassicalReply == reply # "ClassicalKey"

\* Any open requires both private keys under the hybrid crypto assumption.
NeedsBothKeys == opened \in {"None", "Both"}
====
