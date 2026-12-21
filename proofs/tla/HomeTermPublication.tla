---- MODULE HomeTermPublication ----
\* A host may accept a term, lose its caller, or reopen its node.
\* Before exposing a running node it must publish the accepted terms.
\* An unreadable schedule refuses trust; it must never look like an older success.
\* A failed publication closes the host's link, and a closed link stays closed:
\* neither a switch, a restart nor a verified refresh reopens it.
\* Rust: crates/engine/vera-embedded/src/host/switch.rs Settling::settle, Settling::drop;
\* crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again;
\* crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_from,
\* HostedNode::refresh_terms;
\* crates/engine/vera-embedded/src/link.rs Link::open, Link::close;
\* crates/engine/vera-embedded/src/host/voter.rs HostedNode::home_trust.
EXTENDS Naturals
\* RED configurations omit publication on one lifecycle exit, return unknown trust,
\* reopen a closed link (LinkShuts), or let recovery reopen one (RecoverReopens).
CONSTANTS PublishSwitch, PublishCancel, PublishRestart, FailClosed, LinkShuts, RecoverReopens
\* The private phase, accepted term, published term, readability, exposure, and link.
VARIABLES phase, accepted, published, readable, known, exposed, link, closedOnce, restarted, badRead
\* Every variable for stuttering steps.
vars == <<phase, accepted, published, readable, known, exposed, link, closedOnce, restarted, badRead>>
\* The original node is trusted; later accepted terms may or may not be readable.
Init == /\ phase = "running" /\ accepted = 0 /\ published = 0
        /\ readable \in BOOLEAN /\ known = TRUE /\ exposed = TRUE
        /\ link = "open" /\ closedOnce = FALSE
        /\ restarted = FALSE /\ badRead = FALSE
\* The node accepts one of two possible later terms while its slot is private.
Accept == /\ phase = "running" /\ accepted < 2
          /\ accepted' = accepted + 1 /\ phase' = "accepted" /\ exposed' = FALSE
          /\ UNCHANGED <<published, readable, known, link, closedOnce, restarted, badRead>>
\* A normal or cancelled switch publishes before making its node available.
\* Unreadable terms close the link; a guarded publication that succeeds points it
\* at the node again, which only an open link allows (LinkShuts).
Publish(guard) == /\ phase = "accepted"
                  /\ IF readable
                     THEN /\ published' = IF guard THEN accepted ELSE published
                          /\ known' = IF guard THEN TRUE ELSE known
                          /\ link' = IF guard
                                        THEN IF LinkShuts /\ link = "closed" THEN "closed" ELSE "open"
                                        ELSE link
                          /\ exposed' = (link' = "open")
                          /\ phase' = "running"
                     ELSE /\ phase' = "running"
                          /\ published' = published
                          /\ known' = IF guard THEN FALSE ELSE known
                          /\ link' = IF guard THEN "closed" ELSE link
                          /\ exposed' = (link' = "open" \/ ~FailClosed)
                  /\ closedOnce' = (closedOnce \/ link' = "closed")
                  /\ UNCHANGED <<accepted, readable, restarted, badRead>>
\* An interrupted switch can instead leave no node; restart completes it later.
Stop == /\ phase = "accepted" /\ phase' = "stopped" /\ exposed' = FALSE
        /\ UNCHANGED <<accepted, published, readable, known, link, closedOnce, restarted, badRead>>
\* A node reopened from its accepted durable term publishes before its link opens.
\* A publication failure stops the node again: the slot stays empty and the link closes.
Restart == /\ phase = "stopped" /\ ~restarted
           /\ restarted' = TRUE
           /\ IF readable
              THEN /\ published' = IF PublishRestart THEN accepted ELSE published
                   /\ known' = IF PublishRestart THEN TRUE ELSE known
                   /\ link' = IF LinkShuts /\ link = "closed" THEN "closed" ELSE "open"
                   /\ exposed' = (link' = "open")
                   /\ phase' = "running"
              ELSE /\ phase' = "stopped"
                   /\ published' = published
                   /\ known' = IF PublishRestart THEN FALSE ELSE known
                   /\ link' = "closed"
                   /\ exposed' = FALSE
           /\ closedOnce' = (closedOnce \/ link' = "closed")
           /\ UNCHANGED <<accepted, readable, badRead>>
\* A synchronous getter must not hand out a schedule whose terms are unknown.
Read == /\ ~known /\ ~FailClosed /\ badRead' = TRUE
        /\ UNCHANGED <<phase, accepted, published, readable, known, exposed, link, closedOnce, restarted>>
\* Once the source is repaired, a verified refresh publishes the terms.
\* It never reopens a closed link: recovery leaves the link and its exposure alone.
Recover == /\ phase = "running" /\ ~known
           /\ readable' = TRUE /\ known' = TRUE /\ published' = accepted
           /\ IF RecoverReopens
              THEN /\ link' = "open" /\ exposed' = TRUE
              ELSE /\ UNCHANGED <<link, exposed>>
           /\ closedOnce' = (closedOnce \/ link' = "closed")
           /\ UNCHANGED <<phase, accepted, restarted, badRead>>
\* All lifecycle exits, including cancellation and recovery, are considered.
Next == Accept \/ Publish(PublishSwitch) \/ Publish(PublishCancel) \/ Stop \/ Restart \/ Read \/ Recover
\* Every possible order of those finite steps.
Spec == Init /\ [][Next]_vars
\* A running node exposed by its host never has a newer term than its public trust.
INV_TrustMatchesNode == exposed => (known /\ published = accepted)
\* An unreadable accepted-term schedule is never returned as trusted.
INV_UnknownRefused == ~badRead
\* Once a failed publication closed the link, it never opens again.
INV_ClosedLinkStaysClosed == closedOnce => link = "closed"
====
