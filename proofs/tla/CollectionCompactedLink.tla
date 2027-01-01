---- MODULE CollectionCompactedLink ----
\* A collection block links a document composite that compaction removed from
\* the blockstore. The link is judged only when an installed history checkpoint
\* covers that document under this collection version; the non-batch head
\* write rechecks that coverage in its own transaction so coverage retired
\* after judgment cannot record the block. A checkpoint for another collection
\* never covers the link. The batch path reads coverage in its own transaction,
\* so it needs no separate recheck.
\* Rust: merge/merge_handler/collection.rs judge_linked_priorities_in,
\* checkpoint_covers_link, process_collection_delta_body.
CONSTANT Mode
\* Mode plants one guard bug: "Foreign" accepts another collection's
\* checkpoint; "Unchecked" writes the head without rechecking coverage.
VARIABLES phase, own, foreign, head, discharged
vars == <<phase, own, foreign, head, discharged>>

\* A compacted link may or may not have its own or a foreign checkpoint.
Init == /\ phase = "judge"
        /\ own \in BOOLEAN
        /\ foreign \in BOOLEAN
        /\ head = FALSE
        /\ discharged = FALSE

\* Judgement: a covered missing link continues to the head write; an uncovered
\* one stays unjudged, so the root retryably skips without a head.
Judge == /\ phase = "judge"
         /\ LET covered == own \/ (Mode = "Foreign" /\ foreign)
            IN /\ phase' = IF covered THEN "judged" ELSE "uncovered"
               /\ UNCHANGED <<own, foreign, head, discharged>>

\* Coverage may be retired between judgment and the non-batch head write.
LoseCoverage == /\ phase = "judged"
                /\ own
                /\ own' = FALSE
                /\ UNCHANGED <<phase, foreign, head, discharged>>

\* The head write succeeds only after rechecking that coverage still holds.
WriteHead == /\ phase = "judged"
             /\ own \/ (Mode = "Foreign" /\ foreign) \/ Mode = "Unchecked"
             /\ phase' = "recorded"
             /\ head' = TRUE
             /\ discharged' = TRUE
             /\ UNCHANGED <<own, foreign>>

\* A lost coverage check returns a retryable skip: no head, no discharge.
SkipLost == /\ phase = "judged"
            /\ ~own
            /\ phase' = "lost"
            /\ UNCHANGED <<own, foreign, head, discharged>>

Next == Judge \/ LoseCoverage \/ WriteHead \/ SkipLost
Spec == Init /\ [][Next]_vars /\ WF_vars(WriteHead) /\ WF_vars(SkipLost)

\* A recorded head always rests on checkpoint coverage of its own collection.
INV_NoUncoveredHead == head => own
\* Only a recorded head discharges the collection block.
INV_DischargedOnlyWithHead == discharged => head
\* An uncovered link never installs a head.
INV_UncoveredNoHead == phase \in {"uncovered", "lost"} => ~head /\ ~discharged
\* A judged link reaches a head write or a lost-coverage skip.
LIVE_JudgedSettles == phase = "judged" ~> (head \/ phase = "lost")
=============================================================================
