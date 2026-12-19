---- MODULE StreamApplicationCode ----
\* The story. A stream handler ends a stream with an application code. Codes
\* below APP_CODE_MIN belong to Defra and pinc; applications may use codes at or
\* above APP_CODE_MIN. The node validates the code before asking pinc to reset
\* the reply half or stop the upload half. An accepted code reaches the opener
\* unchanged; a reserved code is refused locally and nothing goes on the wire.
\*
\* What can happen: a handler ends a stream with an application code or a
\* reserved code; the node checks the code or skips the check; the opener
\* observes an accepted reset or stop.
\*
\* What must never happen: a reserved code goes on the wire
\* (INV_NoReservedOnWire); an accepted code changes in passing
\* (INV_AcceptedCodeExact); the opener sees a different code
\* (INV_OpenerSeesExactCode); or a refused code still touches the wire or
\* opener (INV_RefusalStaysLocal).
\*
\* Code this models:
\*   crates/database/pinc/src/protocol_stream.rs validate_app_code,
\*     APP_CODE_MIN, ProtocolSendStream::reset, ProtocolRecvStream::stop;
\*   crates/database/pinc/src/stream_protocols.rs StreamProtocol, StreamHandler.
EXTENDS Naturals

CONSTANTS
  Code,          \* the code the handler passes
  Direction,     \* "ReplyReset": handler resets the reply; "UploadStop": handler stops the upload
  CheckMode      \* "Checked": validate the code; "Unchecked": the bug lets reserved codes through

\* The first code applications may use; codes below it belong to the node.
AppCodeMin == 16

VARIABLES
  handlerState,  \* "serving", "sent" or "refused"
  wire,          \* "open", "reset" or "stopped"
  opener,        \* "waiting" or "observed"
  wireCode,      \* the code on the wire, or 0 when nothing was sent
  observedCode   \* the code the opener saw, or 0 before observation

\* All the variables, for stuttering steps.
vars == <<handlerState, wire, opener, wireCode, observedCode>>

\* Nothing has happened yet: the handler is serving, the stream is open, and
\* the opener is waiting for a result.
Init == /\ handlerState = "serving"
        /\ wire = "open"
        /\ opener = "waiting"
        /\ wireCode = 0
        /\ observedCode = 0

\* The handler ends the stream with Code. A reserved code is refused when the
\* check is on; otherwise it is sent, which is the bug. An accepted code is
\* sent with the exact value on the direction the handler chose.
EndStream == /\ handlerState = "serving"
             /\ IF CheckMode = "Checked" /\ Code < AppCodeMin
                THEN /\ handlerState' = "refused"
                     /\ UNCHANGED <<wire, opener, wireCode, observedCode>>
                ELSE /\ handlerState' = "sent"
                     /\ wire' = IF Direction = "ReplyReset" THEN "reset" ELSE "stopped"
                     /\ wireCode' = Code
                     /\ UNCHANGED <<opener, observedCode>>

\* The opener observes the reset or stop sent by the handler, seeing exactly
\* the code that was on the wire.
Observe == /\ handlerState = "sent"
           /\ opener = "waiting"
           /\ opener' = "observed"
           /\ observedCode' = wireCode
           /\ UNCHANGED <<handlerState, wire, wireCode>>

\* Every step the system can take.
Next == EndStream \/ Observe

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ handlerState \in {"serving", "sent", "refused"}
              /\ wire \in {"open", "reset", "stopped"}
              /\ opener \in {"waiting", "observed"}
              /\ wireCode \in 0..Code
              /\ observedCode \in 0..Code

\* No reserved code ever reaches the wire.
INV_NoReservedOnWire == wireCode = 0 \/ wireCode >= AppCodeMin

\* An accepted handler end puts the exact code it was given on the wire.
INV_AcceptedCodeExact == handlerState = "sent" => wireCode = Code

\* The opener observes the exact code the handler chose.
INV_OpenerSeesExactCode == opener = "observed" => observedCode = Code /\ wireCode = Code

\* A refused code is local: the wire and opener stay untouched.
INV_RefusalStaysLocal == handlerState = "refused" =>
  wire = "open" /\ wireCode = 0 /\ opener = "waiting" /\ observedCode = 0
====
