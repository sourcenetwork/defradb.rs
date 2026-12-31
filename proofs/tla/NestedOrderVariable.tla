-------------------------- MODULE NestedOrderVariable --------------------------
\* Three books compete for the first place. A nested sort by publisher year
\* picks two recent books, so their ratings must break the tie. A variable,
\* literal or aggregate selector must preserve the requested keys. Only
\* nullable variable lists can leave a whole position empty before the rating.
EXTENDS Naturals, Sequences                              \* numbers and ordered keys
\* Rust: crates/engine/query/src/query_parse/ordering.rs parse_order_value, parse_order_from_json, parse_order_condition
CONSTANT Mode                                            \* one deliberate error per red run
VARIABLES desc, alias, phase, keys, rating, origin, shape  \* request, parsed keys and first result
vars == <<desc, alias, phase, keys, rating, origin, shape>> \* all changing values
Year == <<"publisher", "yearOpened">>                    \* visit the publisher before reading its year
Tie == <<"rating">>                                      \* choose the lowest rating on a tie
Init == /\ desc \in BOOLEAN /\ alias \in BOOLEAN /\ phase = "input"  \* try both directions and names
        /\ origin \in {"Literal","Variable","Selector"}   \* each way to supply the order
        /\ shape \in {"Valid","Null","NullItem","Empty","Wide","NestedWide","BadDirection","NonObject"} \* a null item differs from a null direction
        /\ keys = <<>> /\ rating = 0                     \* nothing parsed or chosen yet
Ignored == shape \in {"Null","Empty","NullItem"}          \* only rating remains when this input is accepted
Invalid == shape \in {"Wide","NestedWide","BadDirection","NonObject"} \* ambiguous or invalid keys
           \/ (shape = "NullItem" /\ origin = "Literal") \* only resolved lists may skip a null item
Reject == IF shape # "NullItem" THEN Invalid /\ Mode # shape \* bad directions, excess fields and non-null scalars are errors
          ELSE IF origin = "Literal" THEN Mode # "LiteralNull" \* a literal list still requires objects
          ELSE Mode = "NullItem"                         \* a faulty variable parser rejects the empty position
Parse == /\ phase = "input"                              \* read the input once
         /\ phase' = IF Reject THEN "error" ELSE "sort" \* reject before sorting
         /\ keys' = IF Ignored /\ Mode # shape THEN <<Tie>> \* only rating remains
                    ELSE CASE Mode = origin -> <<Tie>>   \* bug: one input form drops the first key
                           [] Mode = "Reverse" -> <<Tie, Year>> \* bug: precedence reversed for all forms
                           [] Mode = "Alias" /\ alias -> <<Year, <<"_alias", "rating">>>> \* bug: fictitious hop
                           [] OTHER -> <<Year, Tie>>     \* retain both requested paths
         /\ UNCHANGED <<desc, alias, rating, origin, shape>> \* no document selected yet
\* One older book rated 1 and two newer ones rated 6 and 5, with rating ASC.
Sort == /\ phase = "sort" /\ phase' = "output"           \* only accepted orders reach the page
        /\ rating' = IF keys[1] = Tie \/ (IF Mode = "Direction" THEN desc ELSE ~desc) THEN 1 \* rating or oldest first
                     ELSE IF Mode = "IgnoreTie" \/ keys[2] # Tie THEN 6 ELSE 5 \* newest first needs the tie-breaker
        /\ UNCHANGED <<desc, alias, keys, origin, shape>> \* sorting does not rewrite keys
Next == Parse \/ Sort                                    \* stop on rejection or after a page
\* Only invalid shapes fail, and accepted shapes retain the exact keys and winner.
INV_Order == /\ phase # "input" => (phase = "error") = Invalid \* no invalid input goes through
             /\ phase = "output" =>                      \* examine the returned page
                   /\ keys = (IF Ignored THEN <<Tie>> ELSE <<Year, Tie>>) \* correct priority
                   /\ rating = (IF desc /\ ~Ignored THEN 5 ELSE 1) \* check the winning book
Spec == Init /\ [][Next]_vars                            \* begin at input and take those steps
================================================================================
