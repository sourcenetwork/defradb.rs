---- MODULE HybridRotationRecovery ----
\* The story, in plain words.
\*
\* A Vera worker co-signs its requests with an ML-DSA command key. The key
\* has a generation: 1 at enrollment, 2 after one rotation. The worker asks
\* to rotate by journaling a rotation request, signed by the key it
\* replaces (generation 1), and stores the generation 2 key in its keyring
\* (crates/engine/vera/src/vera_rs/worker.rs NativeWorker::stage_hybrid_signing).
\*
\* Then, in any order:
\*   - the node certifies the rotation: the active term now names
\*     generation 2 (the node's state, `certified`);
\*   - the worker learns it and signs with generation 2 from then on
\*     (NativeWorker::activate_staged_key, stored_rotation_key);
\*   - a takeover voids the certification at a cut before it: the active
\*     term names generation 1 again, and the journaled rotation must be
\*     replayed (NativeWorker::recover_wire, follow::reconcile);
\*   - the worker's process restarts: it forgets the key it signed with and
\*     opens again from its directory and keyring (NativeWorker::open).
\*
\* What must never happen:
\*   - a replayed rotation is signed by any key but the one it replaces,
\*     so Vera refuses it forever and the pending request never clears;
\*   - a worker restarted after the term certified generation 2 cannot
\*     load that key, so it can sign nothing.
\*
\* Each guard has a switch, and a RED configuration turns it off.

EXTENDS Naturals

\* TRUE: recover_wire replays a rotation's wire as journaled, signed by the
\* key it replaces, instead of signing it again with the active key.
CONSTANT KeepsRotationWire
\* TRUE: open loads the stored rotation keys, so a worker opened without a
\* retained keyring still has the generation 2 key.
CONSTANT LoadsRotationKeys

\* certified: the generation the active term names (1 or 2).
\* active: the generation the worker signs with; 0 when it holds no key.
\* sig: the generation the pending rotation's wire is signed with; 0 when
\*   nothing is pending.
\* held: the rotation keys in the worker's memory (TRUE = generation 2 key).
\* voided: whether the one takeover in this run already happened.
\* stuck: the worker needed a key it does not hold.
VARIABLES certified, active, sig, held, voided, stuck

\* All the variables, for UNCHANGED.
vars == <<certified, active, sig, held, voided, stuck>>

\* Every variable holds a value of the expected shape.
TypeOK ==
  /\ certified \in {1, 2}                   \* the term names gen 1 or 2
  /\ active \in {0, 1, 2}                   \* the worker's signing key
  /\ sig \in {0, 1, 2}                      \* the pending wire's signer
  /\ held \in BOOLEAN                       \* gen 2 key in memory
  /\ voided \in BOOLEAN                     \* a takeover happened
  /\ stuck \in BOOLEAN                      \* a key was missing

\* At the start the worker signs with generation 1, has journaled the
\* rotation signed by generation 1, and holds the staged generation 2 key.
Init ==
  /\ certified = 1                          \* the term names gen 1
  /\ active = 1                             \* the worker signs with gen 1
  /\ sig = 1                                \* the rotation, signed by gen 1
  /\ held = TRUE                            \* the staged gen 2 key
  /\ voided = FALSE                         \* no takeover yet
  /\ stuck = FALSE                          \* nothing missing

\* The node certifies the pending rotation: it takes only a rotation signed
\* by the generation the term names, and its receipt clears the pending wire.
Certify ==
  /\ sig = 1 /\ certified = 1               \* a valid rotation is pending
  /\ certified' = 2                         \* the term names gen 2
  /\ sig' = 0                               \* the pending wire is confirmed
  /\ UNCHANGED <<active, held, voided, stuck>>

\* The worker learns the term names a generation it does not sign with, and
\* switches to that generation's key, if it holds it.
Activate ==
  /\ active # 0 /\ active # certified       \* behind the term
  /\ IF certified = 2 /\ ~held              \* the gen 2 key is missing?
     THEN /\ stuck' = TRUE                  \* it cannot sign
          /\ UNCHANGED active
     ELSE /\ active' = certified            \* it signs with the term's key
          /\ UNCHANGED stuck
  /\ UNCHANGED <<certified, sig, held, voided>>

\* A takeover at a cut before the certification voids it: the term names
\* generation 1 again, and the rotation is pending again, as journaled.
Void ==
  /\ ~voided /\ certified = 2               \* once, after a certification
  /\ certified' = 1                         \* the term names gen 1 again
  /\ sig' = 1                               \* the journaled rotation is owed
  /\ voided' = TRUE                         \* the takeover happened
  /\ UNCHANGED <<active, held, stuck>>

\* The reconcile replays the pending rotation. With KeepsRotationWire it
\* sends the wire as journaled; without, it signs it again with the key
\* the worker signs with now.
Replay ==
  /\ sig # 0 /\ active # 0                  \* something to replay, a key
  /\ sig' = IF KeepsRotationWire THEN sig ELSE active \* who signs the replay
  /\ UNCHANGED <<certified, active, held, voided, stuck>>

\* The worker's process restarts and opens again without a retained
\* keyring. It loads its generation 1 seed; with LoadsRotationKeys it loads
\* the stored rotation keys too. It then signs with the term's generation.
Restart ==
  /\ held' = LoadsRotationKeys              \* what open loads
  /\ IF certified = 2 /\ ~LoadsRotationKeys \* the gen 2 key not loaded?
     THEN /\ stuck' = TRUE                  \* it cannot sign
          /\ active' = 0                    \* and holds no usable key
     ELSE /\ active' = certified            \* it signs with the term's key
          /\ UNCHANGED stuck
  /\ UNCHANGED <<certified, sig, voided>>

\* Any one of the steps.
Next == Certify \/ Activate \/ Void \/ Replay \/ Restart

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A pending rotation is always signed by the key it replaces, so Vera can
\* take it whenever the term names that key.
INV_RotationSignedByReplacedKey == sig # 0 => sig = 1

\* The worker never needs a key it does not hold.
INV_NeverStuck == ~stuck
====
