---- MODULE MlDsaSignVerifyEmit ----
\* Story: an ML-DSA-65 signer produces a signature over a block, then the
\* builder either emits it as a signature block or refuses it. A produced
\* signature can be faulted; the guard must verify it before emission.
\* What must never happen: a parity or faulted signature reaches the block
\* store. Rust code modeled: MlDsa65PrivateKey::sign in
\* crates/foundation/crypto/src/keys/ml_dsa.rs and compute_signature,
\* compute_signature_prepared, verify_ml_dsa_signature in
\* crates/database/db/src/block/builder/mod.rs.
EXTENDS Naturals

\* TRUE verifies a produced signature before it can be emitted.
CONSTANT CheckSignature

\* The step the signer is in: idle, produced, ready, refused, or emitted.
VARIABLES phase, signatureGood, emitted, badEmitted

\* All variables together, for steps that leave every one unchanged.
vars == <<phase, signatureGood, emitted, badEmitted>>

\* Start before the signer has produced anything and with nothing emitted.
Init == /\ phase = "idle"
        /\ signatureGood = FALSE
        /\ emitted = FALSE
        /\ badEmitted = FALSE

\* Produce one signature: it is either genuine or faulted.
Sign(isGood) == /\ phase = "idle"
               /\ phase' = "produced"
               /\ signatureGood' = isGood
               /\ UNCHANGED <<emitted, badEmitted>>

\* Verify before emission unless the RED configuration removes the guard.
Check == /\ phase = "produced"
         /\ phase' = IF ~CheckSignature \/ signatureGood THEN "ready" ELSE "refused"
         /\ UNCHANGED <<signatureGood, emitted, badEmitted>>

\* Emit the signature only after the guard admitted it.
Emit == /\ phase = "ready"
        /\ phase' = "emitted"
        /\ emitted' = TRUE
        /\ badEmitted' = (badEmitted \/ ~signatureGood)
        /\ UNCHANGED signatureGood

\* A refused or emitted signature is finished; this self-loop avoids deadlock.
Finish == /\ phase \in {"refused", "emitted"}
          /\ UNCHANGED vars

\* Take one step of the sign, verify, and emit sequence.
Next == \/ \E isGood \in BOOLEAN : Sign(isGood)
        \/ Check
        \/ Emit
        \/ Finish

\* The complete behavior starts empty and follows Next.
Spec == Init /\ [][Next]_vars

\* Promise: no signature that failed verification is ever emitted.
NoBadSignatureEmitted == badEmitted = FALSE
====
