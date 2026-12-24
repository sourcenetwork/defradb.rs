---- MODULE ParentChunks ----
\* Under a policy the node judges with its relationship log no chunk is ever
\* deleted (crates/database/db/src/chunk/peer_delete.rs): chunks are kept and
\* the visibility rule hides those the parent's counting text does not use.
\* This model is of a parent with no policy.
\* The story: an article has a long text field marked `@chunk`. defradb keeps
\* one small chunk document per piece of the text. Writers update the article's
\* text or delete the article, several at the same time. Each write is one
\* transaction: it reads a snapshot, decides, and commits only if nothing it
\* read has changed since (regolith's commit validation); otherwise it aborts
\* and runs again.
\*
\* The hook that keeps chunks in step runs inside the parent's own transaction:
\* an update writes the new text, creates the chunk documents of that text
\* that don't exist yet, and deletes the ones the new text no longer uses; a
\* delete deletes the article and all its chunks. A deleted document ID can
\* never be made again, so a later edit back to an old text makes its chunks
\* again under its new commit, a new ID (ChunkCleanup.tla models that). Here
\* a chunk is named by its hash alone.
\*
\* Once the article is here, every chunk in this model names a commit merged
\* here. In the code a peer's chunk can also arrive before the commit it
\* names: it then waits, stored even when the text here does not use it,
\* until that commit merges. ChunkCleanup.tla models that waiting chunk, so
\* this model leaves it out.
\*
\* Who acts: a local user, who creates the article once; a peer, whose copy of
\* the same article sends its chunks first (P2P order is arbitrary, so chunks
\* can arrive before their article); and the writers (each updates the text to
\* one of a few versions, or deletes the article, a bounded number of times).
\*
\* Creating a chunk document that already exists is an error, so every write
\* first looks up which of its chunks the article already has and skips those.
\*
\* A peer's edit can also merge here without its chunks: only the writer's
\* model gives a chunk its vector, so those come later from the writer. A
\* writer may then update another field and send the text back unchanged.
\* That text needs no chunk work, and its commit names no new text to give a
\* chunk, so the write must not try to make the missing ones.
\*
\* What must never happen:
\*   - a live article whose text uses a chunk that doesn't exist (INV_TextChunksExist);
\*   - a chunk left behind after its article was deleted (INV_NoChunkOfDeletedParent);
\*   - a live article keeps a chunk its text no longer uses, other than one
\*     that waits for its commit (INV_OnlyTextChunks);
\*   - a valid create or update refused, because one of its chunks exists or
\*     because it sent its text back unchanged (INV_ValidWritesSucceed).
\*
\* Code it models (crates/database/db/src/chunk/sync):
\*   crates/database/db/src/chunk/sync/mod.rs plan_chunks (the chunks a write's text needs), keep_written (an unchanged
\*               text has no plan), ChunkWrites::sync_chunks,
\*               ChunkWrites::delete_all (missing and unused chunks, and the cascade on delete)
\*   crates/database/db/src/chunk/sync/lookup.rs ChunkCollection::stored_of, ChunkCollection::settle (the parent's chunks: one
\*               scan of its chunk index, including writes staged in the transaction; only
\*               chunks of merged commits, a waiting one is ChunkCleanup.tla's)
\*   crates/database/db/src/write/autocommit/one_op.rs AutoCommitMutator::in_batch (a single write runs as one batch)
\*   crates/database/db/src/write/autocommit/batch.rs  BatchMutator::update_as, delete_as (call the hook)
\*   crates/database/db/src/write/doc.rs               DbDocMutator update and delete (call the hook)
\* Commit validation itself is regolith's (the deletion marker and the same
\* document parts written by two updates conflict); the model takes it as given.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Writers,   \* the writers, for example {w1, w2}
  MaxOps,    \* how many writes each writer finishes, at most
  Validate,  \* TRUE: a commit whose snapshot is stale aborts (regolith's validation)
  SameTxn,   \* TRUE: chunks are created in the parent's transaction; FALSE: in a follow-up one
  Cascade,   \* TRUE: deleting the article deletes its chunks in the same transaction
  Lookup,    \* TRUE: a write skips the chunks that exist; FALSE: it creates every chunk
  Prune,     \* TRUE: an update deletes the chunks its new text does not use
  SkipSame   \* TRUE: a write that sends the text back unchanged does no chunk work

\* Each writer finishes at least one write.
ASSUME MaxOps \in Nat \ {0}
\* The first three switches are yes-or-no.
ASSUME Validate \in BOOLEAN /\ SameTxn \in BOOLEAN /\ Cascade \in BOOLEAN
\* So are the last three.
ASSUME Lookup \in BOOLEAN /\ Prune \in BOOLEAN /\ SkipSame \in BOOLEAN

\* The texts a writer may write. Each is cut into chunks named by their hash.
Texts == {"t1", "t2", "t3"}

\* The chunk hashes the splitter cuts each text into. "a" appears in two texts
\* (an unchanged paragraph keeps its chunk); "b" appears in t1 and t3.
ChunksOf(t) == CASE t = "t1" -> {"a", "b"}
                 [] t = "t2" -> {"a", "c"}
                 [] t = "t3" -> {"d", "b"}

\* Every chunk hash that can ever appear.
Hashes == UNION {ChunksOf(t) : t \in Texts}

\* The writes a writer may choose: update to some text, update another field
\* and send the text back as it is ("resend", its text unused), or delete.
Ops == {[kind |-> "update", text |-> t] : t \in Texts}
       \cup {[kind |-> "resend", text |-> "t1"], [kind |-> "delete", text |-> "t1"]}

VARIABLES
  created,   \* the local user has created the article
  alive,     \* the article exists and is not deleted
  text,      \* the article's text
  chunks,    \* the chunk documents that exist, by hash
  version,   \* how many writes to the article have committed (what validation compares)
  pc,        \* pc[w]: "idle", "active" (inside its transaction), or "follow" (follow-up pending)
  op,        \* op[w]: the write the writer is doing
  snap,      \* snap[w]: the version the writer's snapshot saw
  snapAlive, \* snapAlive[w]: whether the writer's snapshot saw the article alive
  pending,   \* pending[w]: chunks a follow-up transaction still has to create
  done,      \* done[w]: how many writes the writer finished
  failed,    \* a valid write was refused
  bare,      \* a peer's text merged here and its chunks have not come yet
  merged     \* the peer's edit has merged (it merges once)

\* All the variables, for stuttering steps.
vars == <<created, alive, text, chunks, version, pc, op, snap, snapAlive, pending, done, failed, bare, merged>>

\* The most commits there can be: the create, the peer's edit, then one per write.
MaxVersion == 2 + MaxOps * Cardinality(Writers)

\* What each variable may hold.
TypeOK ==
  \* the article is created or not, and alive or not;
  /\ created \in BOOLEAN
  /\ alive \in BOOLEAN
  \* its text is one of the texts;
  /\ text \in Texts
  \* chunks are a set of hashes;
  /\ chunks \subseteq Hashes
  \* the commit count stays within what the writers can do;
  /\ version \in 0..MaxVersion
  \* each writer is idle, in its transaction, or waiting on its follow-up;
  /\ pc \in [Writers -> {"idle", "active", "follow"}]
  \* each writer's chosen write is one of the writes;
  /\ op \in [Writers -> Ops]
  \* each snapshot saw some version;
  /\ snap \in [Writers -> 0..MaxVersion]
  \* and saw the article alive or not;
  /\ snapAlive \in [Writers -> BOOLEAN]
  \* pending chunks are hashes;
  /\ pending \in [Writers -> SUBSET Hashes]
  \* each writer has finished a bounded number of writes;
  /\ done \in [Writers -> 0..MaxOps]
  \* a refusal happened or not;
  /\ failed \in BOOLEAN
  \* and a merged text waits for its chunks or not.
  /\ bare \in BOOLEAN
  \* and the peer's edit merged or not.
  /\ merged \in BOOLEAN

\* Nothing exists yet: no article and no chunk.
Init ==
  \* The article is not created,
  /\ created = FALSE
  /\ alive = FALSE
  \* its text is a placeholder until the create writes it,
  /\ text = "t1"
  \* and no chunk exists.
  /\ chunks = {}
  \* No write has committed.
  /\ version = 0
  \* Every writer is idle,
  /\ pc = [w \in Writers |-> "idle"]
  \* with some write chosen (overwritten when it starts),
  /\ op = [w \in Writers |-> [kind |-> "delete", text |-> "t1"]]
  \* an empty snapshot,
  /\ snap = [w \in Writers |-> 0]
  /\ snapAlive = [w \in Writers |-> TRUE]
  \* nothing pending,
  /\ pending = [w \in Writers |-> {}]
  \* and nothing finished.
  /\ done = [w \in Writers |-> 0]
  \* Nothing was refused,
  /\ failed = FALSE
  \* and no merged text waits for its chunks.
  /\ bare = FALSE
  \* and the peer's edit has not merged.
  /\ merged = FALSE

\* The peer's chunks of the same article arrive before the article does.
Arrive ==
  \* The article is not created here yet;
  /\ ~created
  \* t1's chunks merge in on their own.
  /\ chunks' = chunks \cup ChunksOf("t1")
  /\ UNCHANGED <<created, alive, text, version, pc, op, snap, snapAlive, pending, done, failed, bare, merged>>

\* Whether a write creating the chunks of text t succeeds: it skips the ones
\* that exist, or none of them exists yet.
ChunksFit(t) == Lookup \/ ChunksOf(t) \cap chunks = {}

\* The local user creates the article with t1 and its chunks, in one transaction.
Create ==
  \* The article is not created yet, and its chunks fit.
  /\ ~created
  /\ ChunksFit("t1")
  \* It is alive, holds t1, and t1's chunks exist.
  /\ created' = TRUE
  /\ alive' = TRUE
  /\ text' = "t1"
  /\ chunks' = chunks \cup ChunksOf("t1")
  \* One commit more.
  /\ version' = version + 1
  /\ UNCHANGED <<pc, op, snap, snapAlive, pending, done, failed, bare, merged>>

\* The create writes a chunk that already arrived, and fails.
CreateRefused ==
  \* The article is not created yet, and a chunk it would create exists.
  /\ ~created
  /\ ~ChunksFit("t1")
  \* The create is refused and the user gives up.
  /\ created' = TRUE
  /\ failed' = TRUE
  /\ UNCHANGED <<alive, text, chunks, version, pc, op, snap, snapAlive, pending, done, bare, merged>>

\* Writer w starts a transaction for write o: it reads a snapshot of the article.
Begin(w, o) ==
  \* The writer is idle and still has writes to do.
  /\ pc[w] = "idle"
  /\ done[w] < MaxOps
  \* It enters its transaction with that write,
  /\ pc' = [pc EXCEPT ![w] = "active"]
  /\ op' = [op EXCEPT ![w] = o]
  \* remembering the version and liveness its snapshot saw.
  /\ snap' = [snap EXCEPT ![w] = version]
  /\ snapAlive' = [snapAlive EXCEPT ![w] = alive]
  \* Nothing in storage changes yet.
  /\ UNCHANGED <<created, alive, text, chunks, version, pending, done, failed, bare, merged>>

\* Writer w's snapshot is stale and validation is on: the commit aborts, and the
\* write starts again from a fresh snapshot.
Abort(w) ==
  \* Validation is on, the writer is in its transaction, and its snapshot is stale.
  /\ Validate
  /\ pc[w] = "active"
  /\ snap[w] # version
  \* It goes back to idle, to begin again; nothing it wrote is kept.
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  /\ UNCHANGED <<created, alive, text, chunks, version, op, snap, snapAlive, pending, done, failed, bare, merged>>

\* Writer w commits an update: the text, and (with SameTxn) its missing chunks.
CommitUpdate(w) ==
  \* The writer is in its transaction doing an update,
  /\ pc[w] = "active"
  /\ op[w].kind = "update"
  \* and either validation is off or its snapshot is still current.
  /\ ~Validate \/ snap[w] = version
  \* Its snapshot saw the article alive (an update of a deleted article finds nothing),
  /\ snapAlive[w]
  \* and its chunks fit, when it creates them now.
  /\ ~SameTxn \/ ChunksFit(op[w].text)
  \* The new text is written;
  /\ text' = op[w].text
  \* with Prune the chunks the new text does not use are deleted in this commit,
  \* and with SameTxn the missing ones are created now too;
  /\ LET kept == IF Prune THEN chunks \cap ChunksOf(op[w].text) ELSE chunks  \* the chunks the update keeps
     IN chunks' = IF SameTxn THEN kept \cup ChunksOf(op[w].text) ELSE kept   \* plus the new text's, now or later
  \* without it, they are left for a follow-up transaction.
  /\ pending' = [pending EXCEPT ![w] = IF SameTxn THEN {} ELSE ChunksOf(op[w].text)]
  /\ pc' = [pc EXCEPT ![w] = IF SameTxn THEN "idle" ELSE "follow"]
  \* One more write has committed, and the writer finished one write.
  /\ version' = version + 1
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  \* The new text's chunks are made, so nothing waits for them;
  /\ bare' = FALSE
  \* the article stays as alive as it was.
  /\ UNCHANGED <<created, alive, op, snap, snapAlive, failed, merged>>

\* Writer w's update writes a chunk that already exists, and is refused.
UpdateRefused(w) ==
  \* The writer is in its transaction doing an update of the live article,
  /\ pc[w] = "active"
  /\ op[w].kind = "update"
  /\ ~Validate \/ snap[w] = version
  /\ snapAlive[w]
  \* and a chunk it creates in the same commit exists.
  /\ SameTxn
  /\ ~ChunksFit(op[w].text)
  \* The write ends refused.
  /\ failed' = TRUE
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  /\ UNCHANGED <<created, alive, text, chunks, version, op, snap, snapAlive, pending, bare, merged>>

\* Writer w commits a delete: the article goes, and (with Cascade) all its chunks.
CommitDelete(w) ==
  \* The writer is in its transaction doing a delete,
  /\ pc[w] = "active"
  /\ op[w].kind = "delete"
  \* and either validation is off or its snapshot is still current.
  /\ ~Validate \/ snap[w] = version
  \* Its snapshot saw the article alive (deleting a deleted article does nothing).
  /\ snapAlive[w]
  \* The article is deleted;
  /\ alive' = FALSE
  \* with Cascade its chunks are deleted in the same commit.
  /\ chunks' = IF Cascade THEN {} ELSE chunks
  \* One more write has committed, and the writer finished one write.
  /\ version' = version + 1
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  \* No text is left to wait for chunks.
  /\ bare' = FALSE
  \* The text is left as it was; a deleted article shows nothing.
  /\ UNCHANGED <<created, text, op, snap, snapAlive, pending, failed, merged>>

\* Writer w's write finds the article already deleted in its snapshot: nothing to do.
NotFound(w) ==
  \* The writer is in its transaction, and its snapshot is current or unchecked,
  /\ pc[w] = "active"
  /\ ~Validate \/ snap[w] = version
  \* and it saw the article deleted.
  /\ ~snapAlive[w]
  \* The write ends with nothing written.
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  /\ UNCHANGED <<created, alive, text, chunks, version, op, snap, snapAlive, pending, failed, bare, merged>>

\* A peer's edit to text t merges into the live article without its chunks:
\* they carry vectors only the writer's model gives, so they come later. The
\* merge still deletes the chunks t does not use.
MergeBare(t) ==
  \* The peer's edit has not merged yet, the article is here and alive,
  \* and t is a different text.
  /\ ~merged
  /\ alive
  /\ t # text
  /\ merged' = TRUE
  \* The text is t now, and only t's chunks may stay. No chunk here waits
  \* for a commit (see the story), so none is kept aside.
  /\ text' = t
  /\ chunks' = chunks \cap ChunksOf(t)
  \* Some of t's chunks are missing, so the text waits for them.
  /\ bare' = ~(ChunksOf(t) \subseteq chunks')
  \* The merge is a commit too.
  /\ version' = version + 1
  /\ UNCHANGED <<created, alive, pc, op, snap, snapAlive, pending, done, failed>>

\* Whether a resend goes through: with SkipSame it does no chunk work; without
\* it, it tries to make the text's missing chunks and has no new text to give
\* them, so it goes through only when none is missing.
ResendFits == SkipSame \/ ChunksOf(text) \subseteq chunks

\* Writer w commits a resend: another field changes, the text and chunks stay.
CommitResend(w) ==
  \* The writer is in its transaction doing a resend of the live article,
  /\ pc[w] = "active"
  /\ op[w].kind = "resend"
  /\ ~Validate \/ snap[w] = version
  /\ snapAlive[w]
  \* and the resend fits.
  /\ ResendFits
  \* One more write has committed, and the writer finished one write.
  /\ version' = version + 1
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  \* The text and its chunks are as they were.
  /\ UNCHANGED <<created, alive, text, chunks, op, snap, snapAlive, pending, failed, bare, merged>>

\* Writer w's resend tries to make a missing chunk and is refused.
ResendRefused(w) ==
  \* The writer is in its transaction doing a resend of the live article,
  /\ pc[w] = "active"
  /\ op[w].kind = "resend"
  /\ ~Validate \/ snap[w] = version
  /\ snapAlive[w]
  \* and the resend does not fit.
  /\ ~ResendFits
  \* The write ends refused.
  /\ failed' = TRUE
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  /\ done' = [done EXCEPT ![w] = done[w] + 1]
  /\ UNCHANGED <<created, alive, text, chunks, version, op, snap, snapAlive, pending, bare, merged>>

\* Without SameTxn: writer w's follow-up transaction creates the chunks it left behind.
FollowUp(w) ==
  \* The writer has a follow-up pending.
  /\ pc[w] = "follow"
  \* It creates the pending chunks,
  /\ chunks' = chunks \cup pending[w]
  \* and is done with them.
  /\ pending' = [pending EXCEPT ![w] = {}]
  /\ pc' = [pc EXCEPT ![w] = "idle"]
  /\ UNCHANGED <<created, alive, text, version, op, snap, snapAlive, done, failed, bare, merged>>

\* Every step the peer, the local user or some writer can take.
Next ==
  \* the peer's chunks arrive,
  \/ Arrive
  \* the user creates the article, or is refused,
  \/ Create
  \/ CreateRefused
  \* a peer's edit merges without its chunks,
  \/ \E t \in Texts : MergeBare(t)
  \/ \E w \in Writers :
    \* begin a write,
    \/ \E o \in Ops : Begin(w, o)
    \* abort a stale one,
    \/ Abort(w)
    \* commit an update or a delete,
    \/ CommitUpdate(w)
    \/ UpdateRefused(w)
    \* commit a resend, or be refused,
    \/ CommitResend(w)
    \/ ResendRefused(w)
    \/ CommitDelete(w)
    \* find the article already gone,
    \/ NotFound(w)
    \* or run its follow-up.
    \/ FollowUp(w)

\* Start from Init and take any steps.
Spec == Init /\ [][Next]_vars

\* Every chunk a live article's text uses exists, unless a peer's text merged
\* here and its chunks are still on their way from the writer.
INV_TextChunksExist == alive /\ ~bare => ChunksOf(text) \subseteq chunks

\* A deleted article has no chunks left.
INV_NoChunkOfDeletedParent == (created /\ ~alive /\ ~failed) => chunks = {}

\* No valid create or update is refused.
INV_ValidWritesSucceed == ~failed

\* A live article holds only the chunks its text uses. A chunk that waits for
\* a commit not merged here is not in this model; ChunkCleanup.tla's
\* INV_StoredIsSplit sets it aside the same way.
INV_OnlyTextChunks == alive => chunks \subseteq ChunksOf(text)
====
