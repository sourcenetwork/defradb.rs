------------------------- MODULE PgJsonInput -------------------------
\* A client inserts the same spelling into JSON and text columns.
\* One stores the parsed value, the other the original characters.
\* A malformed JSON value must fail before any row is written.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs value, into_variables, variables
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_insert, translate_update, translate_upsert
\* Rust: crates/database/pg-compat/src/handler/execute.rs translate_sql, run_upsert_rows
\* Rust: crates/database/pg-compat/src/handler/mod.rs handle_mutation_single
EXTENDS Naturals, Sequences \* Inputs and the sequence of stored cells.
CONSTANT Mode \* Each negative run changes one decision.
VARIABLES op, source, txn, phase, bound, written, error \* Track the write type, input, transaction and outcome.
vars == <<op, source, txn, phase, bound, written, error>> \* Full state for a SQL request.
Writes == {"Insert", "Update", "ConflictInsert", "ConflictUpdate", "Bound"} \* Direct, conflict and parameterized paths.
Inputs == {"Object", "String", "Array", "Number", "Bool", "Null", "Malformed"} \* Every JSON shape plus malformed input.
Init == /\ op \in Writes /\ source \in Inputs /\ txn \in BOOLEAN \* Exercise each path inside and outside a transaction.
        /\ phase = "parse" /\ bound = "" /\ written = <<>> /\ error = "" \* No cells are written before parsing.
Decode == /\ phase = "parse" /\ Mode # "Stuck" \* Decode before dispatching a mutation.
          /\ phase' = IF source = "Malformed" /\ Mode # "Accept" THEN "done" ELSE "run" \* A malformed literal must stop here.
          /\ bound' = CASE Mode = op \/ Mode = source \/ (txn /\ Mode = "Snapshot") -> "Raw" \* A broken route could leave a quoted input unparsed.
                           [] source = "Null" -> "Absent" \* Null maps to an absent value.
                           [] OTHER -> source \* Other inputs retain their JSON type.
          /\ error' = IF phase' = "done" /\ Mode # "State" THEN "22P02" ELSE "" \* Report invalid text representation on rejection.
          /\ written' = IF phase' = "done" /\ Mode = "Prefix" THEN <<"Partial">> ELSE <<>> \* A rejected batch must not insert any prefix.
          /\ UNCHANGED <<op, source, txn>> \* Keep the same statement and transaction.
Run == /\ phase = "run" /\ phase' = "done" \* Execute only a successfully decoded statement.
       /\ LET key == IF Mode = "Check" THEN "Raw" ELSE "Matched" \* The conflict check has its own input.
              assignment == IF Mode = "Alias" THEN key ELSE bound \* The assignment must not reuse the match key.
              row == IF op = "ConflictUpdate" THEN <<key,assignment>> ELSE <<bound>> \* A conflict update consumes both bindings.
          IN written' = Append(row, IF Mode = "Text" THEN bound ELSE "Raw") \* A text column still receives raw text.
       /\ UNCHANGED <<op,source,txn,bound,error>> \* The mutation must not change how parsing succeeded.
Next == Decode \/ Run \* Parse first, then execute if valid.
Expected == IF source = "Null" THEN "Absent" ELSE source \* The destination determines the expected typed value.
\* Each write can finish, storing typed values on success and nothing on a JSON error.
INV_Write == /\ phase # "done" => ENABLED Next \* A nonterminal state must be able to advance.
             /\ phase = "done" => \* Check every successful and rejected request.
                IF source = "Malformed" THEN error = "22P02" /\ written = <<>> \* Invalid JSON fails without any visible write.
                ELSE /\ error = "" \* A valid value must succeed.
                     /\ written = IF op = "ConflictUpdate" THEN <<"Matched",Expected,"Raw">> \* Conflict keys and assignments remain independent.
                                   ELSE <<Expected,"Raw">> \* Other writes store the typed value beside unchanged text.
Spec == Init /\ [][Next]_vars \* Start with no written cells.
================================================================================
