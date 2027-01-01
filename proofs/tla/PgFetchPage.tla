------------------------- MODULE PgFetchPage -------------------------
\* A reader orders three codes A, B and C. Skipping A and fetching the next
\* row must return B. A count of zero must return no rows, not the rest.
\* Ask the server for the column description and for the result separately:
\* neither path may silently accept a request the server cannot honor.
\* A bad page inside either half of a combined result must also be caught.
\* But if that half is itself a UNION, refuse the nested operation before
\* looking at its inner FETCH 1.5. The client can tell the two errors apart.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `fetch_limit`, `describe_target`, `describe_operand_fetch`, `translate_query`
\* Rust: crates/database/pg-compat/src/bridge/set_ops.rs
\* `operands`
EXTENDS Naturals, Sequences  \* Count positions and take rows from an ordered list.
CONSTANT Mode  \* Run the real rules or introduce one specific mistake.
VARIABLES form, skip, stage, reply  \* The clause, offset, check in progress and its answer.
vars == <<form,skip,stage,reply>>  \* Keep the entire exchange in one snapshot.
Rows == <<"A","B","C">>  \* Each distinct code identifies one position in the sorted result.
Errors == {"Ties","Percent","Invalid","Limit","Distinct","Grouped","Outer","Join",  \* Unsupported forms must fail both checks.
           "LeftInvalid","RightTies"}  \* The left arm requests 1.5 rows or the right arm asks for ties.

\* Try each request before the server has sent anything back.
Init == /\ form \in Errors \cup {"None","Default","Zero","Two","Null","Bound","Nested"}  \* Also try a UNION inside a UNION.
        /\ skip \in {0,1,4} /\ stage = "parse" /\ reply = <<>>  \* Start at A, at B or beyond the last code.
\* Only the faulty path descends into the nested UNION and sees its fractional count.
Operand(fault) == IF form = "Nested" /\ Mode = fault THEN "LeftInvalid" ELSE form
Reject(arm) == arm \in Errors /\ Mode # arm  \* A fault named after a forbidden clause lets precisely that clause through.

Checked == ~((Mode = "SkipLeft" /\ form = "LeftInvalid")  \* Skipping the left arm misses the fractional count.
             \/ (Mode = "SkipRight" /\ form = "RightTies"))  \* Skipping the right arm misses the unsupported ties.
\* Describe promises a column even if execution will produce an empty page.
Describe == /\ stage = "parse" /\ stage' = "describe"  \* First ask for the column name, without reading any values.
            /\ reply' = LET arm == Operand("NestedDescribe") IN  \* Inspect the shape before checking a count.
                        IF arm = "Nested" THEN <<"0A000">>  \* The operand is not a single SELECT.
                        ELSE IF (Checked /\ Reject(arm) /\ Mode # "Describe")  \* Reject bad bounds even when the outer query has none.
                                \/ (form = "Bound" /\ Mode = "Placeholder")  \* Only a fault demands the parameter before Bind.
                             THEN <<"42601">> ELSE <<"code">>  \* Report bad SQL or promise the code column.
            /\ UNCHANGED <<form,skip>>  \* Describing the query cannot change the clause or offset.

\* Compute the cap used by the reader of the rows. A fault can drop or invent a cap.
Count == CASE form = "Default" /\ Mode # "Default" -> 1  \* FETCH NEXT ROW ONLY asks for one row.
           [] form = "Zero" /\ Mode # "Zero" -> 0  \* An explicit zero is an empty page.
           [] form = "Two" /\ Mode # "Two" -> 2  \* A positive literal bounds this page.
           [] form = "Bound" /\ Mode # "Bound" -> 1  \* The client supplies one when binding this parameter.
           [] form = "Null" /\ Mode = "Null" -> 1  \* Only the fault mistakes an explicit null for a missing number.
           [] form = "None" /\ Mode = "None" -> 1  \* Only the fault invents a cap when FETCH is absent.
           [] OTHER -> 3  \* Three is enough to return every remaining row in this example.
Min2(x,y) == IF x < y THEN x ELSE y  \* Stop at the earlier of the page boundary and the end of the table.
Start == IF Mode = "Offset" THEN 0 ELSE skip  \* Count skipped rows unless we deliberately forget the offset.

\* Independently test execution of the same SQL, even when the description failed.
Execute == /\ stage = "describe" /\ stage' = "done"  \* Record the result after checking the description.
           /\ reply' = LET arm == Operand("NestedExecute") IN  \* Execution checks the operands independently.
                       IF arm = "Nested" THEN <<"0A000">>  \* Reject the nested set before reading its rows.
                       ELSE IF Reject(arm) /\ Mode # "Execute" THEN <<"42601">>  \* Report an invalid bound.
                            ELSE SubSeq(Rows,Start+1,Min2(Start+Count,Len(Rows)))  \* Take the requested page.
           /\ UNCHANGED <<form,skip>>  \* Both checks answer the original request.
Next == Describe \/ Execute  \* The stage determines which of the two checks comes next.

\* Compute the promised count directly from the request, without consulting the faulty reader.
ExpectedCount == CASE form \in {"Default","Bound"} -> 1 [] form = "Two" -> 2  \* The default and this parameter mean one; the literal means two.
                    [] form = "Zero" -> 0 [] OTHER -> Len(Rows)  \* Zero returns nothing; null and no clause do not limit the result.
\* A supported request must announce the column and then return exactly the requested positions in order.
INV_Page == stage # "parse" =>  \* Check each response as soon as it is available.
            reply = CASE form = "Nested" -> <<"0A000">>  \* The unsupported operand takes precedence over its invalid count.
                      [] form \in Errors -> <<"42601">>  \* A bad bound on an ordinary arm remains a syntax error.
                      [] OTHER -> IF stage = "describe" THEN <<"code">>  \* Even a page of zero rows has a column.
                                  ELSE SelectSeq(Rows, LAMBDA cell: LET i == CHOOSE j \in 1..3 : Rows[j] = cell  \* Find each code's position.
                                                                    IN i > skip /\ i <= skip + ExpectedCount)  \* Keep only the requested positions.
Spec == Init /\ [][Next]_vars  \* Explore every initial request and the successive replies it can receive.
================================================================================
