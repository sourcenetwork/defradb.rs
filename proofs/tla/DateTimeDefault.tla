---------------------- MODULE DateTimeDefault ----------------------
\* An author supplies a local clock reading and a zone. The schema writer
\* prints Z, so it must move the clock first and trim only insignificant zeros.
\* crates/engine/query/src/sdl_parse/helpers.rs normalize_datetime_string
\* crates/building-blocks/document/src/encoding.rs format_time_rfc3339_nano
\* and trim_rfc3339_trailing_zeros. Calendar conversion belongs to Chrono.
EXTENDS Integers  \* Signed seconds let us cross midnight in either direction.
CONSTANTS Convert, Trim  \* Switch off either correction to plant a bug.
VARIABLES clock, zone, nanos, output  \* Parsed input and the printed UTC parts.

Init ==  \* Pick local readings near either end of the day.
    /\ clock \in {1800, 84600}  \* Seconds from midnight.
    /\ zone \in {-12600, 0, 7200}  \* Signed seconds east of UTC.
    /\ nanos \in {0, 1, 123400000}  \* Whole, full precision, and padded.
    /\ output = [seconds |-> clock, fraction |-> nanos, width |-> 9, done |-> FALSE, stored |-> FALSE]  \* Not yet written.

Next ==  \* Convert once, then remove one final zero per step.
    /\ UNCHANGED <<clock, zone, nanos>>  \* Keep the original for comparison.
    /\ IF ~output.done THEN  \* Write the UTC clock and omit a zero fraction.
           output' = [output EXCEPT !.seconds = IF Convert THEN clock - zone ELSE clock,  \* Z means zero offset.
                                    !.width = IF nanos = 0 THEN 0 ELSE 9,  \* Start with all significant places available.
                                    !.done = TRUE]  \* The offset is now settled.
       ELSE IF Trim /\ output.width > 0 /\ output.fraction % 10 = 0 THEN  \* A trailing zero can go.
           output' = [output EXCEPT !.fraction = @ \div 10, !.width = @ - 1]  \* Shorten by one decimal place.
       ELSE output' = [output EXCEPT !.stored = TRUE]  \* Publish only after trimming.

\* Reading the Z clock back in the original zone restores both parts of the input.
INV_SameInstant == output.done =>  \* Check even while shortening the fraction.
    /\ output.seconds + zone = clock  \* Undo the zone change.
    /\ output.fraction * 10^(9 - output.width) = nanos  \* Pad back to nanoseconds.

\* When the writer stops, a fraction is absent or ends with a nonzero digit.
INV_ShortestFraction == output.stored =>  \* Only check the final spelling.
    IF nanos = 0 THEN output.width = 0 ELSE output.fraction % 10 # 0  \* No redundant digits.
====================================================================
