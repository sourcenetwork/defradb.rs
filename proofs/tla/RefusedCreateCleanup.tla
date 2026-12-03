---- MODULE RefusedCreateCleanup ----
\* A creator reserves a document ID and a unique value. If Vera refuses,
\* the node releases both reservations and consumes the refusal together.
\* The creator may have staged relationship changes for the hidden document
\* that were never sent; they go with the refusal, also when an operator
\* removed the refused row before the cleanup ran. Registrations are not sent
\* one at a time: a second submission of the same create can land at Vera
\* while the first one's refusal is being recorded. The cleanup asks Vera
\* first, and a create Vera holds for its creator keeps its row.
\* Correspondence: ExternalDocumentAcp::note_failure in external/registration.rs,
\* ExternalDocumentAcp::refused_create_landed in external.rs and
\* DB::purge_refused_create, purge_refused_pass in access/refused_create.rs.
EXTENDS Naturals
\* Split omits the index delete. Replay and WrongOwner omit separate checks.
\* KeepOrphans leaves the unsent changes of a row that is already gone.
\* PurgeAccepted skips asking Vera whether the create landed after all.
CONSTANTS Split, Replay, WrongOwner, CleanupReplica, CleanupRestored, KeepOrphans, PurgeAccepted
\* The row and index name their owner, debt names the refused row, and
\* replaced remembers whether a second create claimed the document ID.
\* unsent says the refused create still has staged changes nobody sent, and
\* landed says Vera holds the create for its creator.
VARIABLES row, idx, debt, replaced, origin, unsent, landed
vars == <<row, idx, debt, replaced, origin, unsent, landed>>
\* Begin just after the first local gated create has committed.
Init == /\ row = 1 /\ idx = 1 /\ debt = 0 /\ replaced = FALSE
        /\ origin \in {"local", "replica", "restored"}
        \* The creator may already have staged a change for the document.
        /\ unsent \in BOOLEAN /\ landed = FALSE
\* Vera refuses the first create, and the node records its obligation.
Refuse == /\ row = 1 /\ debt = 0 /\ ~landed /\ debt' = 1
          /\ UNCHANGED <<row, idx, replaced, origin, unsent, landed>>
\* Another submission of the same create lands at Vera beside the refusal.
Land == /\ row = 1 /\ debt = 1 /\ origin = "local" /\ ~landed /\ landed' = TRUE
        /\ UNCHANGED <<row, idx, debt, replaced, origin, unsent>>
\* The cleanup finds Vera holding the create: the refusal is consumed and
\* the row, its unique value and its staged changes all stay.
Confirm == /\ debt = 1 /\ landed /\ debt' = 0
           /\ UNCHANGED <<row, idx, replaced, origin, unsent, landed>>
\* An operator removes the refused local row before the cleanup runs. The
\* refusal and the changes staged for the row are left behind.
Remove == /\ row = 1 /\ debt = 1 /\ origin = "local" /\ ~landed /\ row' = 0 /\ idx' = 0
          /\ UNCHANGED <<debt, replaced, origin, unsent, landed>>
\* A cleanup usually requires the stored refusal. Replay allows an old copy.
Purge == /\ (debt = 1 \/ (Replay /\ replaced))
         /\ (origin = "local" \/ (CleanupReplica /\ origin = "replica")
                                \/ (CleanupRestored /\ origin = "restored"))
         \* A create Vera holds is confirmed, never purged.
         /\ (~landed \/ PurgeAccepted)
         \* The stored short ID determines whether the current row goes.
         /\ LET remove == row = 1 \/ WrongOwner \/ Replay
            IN /\ row' = IF remove THEN 0 ELSE row
               \* When a row goes, its unique value must go with it.
               /\ idx' = IF remove /\ ~Split THEN 0 ELSE idx
         \* The staged changes go with the refused row, and also when that
         \* row is already gone; a replacement's row keeps what is staged.
         /\ unsent' = IF row = 1 \/ (row = 0 /\ ~KeepOrphans) THEN FALSE ELSE unsent
         \* The refusal is consumed, including when its row was replaced.
         /\ debt' = 0 /\ UNCHANGED <<replaced, origin, landed>>
\* A later create can claim both reservations once they are free.
Replace == /\ row = 0 /\ idx = 0
           /\ row' = 2 /\ idx' = 2 /\ replaced' = TRUE
           /\ UNCHANGED <<debt, origin, unsent, landed>>
\* An independent purge and recreate can leave an old refusal for the same
\* public ID, for instance when the new create uses another policy.
ReplaceBeforeCleanup == /\ row = 1 /\ debt = 1 /\ origin = "local" /\ ~landed
                        /\ row' = 2 /\ idx' = 2 /\ replaced' = TRUE
                        /\ UNCHANGED <<debt, origin, unsent, landed>>
\* A crash keeps precisely the committed state.
Crash == UNCHANGED vars
\* A provider, creator, operator, cleanup task, or crash can take the next step.
Next == Refuse \/ Land \/ Confirm \/ Remove \/ Purge \/ Replace \/ ReplaceBeforeCleanup \/ Crash
\* The durable row and the unique reservation always agree.
ReservationsAgree == row = idx
\* A later create always retains its reservations.
ReplacementSafe == replaced => row = 2
\* A refusal of a replica or restoration registration removes nothing.
UnownedRowIntact == origin # "local" => row = 1
\* Once the refusal is consumed and no row holds the ID, no staged change of
\* the refused create is left to be sent for a document that does not exist.
OrphansDropped == (debt = 0 /\ row = 0) => ~unsent
\* A create Vera holds for its creator keeps its row.
AcceptedRowIntact == landed => row # 0
\* A durable refusal is eventually processed when cleanup can keep running.
EventuallyReleased == (debt = 1 /\ origin = "local") ~> (debt = 0)
\* The cleanup task eventually runs when it remains enabled.
Spec == Init /\ [][Next]_vars /\ WF_vars(Purge) /\ WF_vars(Confirm)
====
