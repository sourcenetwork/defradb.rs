-------------------------- MODULE PgGroupedJoin --------------------------
\* Two accounts have receipts. A clerk joins the sheets, then groups by a.key.
\* Both sheets have an amount and a key. The clerk must fetch the right ones,
\* keep duplicate receipts, and calculate before showing a page of the report.
\* Even when every receipt price is missing, the account still has a row.
\* Sheet already contains the five joined rows. SqlJoinWalk checks matching
\* and backtracking separately. This model does not parse clauses, evaluate
\* WHERE, sort by ORDER BY or predict which fetch order the database supplies.
\* We try every arrival order and both one-group windows in first-seen order.
\* Two reads stand for a work slice. We count live calculators, not heap bytes,
\* and do not model DISTINCT storage or the executor's scheduling policy.
\* crates/database/pg-compat/src/bridge/join.rs translate_join plans the columns.
\* crates/database/pg-compat/src/handler/query_join.rs build_field_list fetches them.
\* crates/database/pg-compat/src/handler/query_join/grouped.rs encode_grouped_join_rows
\* groups the joined rows, calls AggregateState::add, then AggregateState::finish.
EXTENDS Integers, Sequences  \* Compare amounts and keep columns in order.
CONSTANT Bug  \* Each red run changes just one rule.
VARIABLES fetched, pending, groups, page, answer, order, slice  \* Also remember key order and work since the last pause.
vars == <<fetched, pending, groups, page, answer, order, slice>>  \* Bundle the clerk's work for the steps below.

Keys == {1, 2}  \* There are two accounts.
Rows == 1..5  \* Each joined row gets its own ticket, even when prices repeat.
Missing == -1  \* A marker outside this example's positive prices and text ranks stands for SQL NULL.
Sheet == [aKey |-> <<1,2,1,1,1>>, bKey |-> <<1,1,1,1,1>>,  \* Group by account, not by receipt key.
          aAmount |-> <<5,7,5,5,5>>, bAmount |-> <<10,Missing,Missing,21,10>>,  \* The account amount is not the price.
          bLabel |-> <<2,Missing,Missing,1,2>>]  \* Ordered text ranks: blue comes before red.
Fetch == /\ fetched = {}  \* Before grouping, ask each sheet for its own columns.
         /\ fetched' = {"aKey", "bKey", "aAmount", "bLabel"}  \* Fetch join keys and inputs, not output aliases.
                       \cup (IF Bug = "DropInput" THEN {} ELSE {"bAmount"})  \* Include the price hidden inside SUM.
         /\ UNCHANGED <<pending, groups, page, answer, order, slice>>  \* No receipt has been counted yet.
Cell(field,i) == IF field \in fetched THEN Sheet[field][i] ELSE Missing  \* An unfetched field cannot be read.
Price(i) == Cell(IF Bug = "WrongSide" THEN "aAmount" ELSE "bAmount",i)  \* Keep the qualifier on the price.
Key(i) == Cell(IF Bug = "WrongKey" THEN "bKey" ELSE "aKey",i)  \* Keep the grouping column qualified too.

Empty == [rows |-> 0, priced |-> 0, total |-> 0, account |-> 0,  \* Start the two counts and two sums at zero.
          low |-> Missing, high |-> Missing, label |-> Missing]  \* No smallest or largest value yet.
Lesser(x,y) == IF x = Missing \/ (y # Missing /\ y < x) THEN y ELSE x  \* Ignore blank entries and keep the smaller value.
Greater(x,y) == IF x = Missing \/ (y # Missing /\ y > x) THEN y ELSE x  \* Ignore blank entries and keep the larger value.
Add(g,i) ==  \* Add one joined row to one group's calculators.
    LET p == Price(i)  \* Read the requested field, not its output alias.
    IN [rows |-> g.rows + 1,  \* COUNT(*) includes rows without prices.
        priced |-> g.priced + (IF p # Missing \/ Bug = "CountNull" THEN 1 ELSE 0),  \* COUNT(price) and AVG skip blanks.
        total |-> g.total + (IF p = Missing THEN 0 ELSE p),  \* Each non-null price contributes once.
        account |-> g.account + Cell("aAmount",i),  \* SUM(a.amount) counts repeated accounts once per match.
        low |-> Lesser(g.low,p), high |-> Greater(g.high,p),  \* Compare prices for MIN and MAX.
        label |-> Lesser(g.label,Cell("bLabel",i))]  \* A different input can have a different minimum.

Init == /\ pending = Rows  \* No joined row has been grouped.
        /\ fetched = {}  \* The field lists have not been built yet.
        /\ groups = [k \in Keys |-> Empty]  \* Keep the two accounts separate.
        /\ page \in Keys  \* Request the first or second group.
        /\ order = <<>> /\ slice = 0  \* No key seen or work done yet.
        /\ answer = <<>>  \* There is no result yet.
Read == \E i \in pending :  \* Try every possible arrival order.
          /\ fetched # {}  \* Fetch the inputs before reading the row.
          /\ (slice < 2 \/ Bug = "NoPause")  \* A full slice must pause before reading more.
          /\ slice' = slice + 1  \* Charge one unit for reading a row.
          /\ order' = IF Key(i) \in {order[j] : j \in DOMAIN order} THEN order ELSE Append(order,Key(i))  \* Rank each key once.
          /\ groups' = IF (page <= Len(order') /\ order'[page] = Key(i)) \/ Bug = "KeepAll"  \* Keep only the requested group.
                       THEN [groups EXCEPT ![Key(i)] = Add(@,i)] ELSE groups  \* Later matches still add to that group.
          /\ pending' = IF Bug = "EarlyLimit" THEN {} ELSE pending \ {i}  \* A page limit must not truncate the input.
          /\ UNCHANGED <<fetched, page, answer>>  \* No page may be sent while grouping.
Pause == /\ slice = 2 /\ pending # {}  \* Give other work a turn after two reads.
         /\ slice' = 0  \* Resume with a fresh allowance.
         /\ UNCHANGED <<fetched, pending, groups, page, answer, order>>  \* No row or group is lost.
Selected == IF page <= Len(order) THEN order[page] ELSE 1  \* The fallback only makes broken, incomplete runs observable.

IntCell(x) == <<"INT8", x>>  \* A typed integer result can also be null.
Encode(k,g) ==  \* SELECT SUM(b.amount) AS paid, a.key, COUNT(*), COUNT(b.amount), AVG, MIN, MAX, SUM(a.amount), MIN(b.label).
    LET s == IF g.priced = 0 /\ Bug # "EmptyZero" THEN Missing ELSE g.total  \* Zero without any prices is not a sum.
        avg == IF g.priced = 0 THEN Missing ELSE <<g.total,g.priced>>  \* Keep the fraction exact before wire rounding.
        tag == IF Bug = "WrongType" THEN "INT8" ELSE "FLOAT8"  \* An average can have a fractional part.
        paid == IntCell(IF Bug = "CountOnly" THEN g.rows ELSE s)  \* SUM must not be a row tally.
    IN (IF Bug = "KeysFirst" THEN <<IntCell(k),paid>> ELSE <<paid,IntCell(k)>>)  \* Keep the key in its SELECT slot.
       \o <<IntCell(g.rows), IntCell(g.priced), <<tag,avg>>,  \* Send each count and the average separately.
            IntCell(g.low), IntCell(g.high), IntCell(g.account), <<"TEXT",g.label>>>>  \* Preserve extrema and their types.
Send == /\ pending = {} /\ answer = <<>>  \* Only a completed group can go on the page.
        /\ answer' = Encode(Selected,groups[Selected])  \* Send this group's results once.
        /\ UNCHANGED <<fetched, pending, groups, page, order, slice>>  \* Encoding does not change the totals.
Next == Fetch \/ Read \/ Pause \/ Send \/ (answer # <<>> /\ UNCHANGED vars)  \* After sending, the clerk is done.
Spec == Init /\ [][Next]_vars  \* Explore both pages and all schedules.

\* The fetch plan includes the qualified fields used only inside functions.
INV_Inputs == fetched # {} => {"bAmount", "aAmount", "bLabel", "aKey"} \subseteq fetched  \* An alias is not a source column.
\* The page contains the right number of joined rows for its account.
INV_Group == answer # <<>> => answer[3] = IntCell(IF Selected = 1 THEN 4 ELSE 1)  \* Account 2 has just the blank receipt.
\* The clerk pauses after two receipts and uses only one group's calculators.
INV_Bounds == slice <= 2 /\ (groups[1] = Empty \/ groups[2] = Empty)  \* One page needs at most one running total.
\* Every cell, including a typed NULL, matches a hand calculation independent of the running totals.
INV_Results == answer # <<>> => answer =  \* Inspect the actual encoded slots after sending.
    IF Selected = 1 THEN <<IntCell(41), IntCell(1), IntCell(4), IntCell(3), <<"FLOAT8",<<41,3>>>>,  \* 10 + 21 + 10; one price is missing.
                       IntCell(10), IntCell(21), IntCell(20), <<"TEXT",1>>>>  \* Four copies of 5; blue comes first.
    ELSE <<IntCell(Missing), IntCell(2), IntCell(1), IntCell(0), <<"FLOAT8",Missing>>,  \* A row with no price counts only for COUNT(*).
           IntCell(Missing), IntCell(Missing), IntCell(7), <<"TEXT",Missing>>>>  \* Only the account has a value here.
=============================================================================
