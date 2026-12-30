--------------------------- MODULE UnnamedPortalPages ---------------------------
\* A client requests one row at a time from the unnamed portal.
\* A suspended read or write must resume at the next row, even at the named limit.
\* Closing or replacing the portal must never pass its rows or count to the next query.
\* Rust: crates/database/pg-compat/src/wire/connection.rs
\* `begin_execute`, `end_execute`, `named_page`, `forget_page`, `clear_pages`
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `dispatch`, `run`
EXTENDS Naturals, Sequences                                          \* Count rows in their delivery order.
CONSTANT Fault                                                       \* Select one broken implementation per check.
VARIABLES phase, next, full, rest, sent, count, runs                   \* Observe the remaining rows and the command total.
vars == <<phase, next, full, rest, sent, count, runs>>                \* Include the named budget and every observation.
Init == /\ next \in {"page", "drain", "bind", "close", "end", "simple"} \* A new message follows the first page.
        /\ full \in BOOLEAN /\ phase = "first"                        \* All named positions may already be occupied.
        /\ rest = <<1, 2>> /\ sent = <<>> /\ count = 0 /\ runs = 0   \* The first execution has two rows to return.
First == /\ phase = "first" /\ phase' = "resume"                    \* The client receives a suspension notice.
         /\ sent' = <<Head(rest)>> /\ runs' = 1                        \* The command ran once for the first page.
         /\ rest' = IF Fault = "drop" \/ (full /\ Fault = "budget") THEN <<>> ELSE Tail(rest) \* Hold the unread row.
         /\ count' = IF Fault = "count" THEN 0 ELSE 1                 \* Save the first page count too.
         /\ UNCHANGED <<next, full>>                                  \* Named capacity is separate.
Continue == next \in {"page", "drain"}                               \* Resume with a limited or unlimited fetch.
Fresh == next = "bind"                                                \* A different request has one row of its own.
More == IF Continue THEN (IF Fault = "restart" THEN <<1, 2>> ELSE rest) \* Never rerun the command.
        ELSE IF Fault = next THEN rest ELSE IF Fresh THEN <<3>> ELSE <<>> \* Close and transaction end discard pending rows.
Resume == /\ phase = "resume" /\ phase' = "finish"                  \* Read the selected binding or observe its absence.
          /\ sent' = sent \o More /\ rest' = <<>>                     \* Drain the second page or replacement.
          /\ count' = (IF Continue \/ (Fresh /\ Fault = "carry") THEN count ELSE 0) + Len(More) \* Count only this binding.
          /\ runs' = runs + (IF Fresh \/ (Continue /\ Fault = "repeat") THEN 1 ELSE 0) \* A resume is not a second write.
          /\ UNCHANGED <<next, full>>                                 \* This is still the same client.
Finish == /\ phase = "finish" /\ phase' = "done"                    \* An exactly full last page needs an empty fetch.
          /\ count' = IF next = "page" /\ Fault = "empty" THEN 0 ELSE count \* Empty completion keeps prior pages.
          /\ UNCHANGED <<next, full, rest, sent, runs>>               \* Completion adds no rows.
Next == First \/ Resume \/ Finish                                      \* Advance the exchange by one step.
\* The client sees each requested row once, the correct total and no extra write.
INV_Pages == phase = "done" =>                                        \* Inspect the completed exchange.
    IF Continue THEN sent = <<1, 2>> /\ count = 2 /\ runs = 1         \* A resume delivers just the outstanding row.
    ELSE IF Fresh THEN sent = <<1, 3>> /\ count = 1 /\ runs = 2       \* A new bind starts its own total.
    ELSE sent = <<1>> /\ count = 0 /\ runs = 1                       \* A retired portal can never send another row.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
