------------------------- MODULE StoreCompactionFilter -------------------------
\* An embedder chooses store options and a reader holds a snapshot during compaction.
\* A caller filter must never be installed, even during recovery or a read-only open.
\* Refusal must leave the path alone. A supported open must preserve the key limit, visible values
\* and range deletions, both in the current store and in the earlier snapshot.
\* Rust: crates/engine/storage/src/backends/regolith/config.rs validate_open
\* Rust: crates/engine/storage/src/backends/regolith/store.rs open_with_options
\* Rust: crates/engine/storage/src/backends/regolith/transaction.rs open_read_only
\* An embedder chooses a key limit and may supply a filter. A filter must
\* be refused before touching the store, even when recovery would be needed.
\* A valid open retains both the limit and the values visible to a reader.
EXTENDS Naturals                                         \* A small size stands for user tuning.
CONSTANT Mode                                            \* Change one decision per red run.
VARIABLES phase, path, hook, limit, accepted, touched, applied, row, snapshot, removed \* Observable results.
vars == <<phase,path,hook,limit,accepted,touched,applied,row,snapshot,removed>> \* One open and compaction.
Init == /\ phase="validate" /\ path \in {"Memory","Disk","ReadOnly","Recover"} \* Four entry paths.
        /\ hook \in BOOLEAN /\ limit \in {1,2}          \* Exercise clean and unsupported options.
        /\ accepted=FALSE /\ touched=FALSE /\ applied=0 \* No engine work yet.
        /\ row=TRUE /\ snapshot=TRUE /\ removed=TRUE    \* A value is visible, another was deleted.
Validate == /\ phase="validate" /\ phase'="open"       \* Decide before creating or renaming anything.
            /\ accepted'=((~hook \/ Mode=path) /\ Mode#"Reject") \* Only an open with no filter is supported.
            /\ touched'=(hook /\ Mode="Late")           \* A late refusal leaves a path behind.
            /\ UNCHANGED <<path,hook,limit,applied,row,snapshot,removed>> \* Validation changes no data.
Open == /\ phase="open" /\ phase'="compact"            \* Apply accepted settings only.
        /\ touched'=(touched \/ accepted)                \* A refusal must not start the engine.
        /\ applied'=IF ~accepted THEN 0 ELSE IF Mode="Default" THEN 1 ELSE limit \* Keep tuning.
        /\ UNCHANGED <<path,hook,limit,accepted,row,snapshot,removed>> \* Open keeps prior values.
Compact == /\ phase="compact" /\ phase'="done"         \* Only writable stores run compaction.
           /\ LET run == accepted /\ path#"ReadOnly" IN \* A read-only handle cannot rewrite rows.
              /\ row' = ~(run /\ (hook \/ Mode="Drop"))  \* A visible value stays visible.
              /\ snapshot' = ~(run /\ (hook \/ Mode="Snapshot")) \* A prior snapshot retains that value.
              /\ removed' = ~(run /\ Mode="Range")        \* A range deletion still hides its keys.
           /\ UNCHANGED <<path,hook,limit,accepted,touched,applied>> \* Configuration is stable.
Next == Validate \/ Open \/ Compact                       \* Check the options, then the stored values.
\* No caller filter can touch a store. Clean opens preserve key limits and visibility.
INV_Open == phase="done" => /\ accepted = ~hook /\ touched=accepted \* Refusal happens before all effects.
                            /\ applied=(IF accepted THEN limit ELSE 0) \* Never reset valid tuning.
                            /\ row /\ snapshot /\ removed \* Neither removal nor resurrection is allowed.
Spec == Init /\ [][Next]_vars                            \* Stop with the result visible.
================================================================================
