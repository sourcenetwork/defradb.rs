---- MODULE StreamApplicationCode ----
\* The story. A stream handler ends one half of its stream with an
\* application code. Codes below APP_CODE_MIN belong to Defra and pinc, and
\* codes above APP_CODE_MAX are too large for pinc to encode; applications
\* use the codes in between. The handler's call checks the code, then hands it
\* to the pump, the task on the endpoint's thread that owns the pinc half. The
\* pump may be stuck in the middle of a write to an opener that never reads.
\* The pump puts the code on the wire, and only then does the handler's call
\* return. The opener then sees the code.
\*
\* What can happen: the handler asks for a reset or stop with some code; the
\* call refuses it or hands it on; the pump, idle or stuck mid-write, takes it
\* and sends it; the wire carries it or, for a code too large to encode, drops
\* it; the opener observes what arrived.
\*
\* What must never happen: a reserved code goes on the wire
\* (INV_NoReservedOnWire); the handler hears success while the wire did not
\* carry its exact code (INV_AcceptedCodeExact); the opener sees a different
\* code (INV_OpenerSeesExactCode); a refused code touches the pump, wire or
\* opener (INV_RefusalStaysLocal); or a handed-on code waits forever behind a
\* write the opener never takes (ResetGoesOut).
\*
\* Code this models:
\*   crates/database/pinc/src/protocol_stream.rs validate_app_code,
\*     APP_CODE_MIN, APP_CODE_MAX, ProtocolSendStream::reset,
\*     ProtocolRecvStream::stop, pump_send (its InFlight reset branch),
\*     pump_recv;
\*   crates/database/pinc/src/stream_protocols.rs StreamProtocol, StreamHandler.
EXTENDS Naturals

CONSTANTS
  Code,          \* the code the handler passes
  Direction,     \* "ReplyReset": handler resets the reply; "UploadStop": handler stops the upload
  Encodable,     \* codes below this fit pinc's wire encoding (2^63 in the code, scaled down here)
  WriteInFlight, \* TRUE: the pump is stuck mid-write when the reset arrives
  CheckMin,      \* TRUE: refuse codes below AppCodeMin; FALSE is the bug that lets them through
  CheckMax,      \* TRUE: refuse codes above AppCodeMax; FALSE is the bug that lets them through
  RaceWrite      \* TRUE: the pump races a write in flight against the reset; FALSE waits for the write

\* The first code applications may use; codes below it belong to the node.
AppCodeMin == 16

\* The largest code applications may use: the largest one pinc can encode.
AppCodeMax == Encodable - 1

VARIABLES
  handlerState,  \* "serving", "requested" (waiting on the pump), "sent" (told Ok) or "refused"
  pump,          \* "writing" (stuck mid-write), "idle", or "done" once it acted on the code
  request,       \* the code handed to the pump, or 0 when none was
  wire,          \* "open", "reset" or "stopped"
  opener,        \* "waiting" or "observed"
  wireCode,      \* the code on the wire, or 0 when nothing was sent
  observedCode   \* the code the opener saw, or 0 before observation

\* All the variables, for stuttering steps.
vars == <<handlerState, pump, request, wire, opener, wireCode, observedCode>>

\* Whether the call refuses the code: below the minimum or above the maximum,
\* each only when its check is on.
Refused == \/ (CheckMin /\ Code < AppCodeMin)
           \/ (CheckMax /\ Code > AppCodeMax)

\* Nothing has happened yet: the handler is serving, the pump is either idle
\* or stuck writing, the stream is open, and the opener is waiting.
Init == /\ handlerState = "serving"
        /\ pump = IF WriteInFlight THEN "writing" ELSE "idle"
        /\ request = 0
        /\ wire = "open"
        /\ opener = "waiting"
        /\ wireCode = 0
        /\ observedCode = 0

\* The handler calls reset or stop with Code. A code the checks refuse stays
\* local; any other is handed to the pump and the call waits for it.
EndStream == /\ handlerState = "serving"
             /\ IF Refused
                THEN /\ handlerState' = "refused"
                     /\ UNCHANGED <<pump, request, wire, opener, wireCode, observedCode>>
                ELSE /\ handlerState' = "requested"
                     /\ request' = Code
                     /\ UNCHANGED <<pump, wire, opener, wireCode, observedCode>>

\* The pump takes the code. It can do so while idle, or mid-write when it
\* races the write against the reset; without that race it waits for a write
\* the opener never takes. A code it can encode goes on the wire on the
\* chosen half; one it cannot is a frame pinc keeps requeueing, so nothing
\* goes out. Either way the handler's call then returns Ok.
PumpSends == /\ handlerState = "requested"
             /\ pump = "idle" \/ (pump = "writing" /\ RaceWrite)
             /\ pump' = "done"
             /\ handlerState' = "sent"
             /\ IF request < Encodable
                THEN /\ wire' = IF Direction = "ReplyReset" THEN "reset" ELSE "stopped"
                     /\ wireCode' = request
                ELSE UNCHANGED <<wire, wireCode>>
             /\ UNCHANGED <<request, opener, observedCode>>

\* The opener observes the reset or stop on the wire, seeing exactly the code
\* that was there.
Observe == /\ wire # "open"
           /\ opener = "waiting"
           /\ opener' = "observed"
           /\ observedCode' = wireCode
           /\ UNCHANGED <<handlerState, pump, request, wire, wireCode>>

\* Every step the system can take.
Next == EndStream \/ Observe \/ PumpSends

\* The whole behaviour: the handler and the pump keep taking steps they can.
Spec == /\ Init /\ [][Next]_vars
        /\ WF_vars(EndStream) /\ WF_vars(PumpSends) /\ WF_vars(Observe)

\* Every variable holds a value of its kind.
INV_TypeOK == /\ handlerState \in {"serving", "requested", "sent", "refused"}
              /\ pump \in {"writing", "idle", "done"}
              /\ request \in 0..Code
              /\ wire \in {"open", "reset", "stopped"}
              /\ opener \in {"waiting", "observed"}
              /\ wireCode \in 0..Code
              /\ observedCode \in 0..Code

\* No reserved code ever reaches the wire. An open wire carries no code, so
\* its 0 does not count; a 0 that was sent does.
INV_NoReservedOnWire == wire = "open" \/ wireCode >= AppCodeMin

\* A handler told its call succeeded put its exact code on the wire.
INV_AcceptedCodeExact == handlerState = "sent" => wireCode = Code

\* The opener observes the exact code the handler chose.
INV_OpenerSeesExactCode == opener = "observed" => observedCode = Code /\ wireCode = Code

\* A refused code is local: the pump, wire and opener stay untouched.
INV_RefusalStaysLocal == handlerState = "refused" =>
  request = 0 /\ wire = "open" /\ wireCode = 0 /\ opener = "waiting" /\ observedCode = 0

\* A code handed to the pump always goes out: no write in flight holds it.
ResetGoesOut == handlerState = "requested" ~> handlerState = "sent"
====
