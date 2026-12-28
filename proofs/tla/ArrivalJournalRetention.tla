---- MODULE ArrivalJournalRetention ----
\* Ann and Bob can arrive, even twice. The first arrival gets a ticket.
\* A full truncate draws a line under the last ticket. Old tickets vanish
\* from both kinds of read at once, even if the cleaner stops halfway.
\* Ann can now arrive again. She must get a new ticket strictly past the
\* line, never two, and a slow cleaner must not take it away.
\* Rust: crates/database/db/src/collection/ops/truncate/all.rs
\* (truncate_documents, collect_doc_short_ids) and crates/database/db/src/
\* event/arrivals.rs (retire, drop_rows, record, doc_key, rows), with
\* slices from crates/database/db/src/event/update_retention.rs (drop_through).
\* One collection before the permission gate. A filtered truncate does not
\* change this journal. Regolith commits the new head with each append.
\* Returning names remember the generation of their newest ticket. A cut
\* may publish after another append, but can retire only its saved prefix.
EXTENDS Naturals, Sequences                                      \* Ticket numbers and lists.
CONSTANT Mode                                                   \* Pick one mistake, or none.
Docs == {"Ann", "Bob"}                                         \* Both names can come back.
MaxRows == 4                                                    \* Enough for two full rounds.
Idle == MaxRows + 1                                             \* Not a possible ticket.
Low(a, b) == IF a < b THEN a ELSE b                             \* Stop at the earlier end.
High(a, b) == IF a > b THEN a ELSE b                            \* Start at the later line.
Legacy(d) == <<"doc", d>>                                      \* Keys already on disk.
VARIABLES history, head, floor, rows, once, writer, snapshot, cleaning  \* One durable journal and the ongoing work.
FirstRetired(g, d) == \E p \in once : p[1] = Legacy(d) /\ p[2] <= g  \* The first ticket exists below the line.
\* The pointer written with the last returning append identifies its ticket.
LiveReturn(g, d) == {p \in once : p[1] # Legacy(d) /\ p[1][1] = "generation" /\ p[1][3] = d /\ p[2] > g}
Key(g, d) ==                                                    \* Which ticket can stop a duplicate?
  IF (~FirstRetired(g, d) /\ Mode # "NewFormat") \/ Mode = "OldKey"
  THEN Legacy(d)                                                \* Always use the original key for a first visit.
  ELSE IF Mode # "StaleCut" /\ LiveReturn(g, d) # {}
       THEN (CHOOSE p \in LiveReturn(g, d) : TRUE)[1]           \* A live ticket can predate publication.
       ELSE <<"generation", g, d>>                              \* Only a retired name needs a fresh key.
vars == <<history, head, floor, rows, once, writer, snapshot, cleaning>> \* Everything that can change.
Expected == {<<i, history[i]>> : i \in (floor + 1)..Len(history)} \* Independent ledger of tickets still owed.
Init ==                                                         \* Open either kind of store.
  /\ history \in {<<>>, <<"Ann">>}                             \* Empty or carrying a historical entry.
  /\ head = Len(history)                                        \* Last ticket ever given out.
  /\ floor = 0                                                  \* No truncate yet.
  /\ rows = Expected                                            \* A row holds a number and a name.
  /\ once = {<<Legacy(history[i]), i>> : i \in DOMAIN history}   \* Old once keys point to the old tickets.
  /\ writer = Idle                                              \* Nobody has read a generation yet.
  /\ snapshot = Idle                                            \* No truncate has collected its documents.
  /\ cleaning = {}                                              \* No old rows to clean up.

BeginWrite ==                                                   \* A writer chooses its key before commit.
  /\ writer = Idle                                              \* Other writes may still commit meanwhile.
  /\ writer' = floor                                            \* Remember the generation it read.
  /\ UNCHANGED <<history, head, floor, rows, once, snapshot, cleaning>> \* Nothing durable yet.

Commit(d, g, slow) ==                                           \* A fresh write or the writer finishing later.
  /\ Len(history) < MaxRows /\ head < MaxRows                    \* Bound this exploration only.
  \* A first arrival has no retired key to collide with. Already-seen names
  \* must retry across a cut; a concurrent claim of the same document also
  \* participates in the document transaction's identity checks.
  /\ g = floor \/ ~(\E p \in once : p[1] = Legacy(d)) \/ Mode = "StaleWriter"
  /\ history' = IF d \in {r[2] : r \in Expected} THEN history    \* Count one ticket per name since the line,
                  ELSE Append(history, d)                       \* without looking at the store's keys.
  /\ IF \E pair \in once : pair[1] = Key(g, d)                  \* Regolith checks the once key at commit.
     THEN UNCHANGED <<head, rows, once>>                        \* This key already took a ticket.
     ELSE /\ head' = head + 1                                   \* Give out the next number,
          /\ rows' = rows \cup {<<head', d>>}                   \* store its row,
          /\ once' = once \cup {<<Key(g, d), head'>>}           \* and record its key together.
  /\ writer' = IF slow THEN Idle ELSE writer                    \* Only the slow writer uses the saved read.
  /\ UNCHANGED <<floor, snapshot, cleaning>>                     \* The line did not move.

Collect ==                                                      \* A full truncate reads documents and head together.
  /\ snapshot = Idle /\ head > floor                            \* An empty generation needs no change.
  /\ snapshot' = head                                           \* Save exactly the cut this attempt saw.
  /\ UNCHANGED <<history, head, floor, rows, once, writer, cleaning>> \* No durable change until commit.

Retire ==                                                       \* Publish the line in the validated transaction.
  /\ snapshot # Idle                                            \* It took a snapshot.
  /\ snapshot <= head                                          \* Later appends survive the saved cut.
  /\ floor' = snapshot                                          \* Readers skip the entire prefix immediately.
  /\ head' = IF Mode = "Reset" THEN 0 ELSE head                 \* Keep numbering even after the last row goes.
  /\ cleaning' = cleaning \cup {snapshot}                       \* A cleaner owes only this prefix.
  /\ snapshot' = Idle                                           \* Another truncate can now start.
  /\ UNCHANGED <<history, rows, once, writer>>                   \* Existing keys are not deletable.

Retry ==                                                        \* Only an append can retry a stale generation.
  /\ writer # Idle /\ writer # floor                            \* Regolith rejects its validated floor read.
  /\ writer' = Idle                                             \* Forget the stale once key.
  /\ UNCHANGED <<history, head, floor, rows, once, snapshot, cleaning>>  \* Never restart the truncate.

Clean(cut) ==                                                   \* Cleaners may overlap or pause between slices.
  LET old == {r[1] : r \in rows} \cap (1..cut)                  \* Physical tickets owed by this cleaner.
  IN /\ IF old = {} \/ Mode = "NoTrim"                         \* Finish only when this prefix is empty.
        THEN /\ cleaning' = cleaning \ {cut}                    \* Retire the job, not newer jobs.
             /\ rows' = rows                                    \* There is no deletion left.
        ELSE LET first == CHOOSE i \in old : \A j \in old : i <= j \* Start at the oldest remaining ticket.
                 last == Low(first + 1, IF Mode = "Overshoot" THEN head ELSE cut) \* Drop up to two, capped at the saved cut.
             IN /\ rows' = {r \in rows : r[1] > last}            \* Remove only the prefix.
                /\ cleaning' = cleaning                         \* Check for more rows next time.
     /\ UNCHANGED <<history, head, floor, once, writer, snapshot>> \* Neither numbering nor keys change.

Next ==                                                         \* Explore every order of these events.
  \/ BeginWrite \/ Collect \/ Retire \/ Retry                    \* Start, publish or retry an attempt.
  \/ \E d \in Docs : Commit(d, floor, FALSE)                    \* A writer runs straight through.
  \/ \E d \in Docs : writer # Idle /\ Commit(d, writer, TRUE)   \* A writer finishes after a delay.
  \/ \E cut \in cleaning : Clean(cut)                           \* Any cleaner can run one slice.
Spec == Init /\ [][Next]_vars                                   \* A pause can last forever.

\* Every first arrival, even one with a repeated name, gets one fresh ticket.
INV_Head == head = Len(history)                                 \* Never rewind or count a duplicate.
\* A running cleaner may not take any ticket the reader is still owed.
INV_Kept == Expected \subseteq rows                             \* All current rows survive.
\* Once the cleaners finish, not one retired row remains on disk.
INV_Reclaimed == cleaning = {} => rows = Expected               \* Old once keys are not rows.
\* Looking up one name must agree with picking its tickets out of the live list.
INV_ByDoc == \A d \in Docs :                                    \* Check each requested name before sorting and paging.
  LET key == IF Mode = "OldLookup" THEN Legacy(d) ELSE Key(floor, d) \* Look up the current generation.
      hits == {p \in once : p[1] = key /\ floor < p[2] /\ p[2] <= head} \* Bound matches to the readable window.
  IN {<<p[2], d>> : p \in hits} = {r \in Expected : r[2] = d}    \* Include neither stale nor missing tickets.
\* An old cursor skips the removed prefix before spending any of its page limit.
INV_Page == \A after \in 0..head :                              \* Try every valid reader checkpoint.
  LET start == IF Mode = "NoFloor" THEN after ELSE High(after, floor) \* Skip retired numbers even during cleanup.
      stop == Low(head, (IF Mode = "CountOld" THEN after ELSE start) + 1) \* Read one ticket at a time.
      page == {r \in rows : start < r[1] /\ r[1] <= stop}       \* Read only that window.
      due == {r \in Expected : r[1] > after}                    \* Which tickets have not been delivered?
  IN IF due = {} THEN page = {} /\ stop = head                  \* An empty tail catches up to the head.
     ELSE \E r \in due : page = {r} /\ stop = r[1] /\ (\A s \in due : r[1] <= s[1]) \* Otherwise take the earliest due ticket.
====
