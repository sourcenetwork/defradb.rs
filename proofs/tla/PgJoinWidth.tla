--------------------------- MODULE PgJoinWidth ---------------------------
\* A reader asks for both tables' fields. Each table may miss. A reader
\* can also ask for an empty page. Even then the server must announce both
\* tables' columns. After it sends a row, every place belongs to its table.
\* We use two occurrences, each with one key and one other field. Zero is
\* a missing document. SQL parsing and GraphQL literal escaping are tested
\* at the wire, not simulated here.
\* Rust: crates/database/pg-compat/src/handler/query_join/bind.rs expand_wildcards and BoundJoin::bind;
\* crates/database/pg-compat/src/handler/query_join.rs JoinWalker::window and encode_join_rows;
\* crates/database/pg-compat/src/handler/query_join/grouped.rs encode_grouped_join_rows.
EXTENDS Naturals, Sequences, FiniteSets       \* Count slots, concatenate them and count matches.
CONSTANT Mode                                 \* Each red run plants one mistake.
VARIABLES first, second, header, described, row, sent, page \* Describe precedes row delivery.
vars == <<first, second, header, described, row, sent, page>> \* Track the header and both results.
Fields(i) == << <<i, "key", "text">>, <<i, "amount", "float">> >>  \* Each slot carries its declared type.
Allocate(i) == IF Mode = "Keys" THEN <<Head(Fields(i))>> ELSE Fields(i) \* A broken wildcard requests only the join key.
Init == /\ first \in {0, 1}                  \* The first occurrence may miss.
        /\ second \in {0, 2}                 \* The second can miss independently.
        /\ (Mode = "Drop" => first = 0 /\ second = 0) \* Force the empty-packet bug in this red run.
        /\ header = <<>>                      \* No column description has been issued.
        /\ described = FALSE                  \* Even an empty header needs a delivery step.
        /\ row = <<>>                         \* No payload is available at first.
        /\ sent = FALSE                       \* No packet has gone out yet.
        /\ page = <<>>                        \* The grouped result has not been delivered.
Values(v) == <<v, v>>                         \* Both cells identify their source, or both are NULL.
Slot(v) == IF Mode = "Drop" /\ v = 0 THEN <<>> ELSE Values(v) \* A broken sender omits missing cells.
ReadFirst == IF Mode = "Name" /\ first = 0 THEN second ELSE first \* A name lookup can steal a later value.
\* Even an empty page must advertise all declared fields.
INV_Header == described => header = Fields(1) \o Fields(2) \* Check the announced schema before any rows.
\* A delivered row never has fewer or more cells than promised.
INV_Width == sent => Len(row) = Len(header)     \* Check even a packet with zero cells.
\* Each cell of a delivered row belongs to its own table.
INV_Position == sent => row = Values(first) \o Values(second) \* A miss cannot shift a later hit.
\* A reader asking for group three gets its full count. The first group is
\* NULL, the second an empty string, and the third has two matching paths.
Paths == << <<>>, <<"">>, <<"hit">>, <<"hit">> >> \* No value and an empty string are different keys.
Key(v) == IF Mode = "Merge" /\ v = <<>> THEN <<"">> ELSE v \* A bug confuses NULL with empty text.
Input == IF Mode = "Early" THEN <<Paths[3]>> ELSE Paths \* A bug slices raw paths before grouping.
Add(keys, key) == IF \E i \in DOMAIN keys : keys[i] = key \* Has the reader seen this group?
                  THEN keys ELSE Append(keys, key) \* Only new keys take another place.
RECURSIVE Groups(_)                          \* Build a list of groups in first-seen order.
Groups(n) == IF n = 0 THEN <<>>              \* No paths means no groups.
             ELSE Add(Groups(n-1), Key(Input[n])) \* Put the next path in its group.
Keys == Groups(Len(Input))                   \* Finish all groups before choosing a page.
Count(k) == Cardinality({i \in DOMAIN Input : Key(Input[i]) = k}) \* Count the group's complete paths.
Third == IF Len(Keys) < 3 THEN <<>>           \* OFFSET 2 can exhaust the results.
         ELSE <<Keys[3], Count(Keys[3])>>     \* LIMIT 1 selects the third complete group.
\* Both hits must still be in the third group after pagination.
INV_Group == sent => page = << <<"hit">>, 2 >> \* Check the delivered key and its entire count.
Describe == /\ ~described                    \* The client requests a description once.
            /\ header' = Allocate(1) \o Allocate(2) \* Resolve both wildcards before visiting rows.
            /\ described' = TRUE             \* The client now knows the promised slots.
            /\ UNCHANGED <<first, second, row, sent, page>> \* No result has been sent.
Deliver == /\ described /\ ~sent             \* Deliver at most once, after the description.
           /\ row' = Slot(ReadFirst) \o Slot(second) \* Write the two occurrences in order.
           /\ page' = Third                  \* Deliver the grouped page after counting.
           /\ sent' = TRUE                   \* Remember delivery independently of width.
           /\ UNCHANGED <<first, second, header, described>> \* Keep the promised places fixed.
Next == Describe \/ Deliver                  \* An empty page may stop after Describe.
Spec == Init /\ [][Next]_vars                   \* Stopping at the header is allowed.
=============================================================================
