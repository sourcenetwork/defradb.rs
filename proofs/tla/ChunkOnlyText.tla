---------------------------- MODULE ChunkOnlyText ----------------------------
\* The story: an article has a `@chunk` text field. In this design the article
\* does not store the text at all. It stores only the ordered list of the IDs
\* of its chunks, and each chunk is a Text CRDT document of its own. Reading
\* the field joins the chunks back together in that order.
\*
\* Every character of a text is a Text CRDT item with an ID (a "Fugue" item ID).
\* Two peers edit the article apart: each makes one edit, adding characters of
\* its own, and the peers merge later. Merging the text keeps every character
\* both edits added, in one order that every peer computes the same way, so
\* both peers hold exactly the same text: the same characters, with the same
\* item IDs, in the same order.
\*
\* Because of that, the chunk boundaries do not have to travel or be merged.
\* They are computed: a peer cuts the text it holds into chunks, and a chunk
\* begins at the item ID of its first character. So the chunks are a function
\* of the merged text alone. Two peers that hold the same text cut it in the
\* same place, and a chunk's ID is the hash of the parent's DocID and the item
\* ID of the chunk's first character. That ID names no peer, no write and no
\* time, so chunks are named by where they start and not by who wrote them. An
\* edit need not keep every later chunk: the chunks before the first changed
\* character keep their IDs and text, while greedy cuts can move later
\* boundaries, so the chunk holding the first changed character and the chunks
\* after it may be re-cut, and a re-cut chunk gets the ID of its new first
\* character.
\*
\* A chunk is cut when it would pass the cutter's max size, and a chunk too
\* small to be worth having is put together with its neighbour: the cutter
\* packs the text greedily, so no two neighbouring chunks would fit as one.
\* The exception is a boundary the field's cutter places on purpose, a heading
\* boundary or a segment boundary, where two neighbours may together fit in
\* one chunk. This model's cutter places no such boundary, so the packing
\* invariant below holds for it (`defra.chunk.only.pack`).
\*
\* The chunk list is derived, never merged on its own. This is the convergence
\* rule. A peer writes its chunks and its list in the same transaction as the
\* edit, and recomputes both from the text after a merge. There is no last
\* writer wins for the list, and no list a peer can hold that disagrees with
\* its text, so no two peers can end up with different boundaries for one
\* text.
\*
\* What must never happen:
\*   - two settled peers hold different texts, different chunk IDs or
\*     different chunk documents (INV_SettledPeersAgree);
\*   - a settled peer's chunks all have a document on the other peer, under the
\*     same ID (INV_SettledSameChunkIds);
\*   - a concurrent edit's characters are lost (INV_NoLostEdit);
\*   - joining the stored chunks in the stored list order gives anything but
\*     the parent's text (INV_JoinIsText);
\*   - a chunk outlives its parent (INV_NoChunkWithoutParent);
\*   - a peer stores a chunk its parent's list does not name (INV_NoStrayChunk);
\*   - a chunk is longer than the cutter's max size (INV_ChunksBounded);
\*   - two neighbouring chunks would fit in one chunk, outside a boundary the
\*     field's cutter places on purpose (INV_NoMergeableNeighbours).
\*
\* The seven guards, each with its own RED configuration:
\*   KeepAllEdits  false -> a merge keeps only the winning edit's characters;
\*   CutFromText   false -> a peer cuts at a boundary of its own;
\*   DeriveList    false -> the stored list is kept as written, never recomputed;
\*   StableIds     false -> a chunk's ID names the peer that wrote it;
\*   Split         false -> a chunk is never cut at maxChars;
\*   MergeSmall    false -> every character is a chunk of its own, nothing merges;
\*   Cascade       false -> deleting the parent leaves its chunks stored.
\*
\* Code it models (planned: these files and functions change for #4401):
\*   crates/building-blocks/crdt/src/fugue.rs              merge_text (planned: the merged
\*                                                         item order and tombstones)
\*   crates/database/db/src/chunk/id.rs                    chunk_doc_id (planned: hash of the parent
\*                                                         DocID and the item ID of the chunk's first
\*                                                         character; ChunkListId)
\*   the chunk list's code this issue adds (#4401), written later: derive_list
\*     derives the parent's ordered chunk list, join_chunks is the join a read
\*     does, and write_chunks stores the list beside the chunks
\*   crates/database/db/src/chunk/rebuild.rs               reconcile (planned: cut the merged text
\*                                                         instead of merging chunk lists)
\*   crates/database/db/src/chunk/sync/mod.rs              ChunkWrites::sync_chunks, ChunkWrites::delete_all
\*   crates/engine/query/src/plan/chunk_parent.rs          parent_hashes (the read rule: the field is
\*                                                         read by joining the chunks in list order)
\*   crates/building-blocks/chunk-split/src/split/mod.rs   split, pack (the cutter's max size and
\*                                                         greedy packing)
\*   crates/foundation/schema/src/chunk.rs                 ChunkedField (planned: the store mode, #4402)
\*
\* What this model leaves out. The article has no policy and no encryption, and
\* a chunk is never forged or changed after it is written: ChunkMerge.tla's
\* guards. The list is stored on the same document as the text today, so the
\* step that changes a text and the step that changes its list are one step
\* here (Try two transactions for that: ParentChunks.tla's SameTxn).
\* A chunk is never deleted by hand: ChunkCleanup.tla's deletes.
\* A Text CRDT's tombstones, so no edit here deletes a character: TextCrdt.tla's.
\* The overlap (a chunk repeating the sentence before it) is covered by
\* `defra.chunk.only.read`: a read drops each chunk's overlap prefix before
\* joining, and a chunk query keeps it. It is left out of this model because
\* the model's chunks are their own text with no stored prefix, and the
\* prefix does not touch the chunk list, the chunk IDs or the text merge this
\* model checks. The overlap and its bounds are modeled in `ChunkSplit`
\* (`Bounded.lean`, `Covers.lean`), with `Overlap = 0` here.
\* Chunks here are small: four characters at most, two per chunk.
\* Numbers and finite sets are all this model needs.
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
  Peers,        \* the two peers that edit the article, "p1" and "p2"
  MaxChars,     \* the cutter's max size: the most characters one chunk may have
  KeepAllEdits, \* TRUE: a merge keeps every merged edit's characters (the fix)
  CutFromText,  \* TRUE: a peer cuts the text it holds, at item IDs (the fix)
  DeriveList,   \* TRUE: a peer recomputes the chunk list after a merge (the fix)
  StableIds,    \* TRUE: a chunk's ID names the parent and its first character only (the fix)
  Split,        \* TRUE: a chunk that would pass MaxChars is cut (the fix)
  MergeSmall,   \* TRUE: a small chunk is packed together with its neighbours (the fix)
  Cascade       \* TRUE: deleting the parent deletes its chunks (the fix)

ASSUME Peers = {"p1", "p2"}                  \* exactly the two peers this model names
ASSUME MaxChars \in Nat \ {0}                \* the cutter's max size is a positive number
ASSUME KeepAllEdits \in BOOLEAN              \* the text merge guard is on or off
ASSUME CutFromText \in BOOLEAN               \* the cut guard is on or off
ASSUME DeriveList \in BOOLEAN                \* the derive-list guard is on or off
ASSUME StableIds \in BOOLEAN                 \* the chunk-ID guard is on or off
ASSUME Split \in BOOLEAN                     \* the split guard is on or off
ASSUME MergeSmall \in BOOLEAN                \* the packing guard is on or off
ASSUME Cascade \in BOOLEAN                   \* the delete guard is on or off

\* The parent's DocID. In the code every chunk's ID is a hash of this and of the
\* item ID of the chunk's first character; here the pair itself stands for the
\* hash, since the model only needs two peers to derive the same value.
Parent == "art"

\* The characters of the text, each named by the Text CRDT item ID that its
\* writer gave it. The character and its item ID are one thing here: an item
\* ID is enough to tell where a chunk starts.
AllItems == {"i1", "i2", "i3", "i4"}

\* The one order every peer puts the characters in when it merges. The real
\* order comes from the Text CRDT (Fugue's item IDs and their placement); the
\* model only needs it to be the same on every peer and to depend on nothing
\* but the item IDs.
ItemOrder == <<"i1", "i2", "i3", "i4">>

\* The characters of a set of item IDs, as the sequence every peer reads.
SortedItems(S) == SelectSeq(ItemOrder, LAMBDA x : x \in S)   \* keep ItemOrder's order

\* One edit: the key that ranks it, the peer that made it, and the characters
\* it adds. A Text CRDT edit adds characters; deletes are TextCrdt.tla's.
E1 == [key |-> 1, who |-> "p1", adds |-> {"i1", "i2"}]   \* p1's first edit adds i1 and i2
E2 == [key |-> 2, who |-> "p1", adds |-> {"i1", "i3"}]   \* p1's other edit adds i1 and i3
E3 == [key |-> 3, who |-> "p2", adds |-> {"i3", "i4"}]   \* p2's first edit adds i3 and i4
E4 == [key |-> 4, who |-> "p2", adds |-> {"i2", "i4"}]   \* p2's other edit adds i2 and i4

\* Every edit there can be.
Edits == {E1, E2, E3, E4}

\* The edit among `es` with the highest key: the last writer, whose text a
\* last-writer-wins field would keep.
WIN(es) == CHOOSE e \in es : \A f \in es : e.key >= f.key

\* The text a peer holds once it has merged the edits `es`. With the fix every
\* merged edit's characters are there, in ItemOrder. Without it only the last
\* writer's characters are: the other peer's concurrent edit is lost.
TextOf(es) ==
  IF es = {}                                       \* nothing merged yet:
  THEN <<>>                                        \* there is no text
  ELSE SortedItems(                                \* else the merged characters, in order
         IF KeepAllEdits                           \* the fix: every merged edit counts
         THEN UNION {e.adds : e \in es}            \* the characters any merged edit added
         ELSE WIN(es).adds)                        \* RED: only the last writer's characters

\* A chunk's ID, as the model writes it: the parent's DocID and the item ID of
\* the chunk's first character. With StableIds false the ID names the peer that
\* wrote the chunk too, so the two peers give one chunk two IDs.
ChunkKey(p, span) == IF StableIds THEN <<Parent, span[1]>> ELSE <<Parent, span[1], p>>

\* Every chunk ID there can be.
AllKeys == {<<Parent, it>> : it \in AllItems} \cup {<<Parent, it, p>> : it \in AllItems, p \in Peers}

\* The first `n` characters of `t`.
Take(t, n) == SubSeq(t, 1, IF n < Len(t) THEN n ELSE Len(t))

\* All but the first `n` characters of `t`, as a sequence (empty when none are left).
Drop(t, n) == IF n >= Len(t) THEN <<>> ELSE SubSeq(t, n + 1, Len(t))

\* Cut the text `t` into chunks of at most `n` characters each, filling every
\* chunk before starting the next: the cutter's greedy packing. Since it fills
\* each chunk first, no two neighbouring chunks would fit in one. This cut
\* places no heading or segment boundary; the field's cutter may, and then two
\* neighbours can fit together (`defra.chunk.only.pack`).
RECURSIVE Pack(_, _)
Pack(t, n) ==
  IF t = <<>>                                       \* no characters left:
  THEN <<>>                                         \* no chunks left
  ELSE LET k == IF n < Len(t) THEN n ELSE Len(t)    \* this chunk takes n characters, or what is left
       IN <<Take(t, k)>> \o Pack(Drop(t, k), n)     \* one chunk, then the rest cut the same way

\* The chunks of the text `t` as peer `p` cuts it, each a sequence of characters.
Spans(p, t) ==
  IF ~Split                                          \* RED: no chunk is ever cut
  THEN (IF t = <<>> THEN <<>> ELSE <<t>>)            \* the whole text is one chunk
  ELSE IF ~MergeSmall                                \* RED: nothing is packed together
  THEN Pack(t, 1)                                    \* every character is a chunk of its own
  ELSE IF ~CutFromText /\ p = "p2"                   \* RED: p2 keeps a boundary of its own
  THEN (IF t = <<>>                                  \* with no text there is nothing to cut
        THEN <<>>                                    \* so p2 has no chunks either
        ELSE <<Take(t, 1)>> \o Pack(Drop(t, 1), MaxChars))  \* one character first, then greedy
  ELSE Pack(t, MaxChars)                             \* the fix: the greedy cut of the text

\* The ordered list of chunk IDs a peer stores for the text `t`: one ID per
\* chunk, in order, each the hash of the parent and the chunk's first character.
ChunkKeys(p, t) ==
  LET s == Spans(p, t)                               \* the chunks of t, cut the same on every peer
  IN [i \in 1..Len(s) |-> ChunkKey(p, s[i])]         \* the ID of each chunk, in list order

\* The chunk documents a peer stores for the text `t`: each its ID and its text.
ChunkDocs(p, t) ==
  LET s == Spans(p, t)                               \* the chunks of t
  IN {[key |-> ChunkKey(p, s[i]), text |-> s[i]] : i \in 1..Len(s)}  \* one document per chunk

\* The characters of the text `t`.
ItemSet(t) == {t[i] : i \in 1..Len(t)}

VARIABLES
  made,    \* every edit any peer has made, so far
  known,   \* known[p]: the edits peer p has merged
  list,    \* list[p]: the ordered chunk IDs the parent on peer p stores
  chunks,  \* chunks[p]: the chunk documents peer p stores, each its ID and its text
  dead     \* dead[p]: whether peer p has deleted the parent

\* All the variables, for stuttering steps.
vars == <<made, known, list, chunks, dead>>

\* The text peer `p` holds: the text of every edit it has merged.
TextOn(p) == TextOf(known[p])

\* The type of every variable.
TypeOK ==
  /\ made \subseteq Edits                                  \* edits made are edits there are
  /\ known \in [Peers -> SUBSET Edits]                     \* each peer knows some of them
  /\ \A p \in Peers : \A k \in {list[p][i] : i \in 1..Len(list[p])} : k \in AllKeys  \* lists hold chunk IDs
  /\ \A p \in Peers : \A d \in chunks[p] : d.key \in AllKeys                         \* chunks have chunk IDs
  /\ dead \in [Peers -> BOOLEAN]                           \* each peer's parent is live or not

\* At the start no one has edited anything and no chunk exists.
Init ==
  /\ made = {}                                             \* no edit was made
  /\ known = [p \in Peers |-> {}]                          \* no peer merged an edit
  /\ list = [p \in Peers |-> <<>>]                         \* no peer stores a chunk list
  /\ chunks = [p \in Peers |-> {}]                         \* no peer stores a chunk
  /\ dead = [p \in Peers |-> FALSE]                        \* every parent is live

\* Peer p makes edit `e`: the text the parent holds after it is the text of
\* everything p has merged. The parent stores the list and the chunk documents
\* that its own text gives, in one transaction with the edit.
Edit(p, e) ==
  /\ e \in Edits                                           \* e is an edit there can be
  /\ e.who = p                                             \* p is the peer that makes it
  /\ \A f \in made : f.who # p                             \* p has not made its edit yet
  /\ ~dead[p]                                              \* p's parent is live
  /\ made' = made \cup {e}                                 \* the edit exists now
  /\ known' = [known EXCEPT ![p] = @ \cup {e}]             \* and p has merged it
  /\ list' = [list EXCEPT ![p] = ChunkKeys(p, TextOf(known[p] \cup {e}))]     \* p's list is the new text's
  /\ chunks' = [chunks EXCEPT ![p] = ChunkDocs(p, TextOf(known[p] \cup {e}))]  \* and so are its chunks
  /\ dead' = dead                                          \* no parent is deleted

\* Peer p merges an edit another peer made. The text becomes the merged text of
\* everything p has merged. With the fix p recomputes its list and its chunks
\* from that text. Without it p keeps the list and the chunks it wrote, so its
\* list names the edits its own text had and not the merged text's chunks.
MergeEdit(p) ==
  /\ \E e \in made \ known[p] :                            \* an edit p has not merged yet
    /\ ~dead[p]                                            \* p's parent is live
    /\ known' = [known EXCEPT ![p] = @ \cup {e}]           \* p has merged it now
    /\ IF DeriveList                                       \* the fix: the list is derived
       THEN /\ list' = [list EXCEPT ![p] = ChunkKeys(p, TextOf(known[p] \cup {e}))]    \* from the merged text
            /\ chunks' = [chunks EXCEPT ![p] = ChunkDocs(p, TextOf(known[p] \cup {e}))] \* and its chunks
       ELSE /\ list' = list                                \* RED: the list stays as p wrote it
            /\ chunks' = chunks                            \* and so do its chunks
    /\ UNCHANGED <<made, dead>>                            \* nothing else changes

\* Peer p deletes the parent. With the fix its chunk list and its chunk
\* documents go with it. Without it they stay, so the chunks outlive the parent.
DeleteParent(p) ==
  /\ ~dead[p]                                              \* p's parent is live
  /\ known[p] # {}                                         \* p holds an article to delete
  /\ dead' = [dead EXCEPT ![p] = TRUE]                     \* the parent is gone on p
  /\ IF Cascade                                            \* the fix: the parent's delete cascades
     THEN /\ list' = [list EXCEPT ![p] = <<>>]             \* the list goes
          /\ chunks' = [chunks EXCEPT ![p] = {}]           \* and the chunks go
     ELSE /\ list' = list                                  \* RED: the list stays
          /\ chunks' = chunks                              \* and the chunks stay stored
  /\ UNCHANGED <<made, known>>                             \* no edit or merge is involved

\* The parent's delete reaches peer p from the peer that holds it. Its merge
\* deletes p's chunks too, the ones only p built.
MergeDelete(p) ==
  /\ ~dead[p]                                              \* p's parent is live
  /\ \E q \in Peers \ {p} : dead[q]                        \* another peer holds the parent's delete
  /\ dead' = [dead EXCEPT ![p] = TRUE]                     \* p holds the delete now
  /\ IF Cascade                                            \* the fix: the delete cascades
     THEN /\ list' = [list EXCEPT ![p] = <<>>]             \* the list goes
          /\ chunks' = [chunks EXCEPT ![p] = {}]           \* and the chunks go
     ELSE /\ list' = list                                  \* RED: the list stays
          /\ chunks' = chunks                              \* and the chunks stay stored
  /\ UNCHANGED <<made, known>>                             \* no edit or merge is involved

\* Every step a peer can take.
Next ==
  \E p \in Peers :                                         \* some peer acts
    \/ \E e \in Edits : Edit(p, e)                         \* it makes an edit,
    \/ MergeEdit(p)                                        \* merges an edit,
    \/ DeleteParent(p)                                     \* deletes the parent,
    \/ MergeDelete(p)                                      \* or merges the parent's delete

\* Start from Init and take any steps.
Spec == Init /\ [][Next]_vars

\* No peer's parent is dead while a peer still uses it to keep a chunk.
\* (Nothing to check: the two rules below say what a dead parent holds.)

\* Every edit and its characters have reached every peer, and no parent is dead.
Settled ==
  /\ made # {}                                             \* someone edited
  /\ \A p \in Peers : known[p] = made                      \* every peer merged every edit
  /\ \A p \in Peers : ~dead[p]                             \* every parent is live

\* Settled peers hold the same text, the same ordered chunk IDs and the same
\* chunk documents.
INV_SettledPeersAgree ==
  Settled =>
    \A p, q \in Peers :                                    \* for any two settled peers,
      /\ TextOn(p) = TextOn(q)                             \* they hold the same text,
      /\ list[p] = list[q]                                 \* the same ordered chunk IDs,
      /\ chunks[p] = chunks[q]                             \* and the same chunk documents

\* No concurrent edit is lost: every character a merged edit added is in the
\* text the peer holds.
INV_NoLostEdit ==
  \A p \in Peers : \A e \in known[p] :                     \* for every edit a peer merged,
    e.adds \subseteq ItemSet(TextOn(p))                    \* its characters are in the text

\* The chunk documents a settled peer stores all have a document on every other
\* peer, under the same ID: one chunk, one ID, everywhere.
INV_SettledSameChunkIds ==
  Settled =>
    \A p, q \in Peers : \A d \in chunks[p] :               \* for every document on a settled peer,
      \E e \in chunks[q] : e.key = d.key                   \* the other peer stores it under that ID

\* The text a chunk document for the chunk ID `k` holds on peer p, or nothing
\* when p stores no such document.
DocText(p, k) ==
  IF \E d \in chunks[p] : d.key = k                        \* p stores that chunk
  THEN (CHOOSE d \in chunks[p] : d.key = k).text           \* its text
  ELSE <<>>                                                \* or no text at all

\* Join the stored chunks of peer p in the order of its stored chunk list,
\* starting at the chunk at position i. This is what reading the field does.
RECURSIVE Joined(_, _, _)
Joined(p, ks, i) ==
  IF i > Len(ks)                                           \* no chunk left in the list:
  THEN <<>>                                                \* the join ends
  ELSE DocText(p, ks[i]) \o Joined(p, ks, i + 1)           \* this chunk's text, then the rest in order

\* Reading the field gives back the parent's text: joining the stored chunks in
\* the stored list order is the text the parent holds.
INV_JoinIsText ==
  \A p \in Peers : ~dead[p] =>                             \* on every live parent,
    Joined(p, list[p], 1) = TextOn(p)                      \* the join is the text

\* No chunk outlives its parent: a deleted parent holds no chunk list and no
\* chunk document.
INV_NoChunkWithoutParent ==
  \A p \in Peers : dead[p] =>                              \* on every deleted parent,
    list[p] = <<>> /\ chunks[p] = {}                       \* nothing is left

\* A peer stores no chunk its parent's list does not name.
INV_NoStrayChunk ==
  \A p \in Peers : \A d \in chunks[p] :                    \* for every stored document,
    d.key \in {list[p][i] : i \in 1..Len(list[p])}         \* its ID is in the list

\* No stored chunk is longer than the cutter's max size.
INV_ChunksBounded ==
  \A p \in Peers : \A d \in chunks[p] :                    \* for every stored chunk,
    Len(d.text) <= MaxChars                                \* it fits in a chunk

\* No two neighbouring chunks would fit in one chunk: a small chunk has been put
\* together with its neighbour. This model's greedy cut has no heading or
\* segment boundary, the exceptions `defra.chunk.only.pack` allows.
INV_NoMergeableNeighbours ==
  \A p \in Peers : \A i \in 1..(Len(list[p]) - 1) :        \* for every pair of neighbours in the list,
    Len(DocText(p, list[p][i])) + Len(DocText(p, list[p][i + 1])) > MaxChars  \* together they are too long
=============================================================================
