---- MODULE HomeTermPublication ----
\* A host may accept a term, lose its caller, or reopen its node.
\* Before exposing a running node it must publish the accepted terms.
\* An unreadable schedule refuses trust; it must never look like an older success.
\* Rust: crates/engine/vera-embedded/src/host/switch.rs Settling::settle, Settling::drop;
\* crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again;
\* crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_from;
\* HostedNode::refresh_terms retries a readable schedule and reopens its link.
\* crates/engine/vera-embedded/src/host/voter.rs HostedNode::home_trust.
EXTENDS Naturals
\* RED configurations omit publication on one lifecycle exit, or return unknown trust.
CONSTANTS PublishSwitch, PublishCancel, PublishRestart, FailClosed
\* The private phase, accepted term, published term, readability, and exposure.
VARIABLES phase, accepted, published, readable, known, exposed, restarted, badRead
\* Every variable for stuttering steps.
vars == <<phase, accepted, published, readable, known, exposed, restarted, badRead>>
\* The original node is trusted; later accepted terms may or may not be readable.
Init == /\ phase = "running" /\ accepted = 0 /\ published = 0
        /\ readable \in BOOLEAN /\ known = TRUE /\ exposed = TRUE
        /\ restarted = FALSE /\ badRead = FALSE
\* The node accepts one of two possible later terms while its slot is private.
Accept == /\ phase = "running" /\ accepted < 2
          /\ accepted' = accepted + 1 /\ phase' = "accepted" /\ exposed' = FALSE
          /\ UNCHANGED <<published, readable, known, restarted, badRead>>
\* A normal or cancelled switch publishes before making its node available.
Publish(guard) == /\ phase = "accepted"
                  /\ published' = IF guard /\ readable THEN accepted ELSE published
                  /\ known' = IF guard THEN readable ELSE known
                  /\ exposed' = (readable \/ ~FailClosed)
                  /\ phase' = "running"
                  /\ UNCHANGED <<accepted, readable, restarted, badRead>>
\* An interrupted switch can instead leave no node; restart completes it later.
Stop == /\ phase = "accepted" /\ phase' = "stopped" /\ exposed' = FALSE
        /\ UNCHANGED <<accepted, published, readable, known, restarted, badRead>>
\* A node reopened from its accepted durable term publishes before its link opens.
Restart == /\ phase = "stopped" /\ ~restarted
           /\ published' = IF PublishRestart /\ readable THEN accepted ELSE published
           /\ known' = IF PublishRestart THEN readable ELSE known
           /\ exposed' = (readable \/ ~FailClosed)
           /\ phase' = "running" /\ restarted' = TRUE
           /\ UNCHANGED <<accepted, readable, badRead>>
\* A synchronous getter must not hand out a schedule whose terms are unknown.
Read == /\ ~known /\ ~FailClosed /\ badRead' = TRUE
        /\ UNCHANGED <<phase, accepted, published, readable, known, exposed, restarted>>
\* Once the source is repaired, an authenticated read publishes before reopening.
Recover == /\ phase = "running" /\ ~known
           /\ readable' = TRUE /\ known' = TRUE /\ published' = accepted /\ exposed' = TRUE
           /\ UNCHANGED <<phase, accepted, restarted, badRead>>
\* All lifecycle exits, including cancellation, are considered.
Next == Accept \/ Publish(PublishSwitch) \/ Publish(PublishCancel) \/ Stop \/ Restart \/ Read \/ Recover
\* Every possible order of those finite steps.
Spec == Init /\ [][Next]_vars
\* A running node exposed by its host never has a newer term than its public trust.
INV_TrustMatchesNode == exposed => (known /\ published = accepted)
\* An unreadable accepted-term schedule is never returned as trusted.
INV_UnknownRefused == ~badRead
====
