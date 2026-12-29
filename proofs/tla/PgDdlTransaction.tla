---------------------- MODULE PgDdlTransaction ----------------------
\* The story. A Postgres client declares references between tables with DDL
\* statements. The server keeps what was declared in one shared record that
\* every session reads, and a later DELETE follows the references in it. Keys
\* and indexes are not in it: they are in the table's collection definition,
\* which is part of the transaction. Inside BEGIN ... COMMIT a declaration
\* must stay private to its block, because the block can still be rolled back.
\* So each statement in a block writes to a private list that lives with the
\* session's transaction (the staged set). BEGIN also registers, on the
\* transaction, the hook that will publish that list; because it is registered
\* before any statement can register a hook of its own, it is the first hook the
\* commit runs once it is durable. COMMIT hands the list to that hook and asks
\* the database to commit. If the transaction ends without committing (the
\* database refuses, say), a callback registered on the transaction takes the
\* hand-over back. The transaction, not the caller, owns the hand-over: if the
\* caller goes away after COMMIT was submitted (its future is dropped), the
\* commit still lands or fails by itself, and a commit that lands still
\* publishes. If it commits, the hooks run in the order they were registered: the first
\* publishes the whole list to the shared record in one step; the hooks after it
\* (a statement's own, which can take a long time) come next. ROLLBACK, ABORT, a
\* COMMIT of a block that already failed and a COMMIT the database refuses all
\* throw the list away. A session that ends or whose login expires with a block
\* open just stops: its private list stays in the dead connection, where nothing
\* can read it, and nothing is published. Outside a block a statement publishes
\* by a hook of its own commit, so its declaration is public once it is made.
\* What must never happen: a rolled-back declaration still in the shared record;
\* another session seeing a declaration before its block commits; a block that
\* cannot see its own declarations; a commit that shows only some of its
\* declarations; a committed block whose declarations are missing while a slow
\* hook runs (the committed rows would be readable without them); a refused
\* commit's hand-over left behind; leftovers of one block surfacing in the next.
\* Rust: crates/database/pg-compat/src/handler/references.rs stage_references,
\* staged_ddl, publication, withdrawal, hand_over, take_back, publish_on_commit, publication_of,
\* ddl_view; crates/database/pg-compat/src/handler/execute.rs execute_sql;
\* crates/database/pg-compat/src/handler/mod.rs handle_begin_single,
\* handle_commit_single, handle_discard_single, abandon_open_txn;
\* crates/engine/query/src/executor.rs on_commit_in_txn, on_abort_in_txn;
\* that the abort callback runs on every end but a commit is TxnAbortCallbacks.tla.
EXTENDS Naturals, Sequences, FiniteSets  \* Counting blocks, ordering hooks and holding sets of declarations.
CONSTANT Mode  \* Green follows the handler; each other value plants one bug.
VARIABLES published, staged, handed, txn, fate, txns, block, hooks, caller  \* The shared record, the private list and the progress.
vars == <<published, staged, handed, txn, fate, txns, block, hooks, caller>>  \* Every step names all of them.

Items == {1, 2, 3}  \* Three declarations the client may make, each at most once.
Fates == {"New", "Txn", "Committed", "Dropped", "Auto"}  \* Where each declaration stands, kept only to state what must hold.
\* The commit hooks of a committing block, in the order they run. "Publish" is
\* the hook BEGIN registered; "Statement" stands for the hooks the block's own
\* statements registered (they can take as long as they like). Green registers
\* Publish first. The LateHook bug registers it at COMMIT, after the statements'.
HookOrder == IF Mode = "LateHook" THEN <<"Statement", "Publish">> ELSE <<"Publish", "Statement">>

\* published: the declarations every session can see.
\* staged: the declarations the open block has made and no one else can see.
\* handed: the declarations COMMIT has given to the publish hook; it is empty
\*      unless a commit is under way.
\* txn: Idle (no block), Open (a block runs), Failed (a statement in it failed),
\*      Handed (COMMIT gave the list to the hook; the database has not answered),
\*      Committing (the commit is durable and its hooks are running), or
\*      Closed (the session ended; the connection and its list are gone).
\* fate: the history of each declaration: New (not made yet), Txn (made inside a
\*      block that is still open), Committed (its block committed), Dropped (its
\*      block ended without a commit), Auto (made outside any block).
\* txns: how many blocks have started, to keep the model finite.
\* block: the declarations of the most recent commit, kept only to say whether another
\*      session ever sees part of them (it must see all or none).
\* hooks: the commit hooks that have not run yet, in order.
\* caller: Live while the session's COMMIT statement is still waiting for its
\*      commit, or no commit is under way; Gone once that statement was dropped
\*      (the client left) while its commit was under way. The commit goes on.
TypeOK == /\ published \subseteq Items  \* The shared record only holds declarations.
          /\ staged \subseteq Items  \* So does the private list.
          /\ handed \subseteq Items  \* So does a hand-over.
          /\ block \subseteq Items  \* So does the remembered commit.
          /\ txn \in {"Idle", "Open", "Failed", "Handed", "Committing", "Closed"}  \* The six states of a session.
          /\ fate \in [Items -> Fates]  \* Every declaration has a history.
          /\ txns \in 0..2  \* At most two blocks run in one session.
          /\ caller \in {"Live", "Gone"}  \* The caller is there or it is not.
          /\ hooks \in {<<>>, <<"Publish">>, <<"Statement">>, <<"Publish", "Statement">>, <<"Statement", "Publish">>}  \* Which hooks remain.

Init == /\ published = {} /\ staged = {} /\ handed = {} /\ block = {}  \* Nothing is declared yet.
        /\ txn = "Idle"  \* No block has started.
        /\ fate = [i \in Items |-> "New"]  \* No declaration has been made.
        /\ txns = 0  \* No block has run.
        /\ hooks = <<>>  \* No commit is under way.
        /\ caller = "Live"  \* The session is there.

\* What the session's own statements see: with a block open, the shared record
\* plus the block's own list; otherwise just the shared record. The HideOwn bug
\* shows a block only the shared record.
View == IF txn = "Open" /\ Mode # "HideOwn" THEN published \cup staged ELSE published

\* Every declaration of the block that has not ended yet becomes Dropped.
DropFates == [i \in Items |-> IF fate[i] = "Txn" THEN "Dropped" ELSE fate[i]]
\* Every declaration of the block that has not ended yet becomes Committed.
CommitFates == [i \in Items |-> IF fate[i] = "Txn" THEN "Committed" ELSE fate[i]]

\* BEGIN starts a block (at most twice, to keep the model small) and registers
\* the publish hook on its transaction.
Begin == /\ txn = "Idle" /\ caller = "Live" /\ txns < 2  \* A block can only start when none runs.
         /\ txn' = "Open" /\ txns' = txns + 1  \* It is open and counted.
         /\ block' = {}  \* No commit of this block has happened yet.
         /\ UNCHANGED <<published, staged, handed, fate, hooks, caller>>  \* Starting declares nothing.

\* A DDL statement succeeds and declares item i. Inside a block it goes to the
\* private list; outside a block it is published at once. The Global bug (the
\* defect this model exists for) publishes even inside a block. The LazyAuto bug
\* stages an autocommit statement and never publishes it.
Declare(i) == /\ fate[i] = "New" /\ caller = "Live"  \* Each declaration is made once.
              /\ \/ /\ txn = "Open"  \* In a block:
                    /\ fate' = [fate EXCEPT ![i] = "Txn"]  \* It belongs to the block.
                    /\ published' = IF Mode = "Global" THEN published \cup {i} ELSE published  \* Only the bug publishes it now.
                    /\ staged' = IF Mode = "Global" THEN staged ELSE staged \cup {i}  \* Normally it waits in the private list.
                    /\ UNCHANGED <<txn, txns, handed, block, hooks, caller>>  \* The block goes on.
                 \/ /\ txn = "Idle"  \* Outside a block:
                    /\ fate' = [fate EXCEPT ![i] = "Auto"]  \* It is its own transaction.
                    /\ published' = IF Mode = "LazyAuto" THEN published ELSE published \cup {i}  \* Published at once.
                    /\ staged' = IF Mode = "LazyAuto" THEN staged \cup {i} ELSE staged  \* Only the bug parks it.
                    /\ UNCHANGED <<txn, txns, handed, block, hooks, caller>>  \* No block exists to change.

\* A statement in the block fails. The client must end the block; a COMMIT will
\* behave as a ROLLBACK.
Fail == /\ txn = "Open"  \* Only a live block can fail.
        /\ txn' = "Failed"  \* PostgreSQL's aborted-transaction state.
        /\ UNCHANGED <<published, staged, handed, fate, txns, block, hooks, caller>>  \* The failed statement declared nothing.

\* COMMIT of a healthy block starts: the private list is handed to the publish
\* hook, and the database is asked to commit. The EarlyConflict bug publishes the
\* list here, before it knows whether the database will accept the commit.
HandOver == /\ txn = "Open"  \* A healthy block commits.
            /\ handed' = staged  \* The hook can now find the list.
            /\ staged' = {}  \* The private list is handed over.
            /\ block' = staged  \* Remember which declarations belong to this commit.
            /\ published' = IF Mode = "EarlyConflict" THEN published \cup staged ELSE published  \* Only the bug publishes before the answer.
            /\ txn' = "Handed"  \* The database has not answered.
            /\ UNCHANGED <<fate, txns, hooks, caller>>  \* Nothing else moves.

\* The database accepts the commit: it is durable, and its hooks are queued to
\* run in registration order.
Durable == /\ txn = "Handed"  \* The database answered yes.
           /\ txn' = "Committing"  \* The hooks run next.
           /\ fate' = CommitFates  \* The block's declarations are committed.
           /\ hooks' = HookOrder  \* The hooks in the order they were registered.
           /\ UNCHANGED <<published, staged, handed, txns, block, caller>>  \* Nothing is published yet.

\* The database runs one hook. The publish hook publishes the whole hand-over in
\* one swap; the Piecemeal bug publishes one declaration per run, so another
\* session sees some of a committed block and not the rest. The DropCommit bug
\* forgets to publish. A statement's hook changes nothing the model tracks, but
\* it may take as long as it likes, and every session can read meanwhile.
RunHook == /\ txn = "Committing" /\ hooks # <<>>  \* A hook is waiting.
           /\ LET hook == Head(hooks)
                  more == hook = "Publish" /\ Mode = "Piecemeal" /\ Cardinality(handed) > 1  \* Piecemeal needs another run.
                  rest == IF more THEN hooks ELSE Tail(hooks)  \* The hooks still to run.
              IN /\ \/ /\ hook = "Statement"  \* A statement's hook.
                       /\ UNCHANGED <<published, handed>>  \* It publishes nothing.
                    \/ /\ hook = "Publish" /\ Mode # "Piecemeal"  \* The normal publish.
                       /\ published' = IF Mode = "DropCommit" THEN published ELSE published \cup handed  \* One swap publishes every declaration.
                       /\ handed' = {}  \* The hand-over is spent.
                    \/ /\ hook = "Publish" /\ Mode = "Piecemeal" /\ handed = {}  \* Nothing left to publish.
                       /\ UNCHANGED <<published, handed>>  \* Just finish.
                    \/ /\ hook = "Publish" /\ Mode = "Piecemeal" /\ handed # {}  \* The bug publishes one at a time.
                       /\ \E i \in handed: /\ published' = published \cup {i}  \* Publish just one of them.
                                           /\ handed' = handed \ {i}  \* It is no longer waiting.
                 /\ hooks' = rest  \* The hook that ran is gone.
                 /\ txn' = IF rest = <<>> THEN "Idle" ELSE "Committing"  \* The last hook ends the commit.
           /\ UNCHANGED <<staged, fate, txns, block, caller>>  \* Nothing else moves.

\* The database refuses the commit (a conflict): the block's work is rejected,
\* so its declarations are dropped and the callback registered on the
\* transaction takes the hand-over back. The KeepHanded bug leaves the
\* hand-over where the next commit's hook would find it.
Conflict == /\ txn = "Handed"  \* The database answered no.
            /\ handed' = IF Mode = "KeepHanded" THEN handed ELSE {}  \* Normally the hand-over is taken back.
            /\ fate' = DropFates  \* The block's declarations are dropped.
            /\ txn' = "Idle"  \* The block is over.
            /\ UNCHANGED <<published, staged, txns, block, hooks, caller>>  \* Nothing else changes.

\* The caller's COMMIT statement is dropped (the client left) while its commit
\* is under way, after the commit was submitted. The commit does not care: it
\* lands or is refused as the database decides, and the hand-over belongs to
\* the transaction. The CancelTakesBack bug ties the hand-over to the caller, so
\* dropping the caller takes it back, and a commit that then lands publishes
\* nothing.
Cancel == /\ txn \in {"Handed", "Committing"}  \* The commit is under way.
          /\ caller = "Live"  \* The caller is still waiting.
          /\ caller' = "Gone"  \* It stops waiting.
          /\ handed' = IF Mode = "CancelTakesBack" /\ txn = "Handed" THEN {} ELSE handed  \* Only the bug takes the hand-over back.
          /\ UNCHANGED <<published, staged, txn, fate, txns, block, hooks>>  \* The commit itself goes on.

\* ROLLBACK or ABORT of a block (open or failed): the private list is thrown
\* away. The LeakRollback bug publishes it instead; the KeepStaged bug forgets to
\* empty it, so the leftovers join the next block.
Rollback == /\ txn \in {"Open", "Failed"}  \* A block is running or aborted.
            /\ published' = IF Mode = "LeakRollback" THEN published \cup staged ELSE published  \* Only the bug publishes.
            /\ staged' = IF Mode = "KeepStaged" THEN staged ELSE {}  \* Normally nothing stays.
            /\ fate' = DropFates  \* The block's declarations are dropped.
            /\ txn' = "Idle"  \* The block is over.
            /\ UNCHANGED <<handed, txns, block, hooks, caller>>  \* Nothing else changes.

\* COMMIT of a block that already failed. PostgreSQL turns it into a ROLLBACK.
\* The FailedCommit bug commits it as if it were healthy.
FailedCommit == /\ txn = "Failed"  \* The block is in the aborted state.
                /\ published' = IF Mode = "FailedCommit" THEN published \cup staged ELSE published  \* Only the bug publishes.
                /\ staged' = {}  \* The private list is thrown away.
                /\ fate' = DropFates  \* The block's declarations are dropped.
                /\ txn' = "Idle"  \* The block is over.
                /\ UNCHANGED <<handed, txns, block, hooks, caller>>  \* Nothing else changes.

\* The session ends or its login expires with a block still open. Nothing was
\* committed, and the session is gone for good. As in the code, nothing empties
\* the private list: it stays in the closed connection, which nothing can read.
\* The LeakAbandon bug publishes the list on the way out.
Abandon == /\ txn \in {"Open", "Failed"}  \* A block was cut short.
           /\ published' = IF Mode = "LeakAbandon" THEN published \cup staged ELSE published  \* Only the bug publishes.
           /\ fate' = DropFates  \* The block's declarations are dropped.
           /\ txn' = "Closed"  \* The session is over; no step follows.
           /\ UNCHANGED <<staged, handed, txns, block, hooks, caller>>  \* The list stays with the dead connection.

Next == \/ Begin \/ Fail \/ HandOver \/ Durable \/ RunHook  \* Starting, failing and committing.
        \/ Cancel \/ Conflict \/ Rollback \/ FailedCommit \/ Abandon  \* Every way a block can end without a commit.
        \/ \E i \in Items: Declare(i)  \* A client declaring anything at any time.
Spec == Init /\ [][Next]_vars  \* Start empty and follow these steps, allowing pauses.

\* Another session never sees a declaration of a block that is still open.
INV_Private == \A i \in Items: fate[i] = "Txn" => i \notin published  \* Staged work is invisible outside.
\* A declaration of a block that ended without a commit is not in the shared record.
INV_Dropped == \A i \in Items: fate[i] = "Dropped" => i \notin published  \* A rollback leaves no trace.
\* Another session sees all of a committed block's declarations or none of them,
\* never some.
INV_Atomic == block \subseteq published \/ block \cap published = {}  \* A commit shows all or nothing.
\* Once a commit has finished, every committed declaration is in the shared record.
INV_Committed == txn = "Idle" => \A i \in Items: fate[i] = "Committed" => i \in published  \* Nothing committed is missing.
\* A declaration made outside a block is public the moment it is made.
INV_Auto == \A i \in Items: fate[i] = "Auto" => i \in published  \* Autocommit publishes at once.
\* The private list only ever holds declarations of the block that is open (the
\* list a closed connection leaves behind is unreachable).
INV_Staged == txn # "Closed" => \A i \in staged: fate[i] = "Txn"  \* No leftovers carry into the next block.
\* A block sees every declaration it has made (so a cascade inside it follows them).
INV_ReadOwn == txn = "Open" => \A i \in Items: fate[i] = "Txn" => i \in View  \* A block reads its own writes.
\* Once the commit is durable, the declarations are public before any hook that
\* can take long runs: the rows of the commit are readable from that moment, so
\* the references that came with them must be too.
INV_NoGap == (txn = "Committing" /\ hooks # <<>> /\ Head(hooks) = "Statement") => block \subseteq published  \* No slow hook runs ahead of the publication.
\* A hand-over exists only while its commit is under way, so no later commit's
\* hook can publish a refused block's declarations.
INV_Handed == txn \in {"Idle", "Open", "Failed", "Closed"} => handed = {}  \* A finished commit leaves no hand-over.
=============================================================================
