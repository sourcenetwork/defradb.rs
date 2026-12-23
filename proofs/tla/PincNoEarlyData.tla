---- MODULE PincNoEarlyData ----
\* Story: a DefraDB node resumes a pinc connection using a ticket and cached
\* access. pinc can hand the connection over before the peer answers. The
\* endpoint keeps every application write behind Connection::answered, so no
\* stream or datagram enters the handshake's first flight.
\* What must never happen: application data is written before the peer's
\* handshake answer arrives, where it could be replayed or delivered twice
\* after fallback.
\* Rust code modeled: Node::connection_checked in
\* crates/database/pinc/src/endpoint.rs waits for Connection::answered before
\* returning a connection or tracking it as connected.
EXTENDS Naturals

\* TRUE keeps every application write behind the handshake answer.
CONSTANT WaitAnswered

\* phase is dialing or open; answered says the peer was heard; the booleans
\* say whether an application write occurred on each side of the answer.
VARIABLES phase, answered, beforeAnswer, afterAnswer

\* All variables together, for steps that leave every one unchanged.
vars == <<phase, answered, beforeAnswer, afterAnswer>>

\* Start before a resumed dial and with no application writes.
Init == /\ phase = "idle"
        /\ answered = FALSE
        /\ beforeAnswer = FALSE
        /\ afterAnswer = FALSE

\* Begin the resumed handshake; pinc may hand the connection over now.
Resume == /\ phase = "idle"
          /\ phase' = "dialing"
          /\ UNCHANGED <<answered, beforeAnswer, afterAnswer>>

\* The peer answers the handshake and the connection becomes usable.
Answer == /\ phase = "dialing"
          /\ phase' = "open"
          /\ answered' = TRUE
          /\ UNCHANGED <<beforeAnswer, afterAnswer>>

\* Write application data. The guard admits only an answered connection; the
\* RED configuration removes it while the dial is still unanswered.
Write == /\ (phase = "open" \/ (phase = "dialing" /\ ~WaitAnswered))
         /\ phase' = phase
         /\ beforeAnswer' = (beforeAnswer \/ ~answered)
         /\ afterAnswer' = (afterAnswer \/ answered)
         /\ UNCHANGED answered

\* Finish a completed or abandoned connection with no further work.
Finish == /\ phase \in {"idle", "open"}
          /\ UNCHANGED vars

\* Try handshake, answer, and application write steps in any order.
Next == Resume \/ Answer \/ Write \/ Finish

\* The complete behavior starts idle and follows Next.
Spec == Init /\ [][Next]_vars

\* Promise: no application data is written before the peer answers.
NoApplicationBeforeAnswer == beforeAnswer = FALSE
====
