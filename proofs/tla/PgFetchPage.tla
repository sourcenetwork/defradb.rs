------------------------- MODULE PgFetchPage -------------------------
\* Rust: crates/database/pg-compat/src/bridge/dml.rs fetch_limit, describe_target, translate_query
EXTENDS Naturals, Sequences
CONSTANT Mode
VARIABLES form, skip, stage, reply
vars == <<form,skip,stage,reply>>
Rows == <<"A","B","C">>
Errors == {"Ties","Percent","Invalid","Limit","Distinct","Grouped","Outer","Join"}
Init == /\ form \in Errors \cup {"None","Default","Zero","Two","Null","Bound"}
        /\ skip \in {0,1,4} /\ stage = "parse" /\ reply = <<>>
Reject == form \in Errors /\ Mode # form
Describe == /\ stage = "parse" /\ stage' = "describe"
            /\ reply' = IF (Reject /\ Mode # "Describe") \/ (form = "Bound" /\ Mode = "Placeholder")
                        THEN <<"error">> ELSE <<"code">>
            /\ UNCHANGED <<form,skip>>
Count == CASE form = "Default" /\ Mode # "Default" -> 1
           [] form = "Zero" /\ Mode # "Zero" -> 0
           [] form = "Two" /\ Mode # "Two" -> 2
           [] form = "Bound" /\ Mode # "Bound" -> 1
           [] form = "Null" /\ Mode = "Null" -> 1
           [] form = "None" /\ Mode = "None" -> 1
           [] OTHER -> 3
Min2(x,y) == IF x < y THEN x ELSE y
Start == IF Mode = "Offset" THEN 0 ELSE skip
Execute == /\ stage = "describe" /\ stage' = "done"
           /\ reply' = IF Reject /\ Mode # "Execute" THEN <<"error">>
                       ELSE SubSeq(Rows,Start+1,Min2(Start+Count,Len(Rows)))
           /\ UNCHANGED <<form,skip>>
Next == Describe \/ Execute
ExpectedCount == CASE form \in {"Default","Bound"} -> 1 [] form = "Two" -> 2
                    [] form = "Zero" -> 0 [] OTHER -> Len(Rows)
INV_Page == stage # "parse" =>
            reply = IF form \in Errors THEN <<"error">>
                    ELSE IF stage = "describe" THEN <<"code">>
                    ELSE SelectSeq(Rows, LAMBDA cell: LET i == CHOOSE j \in 1..3 : Rows[j] = cell
                                                        IN i > skip /\ i <= skip + ExpectedCount)
Spec == Init /\ [][Next]_vars
================================================================================
