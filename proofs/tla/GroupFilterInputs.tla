------------------------- MODULE GroupFilterInputs -------------------------
\* Bob and John share an age. Alice belongs to another group. A reader asks
\* for a count or an average, sometimes without asking to see the members.
\* Reading a name to answer that question must not print it in the reply.
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
\* Rust: crates/engine/query/src/mapper/filter/inspection.rs referenced_fields
EXTENDS Naturals, FiniteSets, Sequences \* Count members and inspect the predicate leaves.
CONSTANT Mode \* Each negative test removes one planner guarantee.
VARIABLES age, query, average, members, stage, slots, shown, hits, answer \* One group and one request.
vars == <<age, query, average, members, stage, slots, shown, hits, answer>> \* The complete state.
Rows == IF age = 32 THEN {1, 2} ELSE {3} \* Bob and John, or just Alice.
Data == <<[name |-> 1, points |-> 50], [name |-> 2, points |-> 10], [name |-> 3, points |-> 80]>> \* Name IDs and scores.
Test == CASE query = "or" -> << <<"name", 2>>, <<"points", 80>> >> \* John or a score of 80.
          [] query = "and" -> << <<"name", 2>>, <<"points", 10>> >> \* John with ten points.
          [] query = "not" -> << <<"name", 1>> >> \* Not Bob.
          [] OTHER -> << <<"name", 2>> >> \* John only.
Public == IF members THEN {"name"} ELSE {} \* Only a member selection asks to see names.
Base == Public \cup (IF average THEN {"points"} ELSE {}) \* Scores are operands, not count inputs.
Leaves == {Test[i][1] : i \in DOMAIN Test} \* Both sides of a logical predicate contribute.
Inputs == CASE Mode = "Count" /\ ~average -> {} \* Forget the count filter.
            [] Mode = "Average" /\ average -> {} \* Load the operand but forget the predicate.
            [] Mode = "Logical" /\ query # "equal" -> {} \* Stop at a logical wrapper.
            [] Mode = "Right" -> {Test[1][1]} \* Visit only the first branch.
            [] OTHER -> Leaves \* The real planner takes the union of referenced keys.
Matches(i, j) == LET field == Test[j][1] IN \* Evaluate one comparison using available data only.
                 field \in slots /\ Data[i][field] = Test[j][2] \* Missing slots cannot match.
Keep(i) == CASE query = "or" -> Matches(i, 1) \/ Matches(i, 2) \* Either leaf can qualify a member.
             [] query = "and" -> Matches(i, 1) /\ Matches(i, 2) \* Both must match.
             [] query = "not" -> ~Matches(i, 1) \* Exclude a match.
             [] OTHER -> Matches(i, 1) \* A single name comparison.
\* Independent expectations from the three people above. No planner or matcher is called here.
Wanted == IF age = 32 THEN {2} ELSE IF query \in {"or", "not"} THEN {3} ELSE {} \* Bob never qualifies.
Expected == IF ~average THEN Cardinality(Wanted) ELSE IF Wanted = {} THEN "null" \* No average of zero scores.
            ELSE IF age = 32 THEN 10 ELSE 80 \* Only John or Alice can supply a score.
Init == /\ age \in {19, 32} /\ query \in {"equal", "or", "and", "not"} \* Cover each group and predicate form.
        /\ average \in BOOLEAN /\ members \in BOOLEAN \* Vary the reduction and projection independently.
        /\ stage = "plan" /\ slots = {} /\ shown = {} /\ hits = {} /\ answer = "pending" \* No data yet.
Plan == /\ stage = "plan" /\ stage' = "match" \* Choose physical inputs and visible outputs separately.
        /\ slots' = Base \cup Inputs \* A narrow projection cannot suppress a required field.
        /\ shown' = IF Mode = "Leak" THEN Public \cup Inputs ELSE Public \* Only the negative test exposes private keys.
        /\ UNCHANGED <<age, query, average, members, hits, answer>> \* Planning reads no members.
Match == /\ stage = "match" /\ stage' = "reduce" \* Visit the group, not just its displayed members.
         /\ hits' = {i \in Rows : Keep(i)} \* Keep matching row IDs.
         /\ UNCHANGED <<age, query, average, members, slots, shown, answer>> \* Keep the chosen projection.
Score(i) == IF i \in hits /\ "points" \in slots THEN Data[i].points ELSE 0 \* Only retained scores contribute.
Reduce == /\ stage = "reduce" /\ stage' = "done" \* Emit the requested number.
          /\ answer' = IF ~average THEN Cardinality(hits) ELSE IF hits = {} THEN "null" \* Empty COUNT is zero.
                        ELSE (Score(1) + Score(2) + Score(3)) \div Cardinality(hits) \* All fixture means are integral.
          /\ UNCHANGED <<age, query, average, members, slots, shown, hits>> \* Reduction never changes the match set.
Next == Plan \/ Match \/ Reduce \* Build the plan before inspecting rows.
INV_Projection == stage = "done" => hits = Wanted /\ answer = Expected /\ shown = Public \* Both values and keys matter.
Spec == Init /\ [][Next]_vars \* An exchange ends at the response.
================================================================================
