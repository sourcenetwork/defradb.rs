-------------------------- MODULE PgInsertTargets --------------------------
\* A client can ask what an INSERT returns or run it without asking first.
\* Both entry points check the same names. Neither may accept a duplicate.
\* Row counts and ON CONFLICT are handled only after translation checks them.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs validate_insert_targets, describe_target, translate_insert.
EXTENDS Naturals, Sequences  \* Count positions in the list of column names.
CONSTANT Fault  \* A red run drops one call or forgets an earlier name.
VARIABLES names, entry, pos, seen, outcome  \* The request, the scan and its answer.

Init ==  \* Start before either entry point has looked at a name.
    /\ names \in [1..3 -> {"a", "b", "c"}]  \* Include adjacent and separated repeats.
    /\ entry \in {"describe", "translate"}  \* The two independent calls to the validator.
    /\ pos = 1 /\ seen = {} /\ outcome = "checking"  \* Nothing is decided yet.

Success == IF entry = "describe" THEN "describe result" ELSE "build rows"  \* Only translation can build a row.
Decide(answer) ==  \* Finish without inspecting another name.
    /\ outcome' = answer  \* Return either success or the duplicate-column error.
    /\ UNCHANGED <<pos, seen>>  \* The scan stops here.

Next ==  \* Both entry points use the same target scan.
    /\ UNCHANGED <<names, entry>>  \* The statement and the caller stay the same.
    /\ CASE outcome # "checking" -> UNCHANGED <<pos, seen, outcome>>  \* A final decision stays final.
         [] entry = Fault -> Decide(Success)  \* Bug: this entry point never calls the validator.
         [] pos > Len(names) -> Decide(Success)  \* Every name passed.
         [] OTHER -> IF names[pos] \in seen  \* Did an earlier position already use this name?
                     THEN Decide("42701")  \* Refuse before returning metadata or building rows.
                     ELSE /\ seen' = IF Fault = "forget" THEN {names[pos]}  \* Bug: remember only the last name.
                                     ELSE seen \cup {names[pos]}  \* Normally remember every earlier name.
                          /\ pos' = pos + 1  \* Look at the next column.
                          /\ UNCHANGED outcome  \* The check is still in progress.

\* Each entry point must accept distinct names and refuse every list with a repeat.
INV_Targets == outcome = "checking" \/  \* Judge only a finished decision.
    outcome = IF \A i,j \in DOMAIN names : i # j => names[i] # names[j]  \* Compare all positions independently.
              THEN Success ELSE "42701"  \* A repeat has exactly one permitted answer.
=============================================================================
