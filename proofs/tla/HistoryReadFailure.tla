------------------------- MODULE HistoryReadFailure -------------------------
\* A reader follows a document’s earlier commits to recover its fields.
\* A failed read or invalid block must never erase an older value, look like a missing block
\* or be mistaken for pruning. Only confirmed absence with index evidence means pruning.
\* Rust: crates/database/db/src/read/versioned.rs
\* `collect_blocks_to_genesis`, `collect_history`, `find_block`, `refuse_pruned`
\* A later rank update still needs the older city block. Failure to read it must not erase that field.
EXTENDS Naturals \* Replay a document with a city in an earlier commit and a later rank.
CONSTANT Mode \* Each red run changes one classification.
VARIABLES phase, path, lookup, indexed, result \* Record lookup path, index evidence and the returned result.
vars == <<phase,path,lookup,indexed,result>> \* Keep one replay request together.
Init == /\ phase="read" /\ path \in {"direct","related"} \* Check direct and relation-anchored reads.
        /\ lookup \in {"value","missing","io","decode"} /\ indexed \in BOOLEAN \* Try present data, genuine absence and both kinds of failure.
        /\ result="pending" \* No answer before the ancestor lookup.
Read == /\ phase="read" /\ phase'="replay" \* Read the ancestor before constructing the document.
        /\ result'=CASE Mode="Skip" /\ lookup="io" /\ path="direct" -> "missing" \* Skipping an interrupted direct read would erase the city.
                       [] Mode="Related" /\ lookup="io" /\ path="related" -> "missing" \* The same loss can occur through a relation.
                       [] Mode="Decode" /\ lookup="decode" -> "missing" \* Malformed block bytes are not missing bytes.
                       [] Mode="Reject" /\ lookup="missing" -> "io" \* A genuine absence is not a storage error.
                       [] OTHER -> lookup \* Keep the real lookup classification.
        /\ UNCHANGED <<path,lookup,indexed>> \* The request and original evidence are fixed.
Replay == /\ phase="replay" /\ phase'="done" \* Finish replay from the classified lookup.
          /\ result'=CASE result="value" -> "Oslo:3" \* A successful read contributes both fields.
                         [] result="missing" -> IF (indexed /\ Mode#"Forget") \/ Mode="Always" THEN "pruned" ELSE "rank:3" \* Only indexed absence proves that the block was pruned.
                         [] OTHER -> result \* Return the original error instead of a partial row.
          /\ UNCHANGED <<path,lookup,indexed>> \* Replay does not rewrite its evidence.
Next == Read \/ Replay \* Read once, then assemble or refuse the row.
\* The reader must distinguish missing data from interrupted or undecodable history.
INV_Read == phase="done" => result=CASE lookup="value" -> "Oslo:3" \* A present ancestor restores Oslo as well as rank three.
                                        [] lookup="missing" -> IF indexed THEN "pruned" ELSE "rank:3" \* An absent ancestor follows the appropriate index policy.
                                        [] OTHER -> lookup \* A failure is reported without losing its kind.
Spec == Init /\ [][Next]_vars \* Retain the final result.
================================================================================
