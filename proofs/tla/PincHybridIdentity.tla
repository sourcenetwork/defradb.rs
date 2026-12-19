---- MODULE PincHybridIdentity ----
\* The story, in plain words.
\*
\* A pinc node starts from two independently stored seeds: an Ed25519 seed and
\* an ML-DSA-65 seed. Together they name one hybrid identity. A peer proves a
\* hybrid identity with a public key and signatures for both halves. The
\* receiver accepts the proof only when both halves verify and the public key
\* hashes to the claimed node id.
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
\*   3. the same stored seed pair starts as a different hybrid identity
\*      (INV_StableIdentity);
\*   4. stealing the Ed25519 seed yields the ML-DSA-65 seed or its signatures
\*      (INV_NoMlDsaFromStolenEdSeed);
\*   5. keeping one Ed25519 seed and changing the ML-DSA-65 seed leaves the
\*      identity unchanged (INV_DifferentMlDsaChangesIdentity).
\*
\* Each verification guard has a RED configuration:
\*   * MC_PincHybridIdentity_Red_NoEd disables the Ed25519 check;
\*   * MC_PincHybridIdentity_Red_NoMlDsa disables the ML-DSA-65 check;
\*   * MC_PincHybridIdentity_Red_NoKeyPresent accepts a missing hybrid key;
\*   * MC_PincHybridIdentity_Red_NoKeyBinding accepts a mismatched hybrid key;
\*   * MC_PincHybridIdentity_Red_NoLegacyBinding accepts a mismatched legacy key;
\*   * MC_PincHybridIdentity_Red_DerivedSeed derives the ML-DSA-65 seed from
\*     the Ed25519 seed, so a thief obtains both halves.
\*
\* Rust: crates/database/pinc/src/identity.rs peer_id_from_seeds, PincIdentity::from_seeds,
\* hybrid_seed; crates/database/pinc/src/seed.rs PeerSeeds, load_or_generate_seeds;
\* crates/database/pinc/src/serve.rs verify_signed_sender;
\* crates/database/pinc/src/topics.rs authenticate_origin, verify_origin.
\* The same guards apply to local_link/proof.rs Handshake::check: a legacy
\* proof uses the node-id key; a hybrid proof carries its exact-length key
\* and verifies both halves through pinc_crypto::verify_node. Here an origin
\* is the complete claimed NodeId, including its algorithm, not its bytes alone.
EXTENDS Naturals

CONSTANTS
  Seed1,            \* the Ed25519 seed in the first stored pair
  MlSeed1,          \* the ML-DSA-65 seed in the first stored pair
  Seed2,            \* the Ed25519 seed in the second stored pair
  MlSeed2,          \* the ML-DSA-65 seed in the second stored pair
  Identity1,        \* the hybrid identity of <<Seed1, MlSeed1>>
  Identity2,        \* the hybrid identity of <<Seed2, MlSeed2>>
  CheckEd,          \* TRUE: verify the Ed25519 half
  CheckMlDsa,       \* TRUE: verify the ML-DSA-65 half
  CheckKeyPresent,  \* TRUE: require a hybrid origin's carried public key
  CheckKeyBinding,  \* TRUE: bind a hybrid public key to its claimed node id
  CheckLegacyBinding, \* TRUE: bind a carried legacy key to its claimed node id
  DeriveMlDsa       \* TRUE: the defective design derives ML-DSA-65 from Ed25519

StoredSeeds == {<<Seed1, MlSeed1>>, <<Seed2, MlSeed2>>}
Identities == {Identity1, Identity2}
OriginKinds == {"legacyEd25519", "hybrid"}

\* The deterministic mapping from a stored seed pair to its hybrid identity.
HybridIdentity(seeds) == IF seeds = <<Seed1, MlSeed1>> THEN Identity1 ELSE Identity2

VARIABLES
  started,             \* TRUE once the node has loaded its identity
  storedSeeds,         \* the two stored seeds the current start used
  identity,            \* the hybrid identity the current start loaded
  attackerHasEdSeed,   \* TRUE once an attacker stole the Ed25519 seed
  attackerHasMlDsa,    \* TRUE once the attacker can derive or sign with ML-DSA-65
  originKind,          \* the claimed origin: legacy Ed25519 or hybrid
  edValid,             \* whether the current proof's Ed25519 half verifies
  mlDsaValid,          \* whether the current proof's ML-DSA-65 half verifies
  publicKeyPresent,    \* whether this origin carries SourcePublicKey
  keyMatches,          \* whether that public key binds to the claimed node id
  auth,                \* the current proof outcome: none, accepted or rejected
  seedsSeen            \* the stored pairs this node has started with

vars == <<started, storedSeeds, identity, attackerHasEdSeed, attackerHasMlDsa,
          originKind, edValid, mlDsaValid, publicKeyPresent, keyMatches, auth,
          seedsSeen>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ started \in BOOLEAN
  /\ storedSeeds \in StoredSeeds
  /\ identity \in Identities
  /\ attackerHasEdSeed \in BOOLEAN
  /\ attackerHasMlDsa \in BOOLEAN
  /\ originKind \in OriginKinds
  /\ edValid \in BOOLEAN
  /\ mlDsaValid \in BOOLEAN
  /\ publicKeyPresent \in BOOLEAN
  /\ keyMatches \in BOOLEAN
  /\ auth \in {"none", "accepted", "rejected"}
  /\ seedsSeen \subseteq StoredSeeds

\* Nothing has started and no proof has been checked.
Init ==
  /\ started = FALSE
  /\ storedSeeds \in StoredSeeds
  /\ identity = HybridIdentity(storedSeeds)
  /\ attackerHasEdSeed = FALSE
  /\ attackerHasMlDsa = FALSE
  /\ originKind = "legacyEd25519"
  /\ edValid = FALSE
  /\ mlDsaValid = FALSE
  /\ publicKeyPresent = FALSE
  /\ keyMatches = FALSE
  /\ auth = "none"
  /\ seedsSeen = {}

\* Load the hybrid identity named by stored seed pair s.
Start(s) ==
  /\ s \in StoredSeeds
  /\ started' = TRUE
  /\ storedSeeds' = s
  /\ identity' = HybridIdentity(s)
  /\ seedsSeen' = seedsSeen \cup {s}
  /\ UNCHANGED <<attackerHasEdSeed, attackerHasMlDsa, originKind, edValid,
                 mlDsaValid, publicKeyPresent, keyMatches, auth>>

\* An attacker steals the stored Ed25519 seed. The ML-DSA-65 half is safe
\* unless the defective design derived it from that Ed25519 seed.
StealEdSeed ==
  /\ attackerHasEdSeed' = TRUE
  /\ attackerHasMlDsa' = DeriveMlDsa
  /\ UNCHANGED <<started, storedSeeds, identity, originKind, edValid, mlDsaValid,
                 publicKeyPresent, keyMatches, auth, seedsSeen>>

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
  /\ UNCHANGED <<started, storedSeeds, identity, attackerHasEdSeed,
                 attackerHasMlDsa, seedsSeen>>

Next ==
  \/ \E s \in StoredSeeds : Start(s)
  \/ StealEdSeed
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

\* A node that used a stored seed pair reports exactly the hybrid identity
\* that pair names.
INV_StableIdentity == identity = HybridIdentity(storedSeeds)

\* Stealing the Ed25519 seed never yields the independent ML-DSA-65 half.
INV_NoMlDsaFromStolenEdSeed == attackerHasEdSeed => ~attackerHasMlDsa

\* Two identities with the same Ed25519 seed and different ML-DSA-65 seeds
\* are distinct.
INV_DifferentMlDsaChangesIdentity ==
  (Seed1 = Seed2 /\ MlSeed1 # MlSeed2) => Identity1 # Identity2
====
