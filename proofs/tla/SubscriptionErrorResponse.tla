------------------------ MODULE SubscriptionErrorResponse ------------------------
\* Testo must not pass an SSE open refusal after reading only its error frame.
\* Rust: tools/integration-test/src/actions/query/subscription.rs
\* SubscriptionRequest::open_http; tools/integration-test/src/actions/query/
\* subscription_error_sse.rs read_sse_error and parse_sse_error.
EXTENDS Naturals, Sequences
\* Red may omit evidence of completion, clean EOF, frame order, or exact count.
CONSTANT Bypass
\* Record the wire events, how the read ends, and the helper's verdict.
VARIABLES frames, end, phase
\* An error event must come first, followed by exactly one complete event.
GoodFrames == frames = <<"next", "complete">>
\* The peer may cut the response short, leave it open, or send extra frames.
Init == /\ frames \in {<<"next">>, <<"complete", "next">>,
                       <<"next", "complete">>, <<"next", "complete", "next">>}
        /\ end \in {"eof", "deadline", "streamError"}
        /\ phase = "reading"
\* No verdict passes before the read has ended successfully and frames match.
Check == /\ phase = "reading"
         /\ phase' = IF (end = "eof" \/ Bypass = "eof")
                        /\ (GoodFrames
                            \/ (Bypass = "complete" /\ frames = <<"next">>)
                            \/ (Bypass = "order" /\ frames = <<"complete", "next">>)
                            \/ (Bypass = "count" /\ frames = <<"next", "complete", "next">>))
                     THEN "pass" ELSE "fail"
         /\ UNCHANGED <<frames, end>>
\* Once the helper reports a result it does not change that result.
Spec == Init /\ [][Check]_<<frames, end, phase>>
\* A first next event alone never satisfies the helper.
CompleteRequired == phase = "pass" => Len(frames) >= 2
\* A passing refusal starts with next and ends with complete, never reversed.
EventOrder == phase = "pass" => frames[1] = "next" /\ frames[2] = "complete"
\* A timeout or read error is not a clean EOF.
EofRequired == phase = "pass" => end = "eof"
\* A clean refusal has no events after completion.
ExactFrames == phase = "pass" => GoodFrames
\* A well-formed response ending at EOF must not fail.
NoFalseFailure == phase = "fail" => ~GoodFrames \/ end /= "eof"
==================================================================================
