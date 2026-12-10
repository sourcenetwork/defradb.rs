-------------------------- MODULE SigningSessionFrames --------------------------
\* A client and a server talk over one socket to sign a mutation. The client
\* first says what it wants signed (its start), then answers each wave of
\* blocks the server sends, and the server ends with one response. The client
\* can also send anything at any time: a stray answer, a second start, a
\* keep-alive. What must never happen: work starts without the start coming
\* first; two waves wait for answers at once; an answer counts for a wave the
\* server never sent; the server sends anything after its response. A
\* keep-alive carries nothing for the session, so one that arrives before the
\* start is skipped too: the session waits for the start rather than ending.
\* This models `serve` in crates/database/db/src/stream/signing/serve.rs, the
\* transport-agnostic session every socket (HTTP WebSocket, P2P) drives, with
\* `SigningWaves::answer` in crates/database/db/src/stream/signing/waves.rs.
\* A red run removes one guard and shows the failure it lets through.
EXTENDS Naturals, Sequences

\* Which guard a red run removes: "none", "start", "overlap", "stray", "after",
\* "restart".
CONSTANT Bug

\* The mutation's graph needs two waves: its field blocks, then its composite.
Waves == 2
\* The client sends at most this many messages, which keeps the model finite.
MaxMessages == 4
\* Answer numbers the client may send: the two real waves and one never sent.
AnswerNumbers == 1..(Waves + 1)
\* Every message a client can send, as its kind and a wave number: its start
\* and a keep-alive carry no wave (0), an answer carries the wave it answers.
Messages == {<<"start", 0>>, <<"keepalive", 0>>}
              \cup {<<"answer", w>> : w \in AnswerNumbers}

\* phase: "new" before the first message, "run" while the session works,
\* "done" once the server stopped.
\* firstWasStart: the first message the server read was the client's start.
\* asked: how many waves the server has sent.
\* waiting: how many sent waves still wait for their answer.
\* signed: the waves whose answer the server counted.
\* refused: the session refused an answer, so the mutation fails.
\* out: every frame the server sent, in order.
\* received: how many messages the server has read.
\* secondStart: a start arrived after the session opened; it ends the session.
VARIABLES phase, firstWasStart, asked, waiting, signed, refused, out, received, secondStart
\* Every variable, for the clauses that keep them unchanged.
vars == <<phase, firstWasStart, asked, waiting, signed, refused, out, received, secondStart>>

\* Nothing has been read or sent yet.
Init ==
  \* The session has not started.
  /\ phase = "new"
  \* No first message yet.
  /\ firstWasStart = FALSE
  \* No wave was sent, none waits, none is signed, nothing was refused.
  /\ asked = 0 /\ waiting = 0 /\ signed = {} /\ refused = FALSE
  \* No frame went out and no message came in.
  /\ out = <<>> /\ received = 0
  \* No second start was read.
  /\ secondStart = FALSE

\* The server reads the session's first message. Only a start begins work;
\* anything else ends the session at once, except a keep-alive, which carries
\* nothing and is skipped. The red "start" run begins work whatever the first
\* application message is.
ReadFirst(m) ==
  \* Only before the session has started.
  /\ phase = "new"
  /\ IF m[1] = "keepalive"
     THEN \* A keep-alive carries nothing for the session, the start included:
          \* it is skipped and the session waits for the start.
          /\ UNCHANGED <<phase, firstWasStart, asked, waiting, signed, refused, out, secondStart>>
     ELSE \* Remember whether this first application message was the start.
          /\ firstWasStart' = (m[1] = "start")
          \* A start (or, in the red run, anything) begins work; else the
          \* session ends.
          /\ phase' = IF m[1] = "start" \/ Bug = "start" THEN "run" ELSE "done"
          \* Nothing else changes.
          /\ UNCHANGED <<asked, waiting, signed, refused, out, secondStart>>

\* The server reads a message while a wave waits for its answer. The answer
\* for that wave is counted; an answer for another wave is refused; a
\* keep-alive is skipped and the wave waits on; a start ends the session. The
\* red "stray" run counts any answer.
ReadWhileWaiting(m) ==
  \* Only while the session works and a wave waits.
  /\ phase = "run" /\ waiting > 0
  \* An answer settles the waiting wave, counted or refused.
  /\ IF m[1] = "answer"
     THEN \* The message is an answer for wave m[2].
          LET counted == m[2] = asked \/ Bug = "stray" IN
          \* The wave no longer waits.
          /\ waiting' = waiting - 1
          \* A counted answer signs its wave; a refused one fails the mutation.
          /\ signed' = IF counted THEN signed \cup {m[2]} ELSE signed
          /\ refused' = (refused \/ ~counted)
          \* The session keeps going, and an answer is never a second start.
          /\ phase' = "run" /\ secondStart' = secondStart
     ELSE \* A keep-alive carries nothing for the session: the wave keeps
          \* waiting for its answer, and the session is not touched.
          \* Anything else, a start included, ends the session.
          /\ phase' = IF m[1] = "keepalive" THEN "run" ELSE "done"
          \* A second start is recorded: it ends the session, and the red
          \* "restart" run keeps working instead.
          /\ secondStart' = (secondStart \/ m[1] = "start")
          /\ UNCHANGED <<waiting, signed, refused>>
  \* Nothing else changes.
  /\ UNCHANGED <<firstWasStart, asked, out>>

\* The server reads a message while no wave waits. A keep-alive is ignored;
\* an answer is refused, which fails the mutation; a second start ends the
\* session at once, because the session already read its start.
ReadWhileIdle(m) ==
  \* Only while the session works with no wave waiting.
  /\ phase = "run" /\ waiting = 0
  /\ IF m[1] = "start" /\ Bug # "restart"
     THEN \* The second start is final: nothing more goes out.
          /\ phase' = "done" /\ secondStart' = TRUE
          /\ UNCHANGED <<refused, firstWasStart, asked, waiting, signed, out>>
     ELSE \* Anything but a keep-alive is refused.
          /\ refused' = (refused \/ m[1] # "keepalive")
          /\ secondStart' = (secondStart \/ m[1] = "start")
          \* Nothing else changes.
          /\ UNCHANGED <<phase, firstWasStart, asked, waiting, signed, out>>

\* The client sends a message and the server reads it, in order.
Receive ==
  \* The client has not used up its messages.
  /\ received < MaxMessages
  /\ received' = received + 1
  \* It sends any message, and the server handles it by its state.
  /\ \E m \in Messages :
       ReadFirst(m) \/ ReadWhileWaiting(m) \/ ReadWhileIdle(m)

\* The mutation asks for its next wave, which the server sends. A wave is
\* only asked for once the one before it is answered; the red "overlap" run
\* asks for the next one while the last still waits.
SendWave ==
  \* Only while working, not refused, with waves left to ask.
  /\ phase = "run" /\ ~refused /\ asked < Waves
  \* No wave waits, unless the red run lets them overlap.
  /\ waiting = 0 \/ Bug = "overlap"
  \* The wave goes out and waits for its answer.
  /\ asked' = asked + 1 /\ waiting' = waiting + 1
  /\ out' = Append(out, "wave")
  \* Nothing else changes.
  /\ UNCHANGED <<phase, firstWasStart, signed, refused, received, secondStart>>

\* The mutation ends, signed or failed, and the server sends its response.
\* The session then stops; the red "after" run keeps it working.
SendResponse ==
  \* Only while working with no wave waiting.
  /\ phase = "run" /\ waiting = 0
  \* Every wave was signed, or an answer was refused.
  /\ asked = Waves \/ refused
  \* The response goes out.
  /\ out' = Append(out, "response")
  \* The session stops, unless the red run forgets to.
  /\ phase' = IF Bug = "after" THEN "run" ELSE "done"
  \* Nothing else changes.
  /\ UNCHANGED <<firstWasStart, asked, waiting, signed, refused, received, secondStart>>

\* The response may be sent at most twice in the red run, which keeps the
\* model finite.
Bounded == Len(out) <= Waves + 2

\* The client sends, or the server sends a wave or its response.
Next == Bounded /\ (Receive \/ SendWave \/ SendResponse)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* No frame goes out unless the session opened with its start.
INV_StartFirst == Len(out) > 0 => firstWasStart
\* At most one wave waits for its answer.
INV_OneOpenWave == waiting <= 1
\* Only a wave the server sent is ever counted as signed.
INV_SignedOnlySent == signed \subseteq 1..asked
\* Once a second start was read, the session sent nothing more.
INV_NothingAfterSecondStart ==
  secondStart => phase = "done"
\* A response is always the last frame: nothing follows it.
INV_NothingAfterResponse ==
  \A i \in 1..Len(out) : out[i] = "response" => i = Len(out)
=============================================================================
