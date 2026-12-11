------------------------- MODULE ProllyRemoteWalk -------------------------
\* The story, in plain words.
\*
\* Who acts. A node wants to know where its own prolly tree and a peer's
\* differ, without storing the peer's tree. It keeps what is left of the peer's
\* tree as a queue in key order. A subtree still to read waits for its node: the
\* peer sends it, possibly late and out of order, and the walk opens it in
\* place, so the next request asks for the next level of every differing
\* subtree at once. The merge's own output is left to the Lean proof; a piece
\* here is one unit of merge work that reports one difference.
\*
\* What can happen. The walk asks the peer for nodes (`wants`), the peer answers
\* them in any order (`accept`), the walk opens the arrived ones
\* (`open_arrived`, `open_at`), and the merge reports pieces a slice at a time
\* (`advance`). A caller may drop an `advance` before it returns, for example
\* while a local read is suspended, and call again. The peer is slow: one node
\* per answer.
\*
\* What must never happen.
\*   - the walk holds more peer nodes than its frontier allows. It counts the
\*     nodes asked for and not arrived, arrived and not opened, and opened with
\*     children still queued, but not the open path to the next piece: that
\*     path is the descent itself, so a walk of frontier one still runs;
\*   - a sibling subtree takes the last place the frontier had, so the walk can
\*     never ask for the node the next piece needs and stops with work left;
\*   - one `advance` goes through more than a slice of pieces, so a batch of
\*     arrived nodes never holds a worker;
\*   - a dropped call loses a difference or reports one twice.
\*
\* What this model leaves out. Which entries differ, and the local cursor that
\* decides it, are fixed: the Lean proof `ProllyRemoteWalk.walk_eq_diff` shows
\* a completed walk reports exactly `diff`'s differences. The checks a peer node
\* must pass are the Lean theorem `sortedFlatten`. The page limit (`page`) is
\* not modeled, only the slice: a page ends a call with nothing lost, exactly
\* as the slice does.
\*
\* Rust anchors:
\* * `crates/foundation/prolly/src/remote_walk.rs` `RemoteWalk::new` (the peer
\*   root is queued), `RemoteWalk::wants` (Request: the frontier, the place
\*   kept free and the fallback), `RemoteWalk::accept` (Arrive),
\*   `RemoteWalk::open_arrived` and `RemoteWalk::open_at` (Open, OpenSibling:
\*   the batch, its budget and the gate on a sibling), `RemoteWalk::advance`
\*   (Merge, Yield, Drop: the slice, the page and a dropped call),
\*   `RemoteWalk::occupancy` (HeldBounded).
\* * `crates/foundation/prolly/src/remote_walk/local.rs` `Local::seek_after`
\*   and `Local::first_key_of`: the local cursor and the held-subtree test.
EXTENDS Naturals, FiniteSets, Sequences

\* The bug a RED configuration plants, or "none" for GREEN:
\*   "path":    the open path counts against the frontier, so a tree deeper
\*              than the frontier overruns it;
\*   "reserve": a sibling may take the last place, so the node the next piece
\*              needs can no longer be asked for;
\*   "budget":  opening arrived nodes is not charged against the slice;
\*   "resume":  a dropped call forgets the differences it already reported.
CONSTANT Bug
\* The frontier: how many peer nodes the walk may hold, the open path aside.
CONSTANT Frontier
\* The slice: the most pieces one `advance` goes through.
CONSTANT Slice

\* The peer's tree by hash: 1 is the root, 2 and 3 are its children, and 4 to 7
\* are the leaves under them.
Nodes == 1..7
Root == 1
\* GREEN counts every held node but the open path; "path" counts the path too.
PathCounted == Bug = "path"
\* GREEN keeps one place free for the next piece's own node; "reserve" does
\* not, so a sibling may take the last place.
KeepFree == Bug # "reserve"

\* A piece is <<kind, hash, depth, closes>>: its kind "read" for a peer subtree
\* to read or "entry" for a piece the merge consumes; `depth` is how many
\* opened nodes enclose it, its open path; `closes` is how many opened nodes it
\* is the last child of, so they stop counting once it is consumed.
RootPiece == <<"read", Root, 0, 0>>

\* asked: the peer nodes asked for and not arrived.
\* arrived: the peer nodes arrived and not opened.
\* opened: the opened nodes whose children are still queued.
\* handed: every peer node ever asked for.
\* queue: what is left of the peer's tree, the front first.
\* batch: whether an arrived batch is being opened.
\* done: the pieces the current call went through.
\* out: the differences the current call reported.
\* kept: the differences the caller kept from the calls it dropped or finished.
\* merged: every difference the walk merged out of a piece.
VARIABLES asked, arrived, opened, handed, queue, batch, done, out, kept, merged
vars == <<asked, arrived, opened, handed, queue, batch, done, out, kept, merged>>

\* The walk starts with the peer root queued and nothing else.
Init == /\ asked = {}          \* nothing asked for yet
        /\ arrived = {}        \* nothing received yet
        /\ opened = 0          \* no opened node has children queued
        /\ handed = {}         \* nobody has been handed a node
        /\ queue = <<RootPiece>> \* the peer's root is the only piece
        /\ batch = FALSE       \* no arrived batch is being opened
        /\ done = 0            \* the call has gone through no pieces
        /\ out = {}            \* the call has reported no difference
        /\ kept = {}           \* the caller kept no difference yet
        /\ merged = {}         \* the walk merged no difference yet

\* How many opened nodes enclose the next piece: the open path to it.
Path == IF Len(queue) = 0 THEN 0 ELSE Head(queue)[3]
\* How many peer nodes the walk holds: in hand, asked for, arrived or opened.
Held == Cardinality(asked) + Cardinality(arrived) + opened
\* What the frontier counts: every held node but the open path, unless "path".
Counted == IF PathCounted THEN Held ELSE Held - Path
\* The next piece is a peer subtree nobody has been handed.
FrontUnasked == Len(queue) > 0 /\ Head(queue)[1] = "read" /\
                Head(queue)[2] \notin handed
\* Room for another node off the descent's path: the frontier has one place
\* free for the next piece's own node when a place is kept, and none otherwise.
Room == Counted + (IF KeepFree THEN 1 ELSE 0) < Frontier
\* The next piece's own node fits when the frontier can still hold it: one place
\* past what is counted is always free for it.
Fits == Counted < Frontier

\* The first read piece of the queue nobody has been handed yet: the node the
\* walk asks for next. Rust's `wants` scans the queue in key order, so no piece
\* behind it is asked for before it.
NextUnhanded ==
    LET i == CHOOSE i \in 1..Len(queue) :
                 queue[i][1] = "read" /\ queue[i][2] \notin handed /\
                 \A j \in 1..i - 1 : ~(queue[j][1] = "read" /\ queue[j][2] \notin handed)
    IN IF \E k \in 1..Len(queue) : queue[k][1] = "read" /\ queue[k][2] \notin handed
       THEN queue[i][2]
       ELSE 0

\* Ask the peer for the next unhanded read, in queue order as Rust's `wants`
\* does. The frontier keeps one place free for the read the descent ends in, so
\* a sibling never takes it; "reserve" drops that place, and "path" lets the
\* next piece's own node be asked for even past the frontier.
Request == /\ ~batch
           /\ NextUnhanded \in Nodes
           /\ \/ Fits
              \/ Bug = "path" /\ NextUnhanded = Head(queue)[2]
              \* "reserve" lets a sibling take the place kept free.
              \/ Bug = "reserve" /\ NextUnhanded # Head(queue)[2]
           /\ asked' = asked \cup {NextUnhanded}
           /\ handed' = handed \cup {NextUnhanded}
           /\ UNCHANGED <<arrived, opened, queue, batch, done, out, kept, merged>>

\* The peer answers one node it was asked for, in any order.
Arrive(n) == /\ n \in asked
             /\ asked' = asked \ {n}
             /\ arrived' = arrived \cup {n}
             /\ UNCHANGED <<opened, handed, queue, batch, done, out, kept,
                            merged>>

\* Start opening the batch of arrived nodes, before the merge goes on.
BeginBatch == /\ ~batch
              /\ arrived # {}
              /\ batch' = TRUE
              /\ UNCHANGED <<asked, arrived, opened, handed, queue, done, out,
                             kept, merged>>

\* The children of `h`, as pieces at `d + 1`, the last closing `c + 1`.
\* The children of node `h` as pieces at depth `d + 1`: a leaf's one entry
\* closes it, and an internal node's two children are `2h` and twice `h` plus
\* one, so no two nodes share a child and every child is the only piece of its
\* hash. The last child closes `c + 1` opened nodes, as Rust's `closes` does.
KidsOf(h, d, c) ==
    IF h \in {4, 5, 6, 7}
    THEN << <<"entry", h, d + 1, c + 1>> >>
    ELSE << <<"read", 2 * h, d + 1, 0>>,
            <<"read", 2 * h + 1, d + 1, c + 1>> >>

\* Open one arrived node: its children take its place, one level deeper. With
\* Bug = "budget" the open is not charged against the slice.
OpenAt(h, d, c) == /\ batch
                   /\ h \in arrived
                   /\ queue' = KidsOf(h, d, c) \o Tail(queue)
                   /\ arrived' = arrived \ {h}
                   /\ opened' = opened + 1
                   /\ done' = done + 1
                   /\ UNCHANGED <<asked, handed, batch, out, kept, merged>>

\* Open the arrived node at the front of the queue, charged against the slice
\* unless "budget".
Open == /\ Len(queue) > 0
        /\ \/ Bug = "budget"
           \/ done < Slice
        /\ Head(queue)[1] = "read"
        /\ Head(queue)[2] \in arrived
        /\ OpenAt(Head(queue)[2], Head(queue)[3], Head(queue)[4])

\* Open an arrived leaf past the front: a sibling. It opens only while the
\* frontier still has room beside the place kept free, so it never takes the
\* next piece's own.
OpenSibling == /\ batch
               /\ \/ Bug = "budget"
                  \/ done < Slice
               /\ \E i \in 2..Len(queue) :
                    /\ queue[i][1] = "read"
                    /\ queue[i][2] \in arrived
                    /\ queue[i][2] \in {4, 5, 6, 7}
                    \* The place the frontier keeps free is what stops a
                    \* sibling here; "reserve" drops it, so a sibling opens
                    \* whenever its node has arrived.
                    /\ (Bug # "reserve" => Room)
                    /\ LET p == queue[i]
                       IN /\ queue' = [queue EXCEPT ![i] =
                                        <<"entry", p[2], p[3], p[4] + 1>>]
                          /\ arrived' = arrived \ {p[2]}
                          /\ opened' = opened + 1
                          /\ done' = done + 1
                          /\ UNCHANGED <<asked, handed, batch, out, kept, merged>>

\* The batch is over once nothing arrived is left unopened.
EndBatch == /\ batch
            /\ arrived = {}
            /\ batch' = FALSE
            /\ UNCHANGED <<asked, arrived, opened, handed, queue, done, out,
                            kept, merged>>

\* Merge one piece: it leaves the queue and its difference is reported. The
\* slice bounds how many pieces one call goes through; "budget" lifts it.
Merge == /\ ~batch
        /\ Len(queue) > 0
        /\ Head(queue)[1] = "entry"
        /\ \/ Bug = "budget"
           \/ done < Slice
        /\ queue' = Tail(queue)
        /\ out' = out \cup {<<Head(queue)[2], Head(queue)[3]>>}
        /\ merged' = merged \cup {<<Head(queue)[2], Head(queue)[3]>>}
        /\ opened' = opened - Head(queue)[4]
        /\ done' = done + 1
        /\ UNCHANGED <<asked, arrived, handed, batch, kept>>

\* The caller keeps what the call reported and starts the next call.
\* The call ends: the caller keeps what it reported, and the next call starts
\* afresh. A batch still open stays open across calls (`opening` in Rust), so
\* this is allowed while `batch` holds, as long as the slice is spent or
\* nothing more can be opened.
Yield == /\ (~batch \/ (batch /\ done >= Slice))
        /\ kept' = kept \cup out
        /\ out' = {}
        /\ done' = 0
        /\ UNCHANGED <<asked, arrived, opened, handed, queue, batch, merged>>

\* The caller drops a call that already reported something, then calls again.
\* What it put in `out` is the caller's to keep and the queue is past it.
\* With Bug = "resume" the report is thrown away, so those differences are lost.
Drop == /\ ~batch
       /\ out # {}
       /\ \/ Bug = "resume" /\ UNCHANGED kept
          \/ Bug # "resume" /\ kept' = kept \cup out
       /\ out' = {}
       /\ done' = 0
       /\ UNCHANGED <<asked, arrived, opened, handed, queue, batch, merged>>

\* Every step of the protocol, any of which may happen at any time.
Next == \/ Request \/ (\E n \in Nodes : Arrive(n))
        \/ BeginBatch \/ Open \/ OpenSibling \/ EndBatch \/ Merge \/ Yield \/ Drop

Spec == Init /\ [][Next]_vars

\* The walk never holds more peer nodes than its frontier, the open path to the
\* next piece aside.
INV_HeldBounded == Counted <= Frontier
\* The node the next piece needs is always still askable: the frontier keeps a
\* place for it, so the walk never stops with work left.
INV_Progress == FrontUnasked => Counted < Frontier
\* One call never goes through more than a slice of pieces.
INV_Budget == done <= Slice
\* A dropped call loses no difference and reports none twice.
INV_NoLoss == merged \subseteq kept \cup out
=============================================================================
