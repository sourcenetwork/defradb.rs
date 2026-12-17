----------------------- MODULE PgCascadeParents -----------------------
\* Find the staff of closing stores, then the shifts of those employees.
\* A failed standalone delete must publish none of that work.
\* Rust: crates/database/pg-compat/src/handler/cascade.rs: follow_rows,
\* cascade_children, delete_tree and handle_delete_with_cascade.
EXTENDS Naturals  \* Number rows independently of their column values.
CONSTANT Mode  \* Each red case changes one decision.
VARIABLES stores, staff, shifts, pending, phase, failed, published  \* Discovery and durable outcome.
vars == <<stores, staff, shifts, pending, phase, failed, published>>  \* Whole statement state.

\* Each tuple maps row numbers to values in one column of the snapshot.
Null == 0  \* No real key is zero.
StoreKey == <<10, 20, 20, Null>>  \* Two parents can supply the same predicate.
StaffStore == <<10, 20, 20, 30, Null, 10>>  \* Unrelated staff and an orphan must survive.
StaffKey == <<11, 12, 13, 14, 15, Null>>  \* A matched employee may supply no shift key.
ShiftStaff == <<13, 11, 12, 13, 14, 15, Null>>  \* One employee has two shifts.
Keys(rows, column) == {column[r] : r \in rows} \ {Null}  \* Queue each non-null key once.

Init == /\ stores \in SUBSET (DOMAIN StoreKey)  \* Including no matching parents.
        /\ LET parents == IF Mode = "First" THEN {s \in stores : \A t \in stores : s <= t}
                          ELSE stores  \* Normally read every selected row.
           IN pending = Keys(parents, StoreKey)  \* Schedule staff lookups.
        /\ staff = {} /\ shifts = {} /\ phase = "staff"  \* No lookups have run.
        /\ failed = FALSE /\ published = <<{}, {}, {}>>  \* Nothing is visible.
Follow == /\ phase = "staff"  \* Run one staff lookup in any order.
          /\ \E k \in pending :
               /\ pending' = pending \ {k}  \* Consume this predicate.
               /\ staff' = staff \cup {e \in DOMAIN StaffStore : Mode = "All" \/ StaffStore[e] = k}
          /\ UNCHANGED <<stores, shifts, phase, failed, published>>  \* No deletes yet.
Descend == /\ phase = "staff" /\ pending = {}  \* All matching staff are known.
           /\ phase' = "shifts"  \* Use the discovered rows, not store keys.
           /\ pending' = IF Mode = "Stop" THEN {} ELSE Keys(staff, StaffKey)
           /\ UNCHANGED <<stores, staff, shifts, failed, published>>  \* Still discovering.
FollowShift == /\ phase = "shifts"  \* Run one shift lookup.
               /\ \E k \in pending :
                    /\ pending' = pending \ {k}  \* Consume this predicate.
                    /\ shifts' = shifts \cup {h \in DOMAIN ShiftStaff : ShiftStaff[h] = k}
               /\ UNCHANGED <<stores, staff, phase, failed, published>>  \* No deletes yet.
Finish == /\ phase = "shifts" /\ pending = {} /\ phase' = "done"  \* Execute the plan.
          /\ failed' \in BOOLEAN  \* A late child operation can fail.
          /\ published' = IF ~failed' THEN <<stores, staff, shifts>>  \* Commit the whole plan.
                          ELSE IF Mode = "Partial" THEN <<stores, staff, {}>>  \* Leak earlier writes.
                          ELSE <<{}, {}, {}>>  \* Discard everything on error.
          /\ UNCHANGED <<stores, staff, shifts, pending>>  \* The plan stays fixed.
Done == phase = "done" /\ UNCHANGED vars  \* Stop only at the end.
Next == Follow \/ Descend \/ FollowShift \/ Finish \/ Done  \* One step of the statement.

\* Check ancestry directly in the snapshot, independently of keys queued or rows discovered.
HasStore(e) == \E s \in stores : StoreKey[s] # Null /\ StoreKey[s] = StaffStore[e]
HasEmployee(h) == \E e \in DOMAIN StaffKey :
                       HasStore(e) /\ StaffKey[e] # Null /\ StaffKey[e] = ShiftStaff[h]
\* Staff of every selected store are reached before descending.
INV_Every == phase # "staff" => \A e \in DOMAIN StaffStore : HasStore(e) => e \in staff
\* No lookup reaches unrelated staff, even on a zero-row delete.
INV_Only == \A e \in staff : HasStore(e)
\* All and only shifts with a path back to a selected store are reached.
INV_Descend == phase = "done" => shifts = {h \in DOMAIN ShiftStaff : HasEmployee(h)}
\* Until a successful commit, all three tables must remain intact.
INV_Atomic == IF phase = "done" /\ ~failed
              THEN published = <<stores, {e \in DOMAIN StaffStore : HasStore(e)},
                                 {h \in DOMAIN ShiftStaff : HasEmployee(h)}>>
              ELSE published = <<{}, {}, {}>>
=======================================================================
