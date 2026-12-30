---- MODULE RefusedUploadDrain ----
\* THE STORY
\* A client uploads a big backup file to the node. The node looks at the request, decides to
\* refuse it, and writes the refusal (a 4xx and its reason) back on the connection. The client
\* is still busy sending the file. If the node now closes the connection while file bytes are
\* still on the way or unread, the operating system answers with a "reset", and a reset can
\* throw away the refusal before the client has read it. The client then sees a broken
\* connection instead of the reason. That is the bug.
\*
\* THE FIX
\* After it has written the refusal, the node starts a small helper, the "drain". The drain
\* reads the rest of the file and throws it away, so the connection can end cleanly. A helper
\* that reads for ever would be a new problem, so the drain stops by itself when any of these
\* happens: the client has sent all of it, 256 MiB were read (the byte bound), the client was
\* silent for too long (the idle bound), the drain has run for too long (the time bound), or
\* the node shuts down. At most a few drains run at once (the cap); a refusal past the cap
\* closes at once, as it did before the fix.
\*
\* ONE SPECIAL CLIENT
\* Some clients say "Expect: 100-continue": they hold the file back until the node says "go
\* ahead". Reading the body is what says it. If the node refuses such a request without ever
\* reading its body, the client has sent nothing, so the node can close cleanly. The drain
\* must not start for it: starting would read the body, say "go ahead", and invite the very
\* file the node just refused. Only HTTP/1.1 or later holds a body back, and only when the last Expect value is exactly 100-continue (any case): an HTTP/1.0 client, another Expect value, or no Expect sends the file at once. In the model those clients have expect FALSE, so they are drained like any other.
\*
\* WHAT MUST NEVER HAPPEN
\*  1. A client that sent its whole file, while the drain was still reading, loses the refusal.
\*  2. A drain runs past its byte, idle or time bound, or past the node's shutdown.
\*  3. More drains than the cap run at once.
\*  4. A refusal asks a holding-back client for its file.
\*
\* This models the request-admission wrapper in crates/surfaces/http/src/unread_upload.rs:
\* drained_when_left, Unread::drop, Drains::enter and drain, applied to the backup routes by
\* the admission middleware in Server::router in crates/surfaces/http/src/server.rs.
\* Each switch below plants one bug when it is false; its RED configuration turns it off.
\*
\* Time is a count of clock ticks. A tick may not pass while a drain is due to stop: a deadline
\* that has arrived is always acted on before time moves on, as the real timers do.
EXTENDS Naturals, FiniteSets, TLC

\* THE KNOBS
\* Requests: the refused uploads that exist, each on its own connection.
\* MaxTotal: the most pieces any client has to send.
\* MaxBytes: how many pieces a drain may read (the byte bound).
\* IdleBound: how many ticks of silence end a drain.
\* TimeBound: how many ticks in all end a drain.
\* Cap: how many drains may run at once.
CONSTANTS Requests, MaxTotal, MaxBytes, IdleBound, TimeBound, Cap
\* The switches: TRUE is the real code, FALSE plants one bug.
\* HasDrain: the node reads the rest of the file after it answers at all.
\* ByteGuard, IdleGuard, TimeGuard: the drain stops at that bound.
\* CapGuard: no more than Cap drains run at once.
\* ShutdownGuard: node shutdown stops the drain at once.
\* ExpectGuard: a holding-back client's body is not read just to drain it.
CONSTANTS HasDrain, ByteGuard, IdleGuard, TimeGuard, CapGuard, ShutdownGuard, ExpectGuard

\* THE STATE
\* total: how many pieces the client has to send. sent: how many it has sent so far.
\* expect: whether the client holds its file back until the node says "go ahead" (TRUE only for HTTP/1.1 or later with 100-continue as the last Expect value).
\* asked: who said "go ahead" (no one yet, the handler, or the drain).
\* read: how many pieces the node has read and thrown away.
\* answered: whether the node has written the refusal on the connection.
\* delivered: whether the client has read the refusal.
\* drain: whether the drain has not started, is running, or has ended.
\* why: what ended the drain, or why none ran.
\* conn: open, closed cleanly after everything was read (fin), or reset by the operating system.
\* quiet: ticks since the drain last read a piece. elapsed: ticks since the drain started.
\* shut: whether the node is shutting down.
VARIABLES total, sent, expect, asked, read, answered, delivered, drain, why, conn, quiet, elapsed, shut
vars == <<total, sent, expect, asked, read, answered, delivered, drain, why, conn, quiet, elapsed, shut>>

\* The words a drain's end or a refused drain can carry.
Whys == {"none", "complete", "bytes", "idle", "time", "shutdown", "capped"}
\* The ends that are bounds: a client may lose its refusal only if one of these happened.
Bounds == {"bytes", "idle", "time", "shutdown", "capped"}

\* The requests whose drain is reading right now.
Running == {r \in Requests : drain[r] = "running"}

\* A client that is holding its file back and has not been told to send it.
Held(r) == expect[r] /\ asked[r] = "no"

\* Nothing has happened yet. Each client has between one and MaxTotal pieces to send, and
\* may or may not hold its file back.
Init == /\ total \in [Requests -> 1..MaxTotal]
        /\ expect \in [Requests -> BOOLEAN]
        /\ asked = [r \in Requests |-> "no"]
        /\ sent = [r \in Requests |-> 0]
        /\ read = [r \in Requests |-> 0]
        /\ answered = [r \in Requests |-> FALSE]
        /\ delivered = [r \in Requests |-> FALSE]
        /\ drain = [r \in Requests |-> "none"]
        /\ why = [r \in Requests |-> "none"]
        /\ conn = [r \in Requests |-> "open"]
        /\ quiet = [r \in Requests |-> 0]
        /\ elapsed = [r \in Requests |-> 0]
        /\ shut = FALSE

\* The whole upload has arrived and been read: the connection can end cleanly.
Complete(r) == sent[r] = total[r] /\ read[r] = sent[r]

\* The server closes its side. A clean close needs nothing unread and nothing still coming
\* (a client holding its file back has sent nothing and sends nothing); anything else makes
\* the operating system reset the connection.
Closed(r) == IF Complete(r) \/ Held(r) THEN "fin" ELSE "reset"

\* The client sends its next piece. It can only do that while the connection is open, and a
\* client holding its file back waits for the go-ahead.
ClientSend(r) == /\ conn[r] = "open" /\ sent[r] < total[r] /\ ~Held(r)
                 /\ sent' = [sent EXCEPT ![r] = @ + 1]
                 /\ UNCHANGED <<total, expect, asked, read, answered, delivered, drain, why, conn, quiet, elapsed, shut>>

\* The handler starts to read the body before it decides: that says "go ahead".
HandlerRead(r) == /\ ~answered[r] /\ Held(r)
                  /\ asked' = [asked EXCEPT ![r] = "handler"]
                  /\ UNCHANGED <<total, sent, expect, read, answered, delivered, drain, why, conn, quiet, elapsed, shut>>

\* The node writes the refusal and the handler returns, dropping the request body. With the
\* fix, the drain starts if the node is not shutting down, the client is not holding its file
\* back, and a place is free under the cap. Without a drain (the bug), or with no place, or in
\* shutdown, the connection closes now. Starting a drain reads the body, which says "go ahead".
Answer(r) ==
  /\ ~answered[r]
  /\ answered' = [answered EXCEPT ![r] = TRUE]
  /\ IF ~HasDrain
        THEN /\ conn' = [conn EXCEPT ![r] = Closed(r)]
             /\ UNCHANGED <<asked, drain, why, quiet, elapsed>>
     ELSE IF shut
        THEN /\ conn' = [conn EXCEPT ![r] = Closed(r)]
             /\ why' = [why EXCEPT ![r] = "shutdown"]
             /\ UNCHANGED <<asked, drain, quiet, elapsed>>
     ELSE IF ExpectGuard /\ Held(r)
        THEN /\ conn' = [conn EXCEPT ![r] = Closed(r)]
             /\ UNCHANGED <<asked, drain, why, quiet, elapsed>>
     ELSE IF CapGuard /\ Cardinality(Running) >= Cap
        THEN /\ conn' = [conn EXCEPT ![r] = Closed(r)]
             /\ why' = [why EXCEPT ![r] = "capped"]
             /\ UNCHANGED <<asked, drain, quiet, elapsed>>
     ELSE /\ drain' = [drain EXCEPT ![r] = "running"]
          /\ asked' = [asked EXCEPT ![r] = IF Held(r) THEN "drain" ELSE @]
          /\ UNCHANGED <<conn, why, quiet, elapsed>>
  /\ UNCHANGED <<total, sent, expect, read, delivered, shut>>

\* The client reads the refusal, if the connection has not been reset yet.
ClientRead(r) == /\ answered[r] /\ ~delivered[r] /\ conn[r] # "reset"
                 /\ delivered' = [delivered EXCEPT ![r] = TRUE]
                 /\ UNCHANGED <<total, sent, expect, asked, read, answered, drain, why, conn, quiet, elapsed, shut>>

\* The drain reads one piece the client has sent and throws it away. With the byte bound it
\* reads no more than MaxBytes pieces. A piece read ends the silence.
DrainRead(r) == /\ drain[r] = "running" /\ read[r] < sent[r]
                /\ (~ByteGuard \/ read[r] < MaxBytes)
                /\ read' = [read EXCEPT ![r] = @ + 1]
                /\ quiet' = [quiet EXCEPT ![r] = 0]
                /\ UNCHANGED <<total, sent, expect, asked, answered, delivered, drain, why, conn, elapsed, shut>>

\* The drain stops for a reason and the connection closes.
Stop(r, reason) == /\ drain' = [drain EXCEPT ![r] = "ended"]
                   /\ why' = [why EXCEPT ![r] = reason]
                   /\ conn' = [conn EXCEPT ![r] = Closed(r)]
                   /\ UNCHANGED <<total, sent, expect, asked, read, answered, delivered, quiet, elapsed, shut>>

\* The client has sent everything and the drain has read it all.
EndComplete(r) == drain[r] = "running" /\ Complete(r) /\ Stop(r, "complete")

\* The drain has read as many pieces as it may, and the client has more to send.
EndBytes(r) == /\ drain[r] = "running" /\ ByteGuard
               /\ read[r] >= MaxBytes /\ ~Complete(r)
               /\ Stop(r, "bytes")

\* The client has been silent for IdleBound ticks, with more still to send.
EndIdle(r) == /\ drain[r] = "running" /\ IdleGuard
              /\ read[r] = sent[r] /\ sent[r] < total[r] /\ quiet[r] >= IdleBound
              /\ Stop(r, "idle")

\* The drain has run for TimeBound ticks in all.
EndTime(r) == /\ drain[r] = "running" /\ TimeGuard
              /\ elapsed[r] >= TimeBound /\ ~Complete(r)
              /\ Stop(r, "time")

\* A drain whose stop is waiting to happen: time may not move until it has stopped.
Due(r) == /\ drain[r] = "running"
          /\ \/ Complete(r)
             \/ ByteGuard /\ read[r] >= MaxBytes
             \/ IdleGuard /\ read[r] = sent[r] /\ sent[r] < total[r] /\ quiet[r] >= IdleBound
             \/ TimeGuard /\ elapsed[r] >= TimeBound

\* Time moves one tick while some drain runs and none is due. The silent ones get quieter.
\* Counters stop one past their bound, so the model stays finite when a guard is missing.
Tick == /\ Running # {}
        /\ \A r \in Requests : ~Due(r)
        /\ elapsed' = [r \in Requests |->
              IF drain[r] = "running" THEN (IF elapsed[r] > TimeBound THEN elapsed[r] ELSE elapsed[r] + 1)
              ELSE elapsed[r]]
        /\ quiet' = [r \in Requests |->
              IF drain[r] = "running" /\ read[r] = sent[r]
                 THEN (IF quiet[r] > IdleBound THEN quiet[r] ELSE quiet[r] + 1)
              ELSE quiet[r]]
        /\ UNCHANGED <<total, sent, expect, asked, read, answered, delivered, drain, why, conn, shut>>

\* The node starts to shut down. With the shutdown guard every running drain stops at once
\* and its connection closes; without it the drains carry on.
Shutdown == /\ ~shut /\ shut' = TRUE
            /\ IF ShutdownGuard
                  THEN /\ drain' = [r \in Requests |-> IF drain[r] = "running" THEN "ended" ELSE drain[r]]
                       /\ why' = [r \in Requests |-> IF drain[r] = "running" THEN "shutdown" ELSE why[r]]
                       /\ conn' = [r \in Requests |-> IF drain[r] = "running" THEN Closed(r) ELSE conn[r]]
                  ELSE UNCHANGED <<drain, why, conn>>
            /\ UNCHANGED <<total, sent, expect, asked, read, answered, delivered, quiet, elapsed>>

\* Which requests are interchangeable, so TLC checks one of each arrangement.
Sym == Permutations(Requests)

\* A step is any one of these moves.
Next == \/ \E r \in Requests : ClientSend(r) \/ HandlerRead(r) \/ Answer(r) \/ ClientRead(r)
                               \/ DrainRead(r) \/ EndComplete(r) \/ EndBytes(r) \/ EndIdle(r)
                               \/ EndTime(r)
        \/ Tick \/ Shutdown

\* A connection that has been reset, whose client never read the refusal, lost it.
Lost(r) == conn[r] = "reset" /\ ~delivered[r]

\* THE PROMISES
\* The state's values are always of the right kind.
TypeOK == /\ \A r \in Requests : sent[r] \in 0..MaxTotal /\ read[r] \in 0..MaxTotal
          /\ \A r \in Requests : why[r] \in Whys /\ conn[r] \in {"open", "fin", "reset"}
          /\ \A r \in Requests : asked[r] \in {"no", "handler", "drain"}

\* Promise 1: a client loses its refusal only because a bound ended the drain (or the drain
\* was not started because of the cap or shutdown). With no drain at all, nothing is promised.
NoLossWithoutABound == \A r \in Requests : Lost(r) => why[r] \in Bounds

\* Promise 1, in the positive: a drain that read the client's whole upload never loses it.
WholeUploadDelivered == \A r \in Requests : why[r] = "complete" => ~Lost(r)

\* Promise 2: a running drain is within every bound, and no drain runs after shutdown starts.
DrainsAreBounded ==
  /\ \A r \in Running : read[r] <= MaxBytes /\ quiet[r] <= IdleBound /\ elapsed[r] <= TimeBound
  /\ shut => Running = {}

\* Promise 3: no more drains run at once than the cap.
CapHolds == Cardinality(Running) <= Cap

\* Promise 4: the drain never says "go ahead" to a client that was holding its file back.
HeldBackNeverAskedByTheDrain == \A r \in Requests : asked[r] # "drain"
====
