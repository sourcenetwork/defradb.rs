------------------------ MODULE SubscriptionErrorResponse ------------------------
\* THE STORY. A test opens a subscription the node must refuse. Over SSE the node
\* answers with two events, in this order: first a "next" event that carries the
\* GraphQL error, then a "complete" event that says the stream is finished, and
\* then it closes the connection. The test helper reads those events and says
\* "pass" or "fail". Someone who skims the response could say "pass" after seeing
\* only the first event, after seeing the events in the wrong order, after a
\* stream that never closed, or after extra events that should not be there.
\* This model lists every response the node might send and every way the read
\* might end, and checks the helper only says "pass" for the one good response.
\* It must NEVER say "pass" unless it saw next, then complete, then a clean end.
\* Rust: tools/integration-test/src/actions/query/subscription.rs
\* SubscriptionRequest::open_http; tools/integration-test/src/actions/query/
\* subscription_error_sse.rs read_sse_error and parse_sse_error.
EXTENDS Naturals, Sequences
\* Bypass names the one check a RED run switches off ("none" keeps all of them):
\* "complete", "eof", "order" or "count". Green uses "none".
CONSTANT Bypass
\* frames = the events the peer sent, in order; end = how the read stopped;
\* phase = "reading" until the helper decides, then "pass" or "fail".
VARIABLES frames, end, phase
\* The only good response: the error event first, then exactly one complete event.
GoodFrames == frames = <<"next", "complete">>
\* Before the helper looks, the peer may have sent any of these four event lists:
\* only the error, complete before the error (wrong order), the right pair, or the
\* right pair plus an extra event after it.
Init == /\ frames \in {<<"next">>, <<"complete", "next">>,
                       <<"next", "complete">>, <<"next", "complete", "next">>}
        \* The read may end cleanly (eof), run out of time (deadline) or hit a
        \* network error (streamError).
        /\ end \in {"eof", "deadline", "streamError"}
        \* Nobody has decided yet.
        /\ phase = "reading"
\* The helper decides once. Say "pass" only if the read ended cleanly and the
\* events are exactly the good pair. Each Bypass line below is one planted bug:
\* the helper wrongly also passes a response it should reject.
Check == /\ phase = "reading"
         /\ phase' = IF (end = "eof" \/ Bypass = "eof")
                        /\ (GoodFrames
                            \* complete bug: passes after seeing only the error.
                            \/ (Bypass = "complete" /\ frames = <<"next">>)
                            \* order bug: passes when complete arrived before the error.
                            \/ (Bypass = "order" /\ frames = <<"complete", "next">>)
                            \* count bug: passes when an extra event follows the pair.
                            \/ (Bypass = "count" /\ frames = <<"next", "complete", "next">>))
                     THEN "pass" ELSE "fail"
         \* The events and the way the read ended never change after they are read.
         /\ UNCHANGED <<frames, end>>
\* The whole run: pick a response and an ending, then the helper decides once.
Spec == Init /\ [][Check]_<<frames, end, phase>>
\* PROMISE: a pass means the helper saw at least two events, not just the error.
CompleteRequired == phase = "pass" => Len(frames) >= 2
\* PROMISE: a pass means the first event was the error and the second was complete,
\* never the other way round.
EventOrder == phase = "pass" => Len(frames) >= 2 /\ frames[1] = "next" /\ frames[2] = "complete"
\* PROMISE: a pass means the read ended cleanly, not by timeout or network error.
EofRequired == phase = "pass" => end = "eof"
\* PROMISE: a pass means the events were exactly next then complete, nothing after.
ExactFrames == phase = "pass" => GoodFrames
\* PROMISE: a good response that ended cleanly is never reported as a failure.
NoFalseFailure == phase = "fail" => ~GoodFrames \/ end /= "eof"
==================================================================================
