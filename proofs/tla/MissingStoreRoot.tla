------------------------- MODULE MissingStoreRoot -------------------------
\* A node restarts between moving its original store aside and installing a copy.
\* It must recover the original, or stop and preserve a lone copy, never hide either behind a new store.
\* Rust: crates/entry-points/defra-node/src/node_builder.rs
\* `open_store`
\* Rust: crates/engine/storage/src/backends/regolith/store.rs
\* `open_with_options`
\* Rust: crates/engine/storage/src/backends/regolith/rewrite/protocol.rs
\* `recover`
EXTENDS Naturals                                               \* original and copy are different directories
CONSTANT Mode                                                   \* one recovery error at a time
VARIABLES phase, hadOld, hadCopy, old, copy, root, refused  \* Remember both initial names and the current state on disk.
vars == <<phase,hadOld,hadCopy,old,copy,root,refused>>  \* A step tracks all seven facts together.
Init == /\ phase="node" /\ hadOld \in BOOLEAN /\ hadCopy \in BOOLEAN  \* Try each combination of surviving directories.
        /\ old=hadOld /\ copy=hadCopy /\ root="absent" /\ refused=FALSE  \* The requested root is missing and the node has not yet answered.
Node == /\ phase="node" /\ phase'="recover"  \* Startup hands the still-missing root to recovery.
        /\ root'=(IF Mode="Create" THEN "empty" ELSE root)    \* creating parents must not create the leaf
        /\ UNCHANGED <<hadOld,hadCopy,old,copy,refused>>  \* Neither side directory is touched on the way in.
Restore == old /\ root="absent" /\ Mode#"Skip"  \* Only the moved original can be restored.
Recover == /\ phase="recover" /\ phase'="cleanup"  \* Recovery makes its decision before cleanup.
           /\ root'=(IF Restore THEN "original" ELSE IF copy /\ Mode="Trust" THEN "unverified" ELSE root)  \* Move back the original; trusting a partial copy would lose data.
           /\ old'=(old /\ ~Restore)                            \* rename, not deletion
           /\ UNCHANGED <<hadOld,hadCopy,copy,refused>>  \* Keep the copy until the original is safe.
Cleanup == /\ phase="cleanup" /\ phase'="done"  \* Finish by opening the store or refusing to proceed.
           /\ refused'=(root="absent" /\ (copy \/ Mode="Fresh"))  \* A copy alone cannot establish that the store is complete.
           /\ copy'=(copy /\ (IF refused' THEN Mode#"Discard" ELSE Mode="Keep"))  \* Keep the lone copy on refusal; clean it up after recovery.
           /\ root'=(IF root="absent" /\ ~refused' THEN "empty" ELSE root)  \* Create an empty store only if nothing survived.
           /\ UNCHANGED <<hadOld,hadCopy,old>>  \* Do not change the record of what survived the crash.
Next == Node \/ Recover \/ Cleanup  \* Follow startup, recovery and cleanup in order.
\* Startup must preserve the original or the only remaining copy and refuse only the unsafe case.
INV_Recovery == /\ (phase="recover" => root="absent")          \* never mask the interrupted rename
                /\ (phase="done" =>  \* Check the state returned to the caller.
                    /\ refused=(~hadOld /\ hadCopy)  \* Refuse precisely when only the copy survived.
                    /\ copy=refused /\ ~old  \* A restored original has moved home. Only a refused copy remains.
                    /\ root=(IF hadOld THEN "original" ELSE IF hadCopy THEN "absent" ELSE "empty"))  \* The original wins; no evidence permits a fresh store.
Spec == Init /\ [][Next]_vars  \* Start at the missing root and allow a finished node to rest.
================================================================================
