---- MODULE MlDsaRemoteBounds ----
\* The host supplies a public key, then returns a signature synchronously or asynchronously.
\* Model register_bytes, Host::sign_now and defra_remote_sign_complete.
\* Each byte limit must let the largest supported ML-DSA-65 value through.
EXTENDS Naturals
\* Each switch plants an old limit in a separate check.
CONSTANTS FullKey, FullSync, FullAsync
\* The phase says whether registration or a signing request has been handled.
VARIABLE phase
\* Begin with a host registering its key.
Init == phase = "register"
\* Registration either admits the key or reports refusal.
Register == /\ phase = "register"
            /\ phase' = IF 1952 <= (IF FullKey THEN 1952 ELSE 256)
                        THEN "registered" ELSE "badKey"
\* A registered host may sign immediately.
Sync == /\ phase = "registered"
        /\ phase' = IF 3309 <= (IF FullSync THEN 3309 ELSE 512)
                    THEN "done" ELSE "badSync"
\* A registered host may also complete a pending request.
Async == /\ phase = "registered"
         /\ phase' = IF 3309 <= (IF FullAsync THEN 3309 ELSE 512)
                     THEN "done" ELSE "badAsync"
\* After a response, this request has no more work.
Finish == /\ phase \in {"done", "badKey", "badSync", "badAsync"}
          /\ UNCHANGED phase
\* The host can take any step available in the current phase.
Next == Register \/ Sync \/ Async \/ Finish
\* The valid public key fits the registration bound.
KeyFits == phase # "badKey"
\* The valid signature fits the synchronous buffer.
SyncFits == phase # "badSync"
\* The same signature fits the asynchronous completion bound.
AsyncFits == phase # "badAsync"
====
