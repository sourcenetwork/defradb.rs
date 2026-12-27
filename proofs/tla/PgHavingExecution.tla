---------------- MODULE PgHavingExecution ----------------
\* A clerk counts four rows that arrive two at a time and fall into two groups.
\* Only a group whose rows were all counted may be tested by HAVING, and LIMIT
\* applies to the groups that pass. The clerk may never hold more than one page
\* of rows, and pays from a fixed allowance for each group and each different
\* value kept. Two columns carry the same label; HAVING must test the aggregate
\* the client wrote, not the first column with that label.
\* This model does not cover parsing, arithmetic or concurrent writers:
\* the pages all read one snapshot.
\* Rust: crates/database/pg-compat/src/handler/having/mod.rs push_rows fetches the pages.
\* Rust: crates/database/pg-compat/src/handler/having/bind.rs Binder::function gives aggregates slots.
\* Rust: crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate counts a row.
\* Rust: crates/database/pg-compat/src/handler/having/plan.rs Plan::push, Plan::finish.
EXTENDS Naturals, Sequences, FiniteSets
\* Every negative control removes just one guard from the steps below.
CONSTANT Bug
\* The page in hand, the next row to fetch, the rows counted, both groups'
\* counters, the allowance and what was paid from it, and the answer.
VARIABLES page, cursor, done, counts, seen, budget, paid, failed, output, finished, tested
\* List every state component for stuttering steps.
vars == <<page, cursor, done, counts, seen, budget, paid, failed, output, finished, tested>>
\* The group of each row: three rows belong to group one and one to group two.
Input == <<1, 1, 1, 2>>
\* Zero stands for SQL NULL in the counted column.
Null == 0
\* Group one holds a seven, a NULL and the same seven again.
Cell == <<7, Null, 7, 7>>
\* The FILTER predicate accepts only the first row of group one and group two's row.
Passes == <<TRUE, FALSE, FALSE, TRUE>>
\* COUNT(*), COUNT(v), COUNT(DISTINCT v) and COUNT(v) FILTER each have a slot.
Slots == {"star", "value", "distinct", "filtered"}
\* A page holds at most two rows.
PageRows == 2
\* SELECT COUNT(*) AS x, COUNT(v) AS x: one label, two aggregates.
Projection == <<[label |-> "x", slot |-> "star"], [label |-> "x", slot |-> "value"]>>
\* HAVING COUNT(v) = 2 names the second aggregate.
Wanted == "value"
\* Find the slot by the whole aggregate. The planted bug takes the first equal label.
Bound == IF Bug = "alias"
         THEN Projection[CHOOSE i \in DOMAIN Projection :
                Projection[i].label = "x" /\ \A j \in 1..(i - 1) : Projection[j].label # "x"].slot
         ELSE Wanted
\* Nothing is fetched or counted yet; try an allowance that is one short and one that fits.
Init == /\ page = <<>> /\ cursor = 1 /\ done = 0
        /\ counts = [g \in {1, 2} |-> [s \in Slots |-> 0]]
        /\ seen = [g \in {1, 2} |-> {}]
        /\ budget \in {3, 4} /\ paid = 0 /\ failed = FALSE
        /\ output = <<>> /\ finished = FALSE /\ tested = 0
\* Ask for the next page only once the last one is used up.
Fetch == /\ ~finished /\ ~failed /\ page = <<>> /\ cursor <= Len(Input)
         \* The planted bug asks for the whole collection at once.
         /\ LET last == IF Bug = "whole" THEN Len(Input)
                        ELSE IF cursor + PageRows - 1 < Len(Input) THEN cursor + PageRows - 1
                        ELSE Len(Input)
            IN /\ page' = [i \in 1..(last - cursor + 1) |-> cursor + i - 1]
               /\ cursor' = last + 1
         /\ UNCHANGED <<done, counts, seen, budget, paid, failed, output, finished, tested>>
\* Whether this row reaches COUNT(v) and the aggregates built on it.
Present(row) == Cell[row] # Null \/ Bug = "null"
\* Whether COUNT(DISTINCT v) has not kept this value yet.
New(row) == Present(row) /\ (Cell[row] \notin seen[Input[row]] \/ Bug = "distinct")
\* Whether the FILTER clause admits this row.
Admitted(row) == Present(row) /\ (Passes[row] \/ Bug = "filter")
\* A group is kept from its first row on.
Kept(group) == counts[group]["star"] > 0
\* What keeping this row's group and value costs. The planted bug forgets the value.
Cost(row) == (IF Kept(Input[row]) THEN 0 ELSE 1)
             + (IF New(row) /\ Bug # "uncharged" THEN 1 ELSE 0)
\* Count the page's next row in its group, or stop when the allowance cannot pay for it.
Read == /\ ~finished /\ ~failed /\ page # <<>>
        /\ LET row == Head(page)
               group == Input[row]
               one(yes) == IF yes THEN 1 ELSE 0
           IN IF paid + Cost(row) > budget
              THEN failed' = TRUE /\ UNCHANGED <<page, done, counts, seen, paid>>
              ELSE /\ failed' = FALSE /\ page' = Tail(page) /\ done' = done + 1
                   /\ paid' = paid + Cost(row)
                   /\ counts' = [counts EXCEPT ![group] =
                        [star |-> @["star"] + 1,
                         value |-> @["value"] + one(Present(row)),
                         distinct |-> @["distinct"] + one(New(row)),
                         filtered |-> @["filtered"] + one(Admitted(row))]]
                   /\ seen' = IF New(row) THEN [seen EXCEPT ![group] = @ \cup {Cell[row]}] ELSE seen
        /\ UNCHANGED <<cursor, budget, output, finished, tested>>
\* HAVING COUNT(v) = 2 LIMIT 1, after every row. The planted bug spends LIMIT on input rows.
Finish == /\ ~finished /\ ~failed
          /\ (page = <<>> /\ cursor > Len(Input)) \/ (Bug = "window" /\ done = 2)
          /\ LET kept == SelectSeq(<<1, 2>>, LAMBDA g : counts[g][Bound] = 2)
             IN output' = IF kept = <<>> THEN <<>> ELSE <<Head(kept)>>
          /\ tested' = counts[1][Bound] /\ finished' = TRUE
          /\ UNCHANGED <<page, cursor, done, counts, seen, budget, paid, failed>>
\* The clerk fetches a page, counts a row or answers.
Next == Fetch \/ Read \/ Finish
\* The rows of one group counted so far.
Rows(group) == {row \in 1..done : Input[row] = group}
\* HAVING tested the aggregate the client wrote, whatever its column is called.
Identity == finished => tested = counts[1][Wanted]
\* Each counter equals its definition over the rows read: all rows, the rows with
\* a value, the different values, and the rows with a value that pass FILTER.
CountSemantics == \A g \in {1, 2} :
    /\ counts[g]["star"] = Cardinality(Rows(g))
    /\ counts[g]["value"] = Cardinality({row \in Rows(g) : Cell[row] # Null})
    /\ counts[g]["distinct"] = Cardinality({Cell[row] : row \in Rows(g)} \ {Null})
    /\ counts[g]["filtered"] = Cardinality({row \in Rows(g) : Cell[row] # Null /\ Passes[row]})
\* The complete group one passes; limiting its input rows instead would lose it.
WindowAfterHaving == finished => output = <<1>>
\* The clerk never holds more than one page of rows.
OnePage == Len(page) <= PageRows
\* Everything kept was paid for and fits the allowance.
WithinBudget == Cardinality({g \in {1, 2} : Kept(g)})
                + Cardinality(seen[1]) + Cardinality(seen[2]) <= budget
\* An allowance that fits the whole answer never refuses the query.
NoFalseRefusal == budget = 4 => ~failed
\* Weak fairness ensures every query eventually answers or is refused.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
\* Before any input is read the binder sees the left and right operand types.
\* Rust: crates/database/pg-compat/src/handler/having/bind.rs comparison_items, check_comparable.
\* Rust: crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode.
\* A quoted number or Boolean can take its comparison partner's type.
Operands == {"int", "bool", "quoted-number", "quoted-bool", "bad-quote", "null"}
\* A quoted operand has text type unless the other side supplies a type.
Typed(x, y) == IF x = "quoted-number" /\ y = "int" THEN "int"
               ELSE IF x = "quoted-bool" /\ y = "bool" THEN "bool"
               ELSE IF x \in {"quoted-number", "quoted-bool", "bad-quote"} THEN "text"
               ELSE x
\* NULL has no type. The planted bug waits until an actual row is evaluated.
AdmittedAtBind(x, y) == Bug = "late" \/ x = "null" \/ y = "null" \/ Typed(x, y) = Typed(y, x)
\* Empty input cannot hide a mismatch.
EarlyTypeCheck == done = 0 => /\ ~AdmittedAtBind("int", "bool")
                  /\ ~AdmittedAtBind("bool", "bad-quote")
                  /\ \A x, y \in Operands : AdmittedAtBind(x, y) = AdmittedAtBind(y, x)
\* A list and a range use the same type hint as the single comparison.
HintedType == IF Bug = "no-hint" THEN "text" ELSE Typed("quoted-number", "int")
\* The list item is an integer, so the quoted number should bind as an integer too.
ListHint == done = 0 => HintedType = "int"
\* Only a projected expression can sort the rows of a DISTINCT result.
OrderAccepted(projected) == projected \/ Bug = "hidden-order"
\* Two groups with equal output cannot disagree on their sort value.
ProjectedOrder == done = 0 => OrderAccepted(TRUE) /\ ~OrderAccepted(FALSE)
\* Rust: crates/database/pg-compat/src/handler/having/value.rs instant.
\* Two clocks can show the same instant in different time zones.
Key(wall, zone) == IF Bug = "wall" THEN wall ELSE wall - zone
\* The grouping key includes the offset adjustment and keeps neighboring instants distinct.
InstantKey == done = 0 => Key(1, 1) = Key(0, 0) /\ Key(1, 1) < Key(2, 1)
\* Rust: crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode.
\* Count columns before allocating the output. A signed short can hold 32767.
WidthAllowed(n) == n <= 32767 \/ Bug = "wide"
\* Both edges of the supported range matter.
WidthBound == done = 0 => WidthAllowed(32767) /\ ~WidthAllowed(32768)
\* Rust: crates/database/pg-compat/src/handler/having/mod.rs having_source.
\* Rust: crates/database/pg-compat/src/handler/having/bind.rs Binder::expression, Binder::function.
\* A table modifier or a different cast or aggregate must not slip through.
Supports(feature) == feature = "ordinary" \/ Bug = feature
\* A modifier with no supported semantics cannot disappear from the query.
NoIgnoredModifier == done = 0 => /\ Supports("ordinary")
                                  /\ \A f \in {"sample", "alias-list", "try-cast", "all-star"} : ~Supports(f)
\* Rust: crates/database/pg-compat/src/bridge/dml.rs is_having.
\* Rust: crates/database/pg-compat/src/handler/having/mod.rs handle_having.
\* A query without FROM starts with one row, and HAVING still decides the answer.
SyntheticRows(predicate) == IF predicate \/ Bug = "synthetic" THEN 1 ELSE 0
\* A false predicate cannot leak the synthetic row.
SyntheticFilter == done = 0 => SyntheticRows(FALSE) = 0 /\ SyntheticRows(TRUE) = 1
====================================================
