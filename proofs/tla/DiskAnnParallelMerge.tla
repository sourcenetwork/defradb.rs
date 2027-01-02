---- MODULE DiskAnnParallelMerge ----
\* The story, in plain words.
\*
\* A DiskANN merge links its pending nodes into the graph one after another:
\* each insert walks the graph from the entry point, takes its out-edges from
\* what the walk read, and writes its record. A merge on several threads takes
\* a chunk of inserts, has every thread walk the graph as it was when the chunk
\* began, and then applies the walks one by one, in the order the merge would
\* have run them.
\*
\* A walk is a pure function of what it read. So a planned walk is the walk the
\* merge would have made in its turn as long as nothing it read has changed
\* since: none of the nodes linked before it in the chunk (their records and
\* codes are rewritten by their links), and not the entry point (the first
\* insert into an empty graph sets it). Otherwise it is walked again, in turn.
\*
\* A node linked again has its new code written before its walk, which ranks
\* the node itself by it, so a plan holds the new code for its own node.
\*
\* What must never happen: the chunk writes other records, sets another entry
\* point or takes another number of inserts than the merge that links them one
\* after another, within the same budget (INV_SameAsSerial).
\*
\* The guards the Rust code keeps (`engine/diskann/parallel.rs`):
\*   * CheckReads: a walk that read a node linked before it is walked again
\*     (`Watch`, `PlannedInsert::stale`);
\*   * CheckEntry: a walk from another entry point is walked again
\*     (`merge_slice_on`);
\*   * OwnCode: a re-linked node's walk sees its new code (`CodeReads::own`);
\*   * ReduceBudget: the budget is spent insert by insert as walks are applied
\*     (`merge_slice_on`, `has_room`);
\*   * InOrder: walks are applied in the order the merge runs inserts
\*     (`MergeCrew::run`).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Old,          \* a node of the graph that is not in the chunk
          A, B, C,      \* the chunk's pending nodes, linked in this order
          CheckReads, CheckEntry, OwnCode, ReduceBudget, InOrder

Chunk == <<A, B, C>>
Nodes == {Old, A, B, C}
NoRec == [edges |-> {}, code |-> "none", seen |-> {}]
None == "none"

VARIABLES store,        \* the records the merge has written, by node
          entry,        \* the entry point
          start,        \* the records and entry point the chunk began from
          applied,      \* the chunk positions applied
          spent,        \* inserts taken
          budget,       \* inserts the merge's budget holds
          done

vars == <<store, entry, start, applied, spent, budget, done>>

Record(n, edges) == [edges |-> edges, code |-> "old", seen |-> {}]

\* What a walk from `from` reads: every node reached by following the records'
\* edges, whether the node has a record or not.
RECURSIVE Reach(_, _)
Reach(records, frontier) ==
    LET next == frontier \cup UNION {records[n].edges : n \in frontier}
    IN IF next = frontier THEN frontier ELSE Reach(records, next)

Read(records, from) == IF from = None THEN {} ELSE Reach(records, {from})

\* The record linking `n` writes: its out-edges, and what ranking them read,
\* each node's code as it was read. `own` is the code the walk sees for `n`.
Linked(records, from, n, own) ==
    LET read == Read(records, from)
        held == {m \in read : records[m].code /= "none"}
    IN [edges |-> held \ {n},
        code |-> "new",
        seen |-> {<<m, records[m].code>> : m \in held \ {n}}
                 \cup {<<n, own>>}]

\* The code a walk made in its turn sees for `n`: the merge wrote the new one
\* before it walked, if the node was already linked.
TurnCode(records, n) == IF records[n].code = "none" THEN "none" ELSE "new"

\* The code a planned walk sees for `n`.
PlanCode(records, n) ==
    IF records[n].code = "none" THEN "none"
    ELSE IF OwnCode THEN "new" ELSE records[n].code

After(from, n) == IF from = None THEN n ELSE from

\* The store and entry point the merge leaves when it links the chunk from
\* position `i` one insert after another, `left` of them at most.
RECURSIVE Serial(_, _, _, _)
Serial(records, from, i, left) ==
    IF i > Len(Chunk) \/ left = 0
    THEN <<records, from>>
    ELSE LET n == Chunk[i]
             record == Linked(records, from, n, TurnCode(records, n))
         IN Serial([records EXCEPT ![n] = record], After(from, n), i + 1, left - 1)

Edges(n) == SUBSET (Nodes \ {n})

\* A chunk node's record before the chunk: none, or linked with some edges.
Before(n) == {NoRec} \cup {Record(n, edges) : edges \in Edges(n)}

\* Any graph: an old node with any edges, into the chunk's nodes too, and any
\* of the chunk's first two nodes already linked. Or an empty one.
Graphs ==
    {[store |-> [n \in Nodes |->
                    IF n = Old THEN Record(Old, old)
                    ELSE IF n = A THEN a
                    ELSE IF n = B THEN b
                    ELSE NoRec],
      entry |-> Old] :
        old \in Edges(Old), a \in Before(A), b \in Before(B)}
    \cup {[store |-> [n \in Nodes |-> NoRec], entry |-> None]}

Init ==
    \E graph \in Graphs :
        /\ store = graph.store
        /\ entry = graph.entry
        /\ start = graph
        /\ applied = {}
        /\ spent = 0
        /\ budget \in 1..Len(Chunk)
        /\ done = FALSE

\* The planned walk of chunk position `i`, made on the chunk's start, and
\* whether it read a node linked before it.
Plan(i) ==
    LET n == Chunk[i]
        read == Read(start.store, start.entry) \cup {n}
    IN [record |-> Linked(start.store, start.entry, n, PlanCode(start.store, n)),
        stale |-> \E j \in 1..(i - 1) : Chunk[j] \in read,
        entry |-> start.entry]

Apply(i) ==
    /\ ~done
    /\ i \notin applied
    /\ InOrder => \A j \in 1..(i - 1) : j \in applied
    /\ ReduceBudget => spent < budget
    /\ LET n == Chunk[i]
           plan == Plan(i)
           again == (CheckReads /\ plan.stale) \/ (CheckEntry /\ plan.entry /= entry)
           record == IF again
                     THEN Linked(store, entry, n, TurnCode(store, n))
                     ELSE plan.record
       IN /\ store' = [store EXCEPT ![n] = record]
          /\ entry' = After(entry, n)
    /\ applied' = applied \cup {i}
    /\ spent' = spent + 1
    /\ UNCHANGED <<start, budget, done>>

\* The chunk ends once every walk is applied or the budget is spent.
Finish ==
    /\ ~done
    /\ \/ applied = 1..Len(Chunk)
       \/ ReduceBudget /\ spent >= budget
    /\ done' = TRUE
    /\ UNCHANGED <<store, entry, start, applied, spent, budget>>

Next == Finish \/ \E i \in 1..Len(Chunk) : Apply(i)

Spec == Init /\ [][Next]_vars

INV_SameAsSerial ==
    done =>
        LET serial == Serial(start.store, start.entry, 1, budget)
        IN /\ store = serial[1]
           /\ entry = serial[2]
           /\ spent = IF budget < Len(Chunk) THEN budget ELSE Len(Chunk)
====
