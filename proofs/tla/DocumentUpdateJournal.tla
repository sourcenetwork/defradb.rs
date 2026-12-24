---- MODULE DocumentUpdateJournal ----
\* A node stores blocks that update documents, a journal records the blocks
\* that changed a document, and a reader pages the journal inside one read
\* transaction. Documents can be deleted while this goes on.
\* What must never happen: a block that changed its document has no row, a
\* block has two rows, a block that changed nothing has a row, a page skips a
\* row, or a reader is handed a row of a document it may not read or of one
\* its page saw as deleted.
\* Who may read a document is what the policy's relationship log says. A
\* delete and a purge leave the log alone (DeletedHistory.tla), so the access
\* check alone still lets an allowed reader read a deleted document: hiding
\* deleted documents is the page's own job. A document whose create the
\* node's log does not hold yet is nobody's: no reader is handed its rows.
\* The access provider either reads in the page's transaction, or stands
\* outside it and answers from the state of the moment it is asked. A
\* provider bound to the page's transaction uses a snapshot binding with no
\* read validation: the page decides nothing its transaction writes, so a
\* delete or purge that commits elsewhere never fails that transaction. A page
\* whose provider stands outside looks again before it returns and drops
\* every document deleted by then, so a delete during that page hides the row
\* (INV_OutsideConfirmed); that look no longer guards secrecy, since no
\* provider reads an unknown document as public any more.
\* The arrival journal's page passes its rows through the same gate: an
\* arrival row is the row of a document's first block, so what this model
\* promises about which rows a reader is handed holds for it too.
\* Not modeled: the reader's errors for a cursor beyond the head and for a
\* missing row; a page here always finds every row it scans.
\* Rust owners: crates/database/db/src/event/updates.rs (record, read, rows),
\* crates/database/db/src/event/arrivals.rs (read),
\* crates/database/db/src/event/gate.rs (Gate::decide, Gate::confirm),
\* crates/database/db/src/txn/mod.rs (DbTxn::later),
\* crates/database/db/src/write/update.rs (write_blocks),
\* crates/database/db/src/merge/merge_handler/composite_persist.rs (persist_merged_document_unjudged)
\* and crates/engine/query/src/runner/arrivals.rs (execute_arrivals_query).
EXTENDS Naturals, FiniteSets, Sequences

\* Docs are the documents of one collection and Blocks the block identities;
\* Allowed holds the documents the reader may read; Unknown holds the
\* documents whose create the node's log does not hold, which nobody may read;
\* Limit is the most rows one page scans; Provider says where the access
\* provider reads; Mode picks the bug a RED plants.
CONSTANTS Docs, Blocks, Allowed, Unknown, Limit, Provider, Mode
\* The reader's documents are documents of the collection.
ASSUME /\ Allowed \subseteq Docs
\* An unknown document is a document of the collection the reader may not read.
       /\ Unknown \subseteq Docs \ Allowed
\* A page scans at least one row.
       /\ Limit \in Nat \ {0}
\* "bound" reads in the page's transaction; "outside" reads live state.
       /\ Provider \in {"bound", "outside"}
\* "safe" is the design; every other mode breaks exactly one guard.
       /\ Mode \in {"safe", "duplicate", "detached", "superseded",
                    "unauthorized", "unknown", "deleted", "stale", "skip"}

\* An update is one block of one document.
Updates == Docs \X Blocks
\* The document an update belongs to.
Doc(u) == u[1]
\* The smaller of two numbers.
Min(x, y) == IF x < y THEN x ELSE y

\* stored holds every block the node keeps; changed holds the ones that
\* changed their document; log is the journal in commit order; deleted holds
\* the deleted documents; retried bounds replay to once per block.
\* seen is what the reader was handed; hidden is what a page passed over
\* because its document was deleted; leaked is what a page handed over
\* although its own snapshot held the document as deleted; late is what a
\* page whose provider stands outside handed over although its document was
\* deleted when the page returned; cursor is the reader's checkpoint.
\* open says a page's transaction is running; upto is the last row it
\* scanned; snapshot is the set of documents deleted when it began; asked
\* says the provider has answered; admitted is what it let through.
VARIABLES stored, changed, log, deleted, retried,
          seen, hidden, leaked, late, cursor, open, upto, snapshot, asked, admitted
\* The writer's half of the state.
writer == <<stored, changed, log, deleted, retried>>
\* What earlier pages left behind.
past == <<seen, hidden, leaked, late, cursor>>
\* The page being read.
page == <<open, upto, snapshot, asked, admitted>>
\* Every variable.
vars == <<stored, changed, log, deleted, retried,
          seen, hidden, leaked, late, cursor, open, upto, snapshot, asked, admitted>>

\* Rows is the set of updates in the journal sequence.
Rows == {log[i] : i \in 1..Len(log)}

\* A new node has stored nothing, deleted nothing, and read nothing.
Init == /\ stored = {}
        /\ changed = {}
        /\ log = <<>>
        /\ deleted = {}
        /\ retried = {}
        /\ seen = {}
        /\ hidden = {}
        /\ leaked = {}
        /\ late = {}
        /\ cursor = 0
        /\ open = FALSE
        /\ upto = 0
        /\ snapshot = {}
        /\ asked = FALSE
        /\ admitted = {}

\* A local write, or a merged block that changes its document, commits the
\* block and its journal row together. A deleted document takes no update.
Commit(u) ==
  /\ u \in Updates \ stored
  /\ Doc(u) \notin deleted
  /\ stored' = stored \cup {u}
  /\ changed' = changed \cup {u}
  /\ log' = IF Mode = "detached" THEN log ELSE Append(log, u)
  /\ UNCHANGED <<deleted, retried>>
  /\ UNCHANGED <<past, page>>

\* A merged block whose every field loses to the stored value is kept, but
\* the document stays as it was, so the block gets no row. The broken variant
\* journals it anyway.
Supersede(u) ==
  /\ u \in Updates \ stored
  /\ Doc(u) \notin deleted
  /\ stored' = stored \cup {u}
  /\ log' = IF Mode = "superseded" THEN Append(log, u) ELSE log
  /\ UNCHANGED <<changed, deleted, retried>>
  /\ UNCHANGED <<past, page>>

\* Re-delivery of a journaled block is a no-op; the broken variant appends it.
Retry(u) ==
  /\ u \in changed \ retried
  /\ retried' = retried \cup {u}
  /\ log' = IF Mode = "duplicate" THEN Append(log, u) ELSE log
  /\ UNCHANGED <<stored, changed, deleted>>
  /\ UNCHANGED <<past, page>>

\* A document is deleted or purged on this node. Either leaves the policy's
\* log, and so who may read the document, as it was.
Delete(d) ==
  /\ d \in Docs \ deleted
  /\ deleted' = deleted \cup {d}
  /\ UNCHANGED <<stored, changed, log, retried>>
  /\ UNCHANGED <<past, page>>

\* A page begins: one transaction scans up to n rows after the checkpoint in
\* one pass, and sees which documents are deleted at that moment.
Scan(n) ==
  /\ ~open
  /\ cursor < Len(log)
  /\ open' = TRUE
  /\ upto' = Min(cursor + n, Len(log))
  /\ snapshot' = deleted
  /\ UNCHANGED <<asked, admitted>>
  /\ UNCHANGED past
  /\ UNCHANGED writer

\* The rows the open page scanned.
Scanned == {log[i] : i \in (cursor + 1)..upto}

\* Whether the page's own snapshot holds the update's document as deleted.
Gone(u) == Doc(u) \in snapshot

\* Whether a scanned row gets through. The page asks only for documents alive
\* in its own snapshot, and the provider lets through what the reader may
\* read; a deleted document keeps its access, and an unknown one is nobody's.
\* "unauthorized" checks nothing. "unknown" reads a document whose create the
\* log does not hold as public, as the node did before. "deleted" leaves
\* hiding deleted documents to the provider, which lets them through.
Admit(u) ==
  CASE Mode = "unauthorized" -> TRUE
    [] Mode = "unknown" -> ~Gone(u) /\ (Doc(u) \in Allowed \/ Doc(u) \in Unknown)
    [] Mode = "deleted" -> Doc(u) \in Allowed
    [] OTHER -> ~Gone(u) /\ Doc(u) \in Allowed

\* The provider answers for the rows the page scanned.
Ask ==
  /\ open
  /\ ~asked
  /\ asked' = TRUE
  /\ admitted' = {u \in Scanned : Admit(u)}
  /\ UNCHANGED <<open, upto, snapshot>>
  /\ UNCHANGED past
  /\ UNCHANGED writer

\* What the page returns. After a provider outside the transaction has
\* answered, the page looks again and drops every document deleted by then.
\* "stale" skips that second look.
Returned ==
  IF Provider = "outside" /\ Mode # "stale"
    THEN {u \in admitted : Doc(u) \notin deleted}
    ELSE admitted

\* The page ends: it returns its rows, remembers the rows it hid for a
\* deleted document, and moves the checkpoint to the last row scanned.
\* The broken variant moves the checkpoint one row further than it scanned.
Decide ==
  /\ open
  /\ asked
  /\ seen' = seen \cup Returned
  /\ hidden' = hidden \cup {u \in Scanned : Gone(u) \/ (Provider = "outside" /\ Doc(u) \in deleted)}
  /\ leaked' = leaked \cup {u \in Returned : Gone(u)}
  /\ late' = late \cup {u \in Returned : Provider = "outside" /\ Doc(u) \in deleted}
  /\ cursor' = IF Mode = "skip" /\ upto < Len(log) THEN upto + 1 ELSE upto
  /\ open' = FALSE
  /\ upto' = cursor'
  /\ snapshot' = {}
  /\ asked' = FALSE
  /\ admitted' = {}
  /\ UNCHANGED writer

\* Each step stores a block, replays one, deletes a document, or runs one
\* part of a page.
Next ==
  \/ \E u \in Updates : Commit(u) \/ Supersede(u) \/ Retry(u)
  \/ \E d \in Docs : Delete(d)
  \/ \E n \in 1..Limit : Scan(n)
  \/ Ask
  \/ Decide
\* The system starts in Init and then only takes those steps.
Spec == Init /\ [][Next]_vars

\* Every block that changed its document is in the journal.
INV_Atomic == changed \subseteq Rows
\* The journal never holds the same block twice.
INV_Once == Len(log) = Cardinality(Rows)
\* The journal holds no block that left its document unchanged.
INV_OnlyChanges == Rows \subseteq changed
\* No row of a document the reader may not read is returned.
INV_Authorized == \A u \in seen : Doc(u) \in Allowed
\* No page returns a row of a document its own snapshot held as deleted,
\* whoever is reading.
INV_DeletedHidden == leaked = {}
\* A page whose provider stands outside its transaction returns no row of a
\* document deleted before the page returned.
INV_OutsideConfirmed == late = {}
\* A checkpoint never passes the end of the journal.
INV_CursorBound == cursor <= Len(log) /\ upto <= Len(log)
\* Every readable row behind the checkpoint was returned on an earlier page,
\* unless its document was deleted when that page read it.
INV_NoSkippedVisible ==
  \A i \in 1..cursor : Doc(log[i]) \in Allowed => log[i] \in seen \cup hidden
====
