---- MODULE PincHybridIdentity ----
\* The story, in plain words.
\*
\* A pinc node starts from one stored seed. It derives a hybrid identity from
\* that seed: the Ed25519 half and the ML-DSA-65 half. A peer proves a hybrid
\* identity with a public key and signatures for both halves. The receiver
\* accepts the proof only when both halves verify and the public key hashes to
\* the claimed node id.
\*
\* An older peer has only an untagged Ed25519 node id. Its public key is the
\* node id itself, so a relayed origin from it is accepted with the Ed25519
\* half alone when no key is carried. A carried legacy key must still name
\* that same node. A hybrid origin cannot use that fallback: its tagged node id is
\* a digest, so the source public key must be present and bind to the id.
\*
\* What must never happen:
\*   1. one valid signature half carries a hybrid peer whose other half is
\*      invalid (INV_NoSingleHalfAuthentication);
\*   2. a hybrid origin without a public key, or with a key for another node,
\*      is accepted (the same invariant);
\*   3. the same stored seed starts as a different hybrid identity
\*      (INV_StableIdentity).
\*
\* Each verification guard has a RED configuration:
\*   * MC_PincHybridIdentity_Red_NoEd disables the Ed25519 check;
\*   * MC_PincHybridIdentity_Red_NoMlDsa disables the ML-DSA-65 check;
\*   * MC_PincHybridIdentity_Red_NoKeyPresent accepts a missing hybrid key;
\*   * MC_PincHybridIdentity_Red_NoKeyBinding accepts a mismatched hybrid key;
\*   * MC_PincHybridIdentity_Red_NoLegacyBinding accepts a mismatched legacy key.
\*
\* Rust: crates/database/pinc/src/identity.rs peer_id_from_seed, PincIdentity::from_ed_seed,
\* hybrid_seed; crates/database/pinc/src/serve.rs verify_signed_sender;
\* crates/database/pinc/src/topics.rs authenticate_origin, verify_origin.
\* The same guards apply to local_link/proof.rs Handshake::check: a legacy
\* proof uses the node-id key; a hybrid proof carries its exact-length key
\* and verifies both halves through pinc_crypto::verify_node. Here an origin
\* is the complete claimed NodeId, including its algorithm, not its bytes alone.
EXTENDS Naturals

CONSTANTS
  Seed1,            \* the first stored seed a run may start from
  Seed2,            \* the second stored seed a run may start from
  Identity1,        \* the hybrid identity Seed1 names
  Identity2,        \* the hybrid identity Seed2 names
  CheckEd,          \* TRUE: verify the Ed25519 half
  CheckMlDsa,       \* TRUE: verify the ML-DSA-65 half
  CheckKeyPresent,  \* TRUE: require a hybrid origin's carried public key
  CheckKeyBinding,  \* TRUE: bind a hybrid public key to its claimed node id
  CheckLegacyBinding \* TRUE: bind a carried legacy key to its claimed node id

Seeds == {Seed1, Seed2}
Identities == {Identity1, Identity2}
OriginKinds == {"legacyEd25519", "hybrid"}

\* The deterministic migration from a stored seed to its hybrid identity.
HybridIdentity(s) == IF s = Seed1 THEN Identity1 ELSE Identity2

VARIABLES
  started,          \* TRUE once the node has loaded its identity
  seed,             \* the stored seed the current start used
  identity,         \* the hybrid identity the current start loaded
  originKind,       \* the claimed origin: legacy Ed25519 or hybrid
  edValid,          \* whether the current proof's Ed25519 half verifies
  mlDsaValid,       \* whether the current proof's ML-DSA-65 half verifies
  publicKeyPresent, \* whether this origin carries SourcePublicKey
  keyMatches,       \* whether that public key binds to the claimed node id
  auth,             \* the current proof outcome: none, accepted or rejected
  seedsSeen         \* the seeds this node has started with

vars == <<started, seed, identity, originKind, edValid, mlDsaValid,
          publicKeyPresent, keyMatches, auth, seedsSeen>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ started \in BOOLEAN
  /\ seed \in Seeds
  /\ identity \in Identities
  /\ originKind \in OriginKinds
  /\ edValid \in BOOLEAN
  /\ mlDsaValid \in BOOLEAN
  /\ publicKeyPresent \in BOOLEAN
  /\ keyMatches \in BOOLEAN
  /\ auth \in {"none", "accepted", "rejected"}
  /\ seedsSeen \subseteq Seeds

\* Nothing has started and no proof has been checked.
Init ==
  /\ started = FALSE
  /\ seed \in Seeds
  /\ identity = HybridIdentity(seed)
  /\ originKind = "legacyEd25519"
  /\ edValid = FALSE
  /\ mlDsaValid = FALSE
  /\ publicKeyPresent = FALSE
  /\ keyMatches = FALSE
  /\ auth = "none"
  /\ seedsSeen = {}

\* Load the hybrid identity derived from seed s.
Start(s) ==
  /\ s \in Seeds
  /\ started' = TRUE
  /\ seed' = s
  /\ identity' = HybridIdentity(s)
  /\ seedsSeen' = seedsSeen \cup {s}
  /\ UNCHANGED <<originKind, edValid, mlDsaValid, publicKeyPresent,
                 keyMatches, auth>>

\* Check one origin proof. Legacy Ed25519 uses its node id as the key, so the
\* Ed25519 half is enough only with no carried key or a correctly bound one.
\* Hybrid requires the source key, its binding to the
\* tagged node id, and both signature halves. Each enabled check must pass;
\* disabling a check lets that half's result pass.
Authenticate(kind, edOk, mlOk, keyPresent, keyMatchesNode) ==
  /\ started
  /\ kind \in OriginKinds
  /\ edOk \in BOOLEAN
  /\ mlOk \in BOOLEAN
  /\ keyPresent \in BOOLEAN
  /\ keyMatchesNode \in BOOLEAN
  /\ originKind' = kind
  /\ edValid' = edOk
  /\ mlDsaValid' = mlOk
  /\ publicKeyPresent' = keyPresent
  /\ keyMatches' = keyMatchesNode
  /\ auth' = IF kind = "legacyEd25519"
             THEN IF (CheckEd => edOk)
                     /\ ((CheckLegacyBinding /\ keyPresent) => keyMatchesNode)
                  THEN "accepted" ELSE "rejected"
             ELSE IF (CheckEd => edOk) /\ (CheckMlDsa => mlOk)
                    /\ (CheckKeyPresent => keyPresent)
                    /\ (CheckKeyBinding => keyMatchesNode)
                  THEN "accepted" ELSE "rejected"
  /\ UNCHANGED <<started, seed, identity, seedsSeen>>

Next ==
  \/ \E s \in Seeds : Start(s)
  \/ \E kind \in OriginKinds, edOk, mlOk, keyPresent, keyMatchesNode \in BOOLEAN :
       Authenticate(kind, edOk, mlOk, keyPresent, keyMatchesNode)

Spec == Init /\ [][Next]_vars

\* An accepted legacy origin has a valid Ed25519 half; an accepted hybrid
\* origin has both valid halves and a source key bound to its node id.
INV_NoSingleHalfAuthentication ==
  auth = "accepted" =>
    \/ (originKind = "legacyEd25519" /\ edValid
        /\ (publicKeyPresent => keyMatches))
    \/ (originKind = "hybrid" /\ publicKeyPresent /\ keyMatches
        /\ edValid /\ mlDsaValid)

\* A node that used a seed reports exactly the hybrid identity that seed names.
INV_StableIdentity == identity = HybridIdentity(seed)
====
