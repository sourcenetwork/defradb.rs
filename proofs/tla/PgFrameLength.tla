---- MODULE PgFrameLength ----
\* A client sends one header, possibly split across reads. A later packet may
\* already be waiting. Only the declared size may authorize reading the body.
\* crates/database/pg-compat/src/wire/connection.rs: check_frame_length and
\* Connection::next gate decoding. wire/process.rs: run closes on a bad length.
EXTENDS Integers  \* PostgreSQL lengths are signed.
CONSTANT Fault  \* Choose one wrong rule for a negative control.
VARIABLES bytes, declared, fields, stage  \* Buffered prefix, length, required body, disposition.
vars == <<bytes, declared, fields, stage>>  \* All parts of this connection.
Init == /\ bytes = 0  \* The first read has not happened.
        /\ declared \in -1..13  \* Include both sides of every cutoff.
        /\ fields \in {0, 1, 2, 4, 5, 8}  \* Minimum payloads by frontend family.
        /\ stage = "read"  \* No message has reached the decoder.
Next == /\ stage = "read"  \* End the step once the header has been judged.
        /\ UNCHANGED <<declared, fields>>  \* Reads cannot change the message.
        /\ IF bytes < 5 THEN  \* Wait for the tag and all four length bytes.
              /\ bytes' \in (bytes+1)..18  \* A read may also include a following message.
              /\ UNCHANGED stage  \* Still collecting the header.
           ELSE /\ UNCHANGED bytes  \* Check before reading any more.
                /\ stage' = IF (IF Fault = "Buffered" THEN bytes-1 ELSE declared)  \* Never borrow later bytes.
                               >= 4 + (IF Fault = "HeaderOnly" THEN 0 ELSE fields)  \* Include each required field.
                            THEN "decode" ELSE "close"  \* Refuse with a fatal protocol error.
Spec == Init /\ [][Next]_vars  \* Follow any fragmentation pattern.
\* Every complete header is judged by its own signed length, including exact fits.
INV_Length == stage = "read" \/ ((stage = "decode") <=> (declared >= 4 + fields))  \* No partial body passes.
====
