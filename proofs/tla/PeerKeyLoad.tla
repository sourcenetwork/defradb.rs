---- MODULE PeerKeyLoad ----
\* The story, in plain words.
\*
\* A node needs one peer key: the identity other peers know it by. Its store
\* is started again and again, and each start finds the key one of three
\* ways:
\*   * plain: no key option. The node uses the key in its store, making one
\*     there on the first start;
\*   * keyring: an application keyring holds the key, in two halves: an
\*     Ed25519 key and an ML-DSA-65 seed. The store records the identity the
\*     two make together, so the node always comes back with that keyring. An
\*     older build recorded the Ed25519 half alone; the next start completes
\*     the pair once. The keyring can lose or change its ML-DSA-65 half
\*     between starts (a partial restore, a deleted entry);
\*   * start key: the caller hands in a key for this start only, as Go's
\*     P2PPrivateKey does. The node uses it as given.
\*
\* A start key must behave like an option of that one start. It is never
\* refused because of what earlier starts left in the store, and it leaves
\* the store exactly as it found it, so a later start without it carries on
\* with the store's own key as if the start key had never been used.
\*
\* What must never happen:
\*   1. a start with a start key is refused - INV_StartKeyStarts;
\*   2. a plain start is refused because an earlier start key left its mark
\*      in the store - INV_StartKeyLeavesNoMark;
\*   3. the key a plain start uses changes because a start key was used in
\*      between - INV_PlainKeyStable;
\*   4. a keyring that lost or changed one half starts the node under another
\*      identity than its last keyring start - INV_KeyringIdentityStable.
\*
\* Each guard has a RED configuration that removes it:
\*   * StartKeyUnchecked: a start key skips the checks the keyring path makes
\*     against the store (Red_StartKeyChecked);
\*   * StartKeyNotRecorded: a start key records nothing in the store
\*     (Red_StartKeyRecorded);
\*   * RecordBothHalves: the store records and checks both halves of a
\*     keyring key, not the Ed25519 half alone (Red_RecordEdOnly).
\*
\* Rust: crates/entry-points/defra-node/src/peer_key.rs load_with_keyring, load_or_create,
\* StartPeerKey; crates/entry-points/defra-node/src/pinc_runtime.rs setup_pinc, which
\* passes the start key
\* in; crates/entry-points/ffi/src/node/mod.rs, which maps p2p_private_key onto it.
EXTENDS Naturals

CONSTANTS
  Keys,                \* the keys a keyring or a caller may bring
  None,                \* stands for "no key here"
  MaxStarts,           \* how many starts a run makes (bounds TLC)
  StartKeyUnchecked,   \* TRUE: a start key is not checked against the store
  StartKeyNotRecorded, \* TRUE: a start key writes nothing to the store
  MlSeeds,             \* the ML-DSA-65 seeds a keyring may hold or be given
  RecordBothHalves     \* TRUE: a keyring start records and checks both halves

\* A key, or none.
KeyOrNone == Keys \cup {None}

\* An ML-DSA-65 seed, or none.
MlOrNone == MlSeeds \cup {None}

VARIABLES
  plain,      \* the plaintext key the store holds, or None
  pinned,     \* the Ed25519 half of the keyring identity the store records, or None
  pinnedMl,   \* its ML-DSA-65 half, None when an older build recorded it
  starts,     \* how many starts have happened
  marked,     \* TRUE once a start key wrote to the store
  refusedSK,  \* TRUE once a start with a start key was refused
  refusedMark,\* TRUE once a plain start was refused over a start key's mark
  plainKey,   \* the key the last successful plain start used, or None
  plainMoved, \* TRUE once a plain start used another key than the one before
  ringKey,    \* the pair the last successful keyring start used, or None
  ringMoved   \* TRUE once a keyring start used another pair than the one before

vars == <<plain, pinned, pinnedMl, starts, marked, refusedSK, refusedMark, plainKey,
          plainMoved, ringKey, ringMoved>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ plain \in KeyOrNone
  /\ pinned \in KeyOrNone
  /\ pinnedMl \in MlOrNone
  /\ starts \in 0..MaxStarts
  /\ marked \in BOOLEAN
  /\ refusedSK \in BOOLEAN
  /\ refusedMark \in BOOLEAN
  /\ plainKey \in KeyOrNone
  /\ plainMoved \in BOOLEAN
  /\ ringKey \in (Keys \X MlSeeds) \cup {None}
  /\ ringMoved \in BOOLEAN

\* A new store holds nothing; a store an older build started with a keyring
\* holds the Ed25519 half of its identity. Nothing has happened yet.
Init ==
  /\ plain = None
  /\ pinned \in KeyOrNone
  /\ pinnedMl = None
  /\ starts = 0
  /\ marked = FALSE
  /\ refusedSK = FALSE
  /\ refusedMark = FALSE
  /\ plainKey = None
  /\ plainMoved = FALSE
  /\ ringKey = None
  /\ ringMoved = FALSE

\* Another start may happen while the run has starts left.
CanStart == starts < MaxStarts

\* A plain start (load_or_create). A store that records a keyring identity
\* refuses it (PeerKeyringRequired); otherwise it uses the store's key,
\* making one with key k on the first start.
PlainStart(k) ==
  /\ CanStart
  /\ starts' = starts + 1
  /\ IF pinned # None
     THEN \* Refused; remember when it was a start key's mark that refused it.
          /\ refusedMark' = (refusedMark \/ marked)
          /\ UNCHANGED <<plain, pinned, pinnedMl, marked, refusedSK, plainKey,
                         plainMoved, ringKey, ringMoved>>
     ELSE LET used == IF plain = None THEN k ELSE plain
          IN /\ plain' = used
             \* The key moved when an earlier plain start used another one.
             /\ plainMoved' = (plainMoved \/ (plainKey # None /\ plainKey # used))
             /\ plainKey' = used
             /\ UNCHANGED <<pinned, pinnedMl, marked, refusedSK, refusedMark, ringKey,
                            ringMoved>>

\* The store's record refuses a keyring holding the halves k and m: another
\* Ed25519 half, or, once both halves are recorded, a missing or another
\* ML-DSA-65 half.
RecordRefuses(k, m) ==
  \/ pinned # None /\ pinned # k
  \/ pinnedMl # None /\ pinnedMl # m

\* A keyring start (load_with_keyring with a keyring) that finds the Ed25519
\* key k and the ML-DSA-65 seed m, or None. A store with a plaintext key
\* refuses it (PlaintextPeerKey), as does one that records another identity
\* (KeyringIdentityMismatch) or a half the keyring lost (KeyringKeyMissing);
\* otherwise a missing seed is made, as fresh, and the store records the pair.
KeyringStart(k, m, fresh) ==
  /\ CanStart
  /\ starts' = starts + 1
  /\ IF plain # None \/ RecordRefuses(k, m)
     THEN UNCHANGED <<plain, pinned, pinnedMl, marked, refusedSK, refusedMark, plainKey,
                      plainMoved, ringKey, ringMoved>>
     ELSE LET seed == IF m = None THEN fresh ELSE m
          IN /\ pinned' = k
             \* The RED store records the Ed25519 half alone, as it did before.
             /\ pinnedMl' = IF RecordBothHalves THEN seed ELSE None
             \* The identity moved when an earlier keyring start used another pair.
             /\ ringMoved' = (ringMoved \/ (ringKey # None /\ ringKey # <<k, seed>>))
             /\ ringKey' = <<k, seed>>
             /\ UNCHANGED <<plain, marked, refusedSK, refusedMark, plainKey, plainMoved>>

\* A start with the start key k (StartPeerKey). With StartKeyUnchecked off it
\* is checked as a keyring start is, and may be refused; with
\* StartKeyNotRecorded off it records its identity as a keyring start does.
StartKeyStart(k) ==
  /\ CanStart
  /\ starts' = starts + 1
  /\ IF ~StartKeyUnchecked /\ (plain # None \/ (pinned # None /\ pinned # k))
     THEN /\ refusedSK' = TRUE
          /\ UNCHANGED <<plain, pinned, pinnedMl, marked, refusedMark, plainKey, plainMoved,
                         ringKey, ringMoved>>
     ELSE /\ pinned' = IF StartKeyNotRecorded THEN pinned ELSE k
          /\ marked' = (marked \/ ~StartKeyNotRecorded)
          /\ UNCHANGED <<plain, pinnedMl, refusedSK, refusedMark, plainKey, plainMoved, ringKey,
                         ringMoved>>

Next ==
  \E k \in Keys :
    \/ PlainStart(k)
    \/ \E m \in MlOrNone, fresh \in MlSeeds : KeyringStart(k, m, fresh)
    \/ StartKeyStart(k)

Spec == Init /\ [][Next]_vars

\* ---- what must hold in every state ----

\* A start with a start key always starts.
INV_StartKeyStarts == ~refusedSK

\* No plain start is refused over a mark a start key left in the store.
INV_StartKeyLeavesNoMark == ~refusedMark

\* Every successful plain start uses the same key as the one before it.
INV_PlainKeyStable == ~plainMoved

\* Every successful keyring start uses the same pair as the one before it.
INV_KeyringIdentityStable == ~ringMoved
====
