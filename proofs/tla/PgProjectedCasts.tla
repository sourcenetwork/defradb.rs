------------------------- MODULE PgProjectedCasts -------------------------
\* Rust: crates/database/pg-compat/src/bridge/expr.rs
\* `translate_projection`.
\* Rust: crates/database/pg-compat/src/encode.rs
\* `projection_schema`.
\* Rust: crates/database/pg-compat/src/encode/projected_cast.rs
\* `integer_value`.
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `handle_query_single`.
\* A client asks about a column, or asks for the actual rows. Both paths must
\* check the cast before a read. Tiny signed ranges stand for PostgreSQL widths.
EXTENDS Integers, Sequences                              \* signed values and ordered cells
CONSTANT Mode                                          \* one planted mistake at a time
VARIABLES stage, path, example, oid, reads, result       \* input and observations
vars == <<stage,path,example,oid,reads,result>>          \* full machine state
\* Each example gives a source in tenths, expected output type and expected cell.
\* Empty cells are null. A string status separates overflows from successful nulls.
Examples == {<<"plain",19,701,<<19>>,"ok">>, <<"same",19,701,<<19>>,"ok">>, \* 1.9 unchanged
    <<"distinct",19,23,<<2>>,"ok">>,                       \* 1.9 and 2.5 collapse after rounding
    <<"cast",19,23,<<2>>,"ok">>, <<"cast",25,23,<<2>>,"ok">>,  \* positive tie
    <<"cast",-35,23,<<-4>>,"ok">>, <<"null",0,23,<<>>,"ok">>,  \* sign and null
    <<"cast",75,23,<<>>,"22003">>, <<"cast",-86,23,<<>>,"22003">>, \* both ends
    <<"cast",-80,23,<<-8>>,"ok">>, <<"inner",40,20,<<>>,"22003">>, \* narrow before wide
    <<"unsupported",19,0,<<>>,"42601">>, <<"set",19,0,<<>>,"42601">>} \* no dispatch
Init == /\ path \in {"simple","statement","portal","execute"} \* four entrances
        /\ example \in Examples /\ stage = "bind"             \* choose one request
        /\ oid = 0 /\ reads = 0 /\ result = <<"",<<>>>>       \* no answer yet
Kind == example[1]                                         \* parsed projection
Describe == path \in {"statement","portal"}                \* these paths only return fields
Refuse == (Kind = "unsupported" /\ Mode # "Accept") \/ (Kind = "set" /\ Mode # "Set")  \* no cast may disappear
Output == CASE Kind = "plain" \/ Kind = "same" -> 701     \* original type
            [] Kind = "inner" -> 20                       \* outer big integer
            [] OTHER -> 23                                \* integer
Bind == /\ stage = "bind" /\ Mode # "Stall"                \* check before dispatch
        /\ stage' = IF Refuse \/ Describe THEN "done" ELSE "read"  \* only valid executions fetch
        /\ oid' = IF Refuse THEN 0 ELSE IF Mode = "OldType" THEN 701 ELSE Output  \* bind the header
        /\ result' = <<IF Refuse THEN "42601" ELSE "ok",<<>>>> \* no cells during bind
        /\ reads' = IF Mode = "Early" THEN 1 ELSE 0          \* no row access here
        /\ UNCHANGED <<path,example>>                        \* fixed input
Round(n) == LET                                             \* split tenths at the lower neighbour
               q == n \div 10                               \* the smaller neighbour
               r == n % 10                                  \* distance above it
           IN IF r > 5 \/ (r = 5 /\ (q % 2 = 1 \/ Mode = "Tie")) THEN q+1 ELSE q  \* round half to even
Rounded == Round(example[2])                             \* projected number for the first row
Unique == IF Mode = "Before" \/ Rounded # Round(25)       \* compare output cells, not raw inputs
          THEN <<Rounded,Round(25)>> ELSE <<Rounded>>    \* one copy when their results agree
Bound == IF Kind = "inner" /\ Mode # "Widen" THEN 4 ELSE 8   \* inner narrow step matters
TooBig == (Rounded >= Bound /\ Mode # "Upper") \/ (Rounded < -Bound /\ Mode # "Lower") \* upper end excluded
Cell == CASE Kind = "null" /\ Mode # "Null" -> <<"ok",<<>>>> \* no numeric conversion
          [] Kind \in {"plain","same"} \/ Mode = "Strip" -> <<"ok",<<example[2]>>>>  \* unchanged value
          [] Kind = "distinct" -> <<"ok",Unique>>         \* deduplicate converted cells
          [] TooBig -> <<"22003",<<>>>>                   \* no saturating output
          [] OTHER -> <<"ok",<<Rounded>>>>                 \* checked integer
Read == /\ stage = "read" /\ Mode # "SkipRead"            \* describe never gets here
        /\ reads' = reads + 1 /\ result' = Cell         \* fetch and encode once
        /\ stage' = "done" /\ UNCHANGED <<oid,path,example>> \* use the bound type
Next == Bind \/ Read                                       \* at most two steps
\* Every accepted projection has the requested header, checked value and read count.
INV_Cast == /\ (stage # "done" => ENABLED Next)            \* every pending step runs
            /\ (stage = "bind" \/ oid = example[3])          \* both descriptions agree
            /\ (stage = "done" =>                          \* check every finished operation
                  /\ reads = (IF Describe \/ example[3] = 0 THEN 0 ELSE 1)  \* execution alone reads
                  /\ result = (IF Describe /\ example[3] # 0 THEN <<"ok",<<>>>>  \* metadata has no rows
                               ELSE <<example[5],example[4]>>))  \* fixture oracle
Spec == Init /\ [][Next]_vars                            \* begin unbound and follow the two steps
================================================================================
