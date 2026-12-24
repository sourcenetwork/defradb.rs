--------------------- MODULE BrowserEmbeddingFeatures ---------------------
\* An app creates a document, with a vector or with text to embed remotely.
\* Default browsers must use fetch; an explicit lean browser must refuse once
\* without requests or retries. Native transport and supplied vectors stay put.
\* Rust: wasm/Cargo.toml embedding-http, db/Cargo.toml native, and
\* inputs/src/embeddings.rs call_embeddings and EmbeddingCallError::final_error.
EXTENDS Naturals
\* A RED run removes one build or dispatch guard.
CONSTANT Bypass
\* The build and input choose the one result and its transport effects.
VARIABLES build, supplied, phase, requested, transport, refused, retryable, probing
\* Native, default browser, lean opt-out and explicit re-enable are distinct.
Enabled == build /= "lean"
\* Begin with no request sent and no refusal classified.
Init == /\ build \in {"native", "default", "lean", "explicit"}
        /\ supplied \in BOOLEAN \* Callers may provide their own vector.
        /\ phase = "pending" /\ requested = FALSE \* No request precedes preparation.
        /\ transport = "none" /\ refused = FALSE \* No outcome is guessed.
        /\ retryable = FALSE /\ probing = FALSE \* No retry or limit probe is owed.
\* Select the client before deciding whether remote generation is needed.
Effective == IF build = "default" /\ Bypass = "default" THEN FALSE
             ELSE IF build = "lean" /\ Bypass = "lean" THEN TRUE
             ELSE IF build = "native" /\ Bypass = "native" THEN FALSE
             ELSE IF build = "explicit" /\ Bypass = "explicit" THEN FALSE ELSE Enabled
\* Generate remotely only with a client and no caller-provided vector.
Dispatch == /\ phase = "pending"
            /\ requested' = (Effective /\ (~supplied \/ Bypass = "supplied"))
            /\ transport' = IF Effective /\ ~supplied THEN
                 IF build = "native" THEN "nuclei" ELSE "fetch" ELSE "none"
            /\ refused' = (~Effective /\ ~supplied) \* Omitted clients fail cleanly.
            /\ retryable' = (~Effective /\ ~supplied /\ Bypass = "retry")
            /\ probing' = (~Effective /\ ~supplied /\ Bypass = "probe")
            /\ phase' = "done" \* One dispatch fixes this operation's outcome.
            /\ UNCHANGED <<build, supplied>> \* Preparation does not change the input.
\* A completed operation may remain idle without becoming a deadlock.
Idle == /\ phase = "done"
        /\ UNCHANGED <<build,supplied,phase,requested,transport,refused,retryable,probing>>
\* Waiting is allowed, but no step may violate the selected build's contract.
Spec == Init /\ [][Dispatch \/ Idle]_<<build,supplied,phase,requested,transport,refused,retryable,probing>>
\* Every enabled build generates through its existing transport.
Preserved == phase = "done" /\ ~supplied /\ Enabled =>
             requested /\ ~refused /\ transport = (IF build = "native" THEN "nuclei" ELSE "fetch")
\* Lean browser generation refuses without ever contacting a provider.
Lean == phase = "done" /\ build = "lean" /\ ~supplied => ~requested /\ refused
\* A supplied vector bypasses provider calls in every build.
Supplied == phase = "done" /\ supplied => ~requested /\ ~refused
\* A feature-off refusal cannot start futile retries or input-limit probes.
FinalRefusal == phase = "done" /\ refused => ~retryable /\ ~probing
=============================================================================
