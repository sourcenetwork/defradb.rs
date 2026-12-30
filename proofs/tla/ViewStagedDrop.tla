---- MODULE ViewStagedDrop ----
\* THE STORY. A node keeps one version of a view's group that a peer pushed
\* and that it cannot admit yet. Every item it fetches goes straight into the
\* block store, and beside it a small item key says "this block belongs to
\* that version". A marker says the version is staged. If no peer has the rest
\* of the version, the node drops it: the item keys, their blocks, and last
\* the marker. A version can have millions of items, so a drop runs in many
\* small transactions, one page of items each.
\*
\* WHO ACTS. The pusher, which may push the version again at any time, whole
\* or with its header alone; the fetch, which stores items, admits the version
\* once it is whole, or drops it when no peer serves it; a pull, which may
\* bring the very same version with all its bytes and admit it; this node's own
\* build of the view, which may write the very same version and never looks at
\* the marker; a newer version, which may replace it; and a crash, which
\* forgets everything held in memory.
\*
\* HOW IT STAYS SAFE. The marker says "staged" (being brought in; the code
\* also says by whom, which is ViewStagedOwner's) or
\* "dropping" (its item keys are going), and carries a tag, new for every
\* push. A drop starts only if the tag is the one the fetch saw before it
\* asked the peers, and every page reads the marker again, so a push that
\* lands during a drop stops it. A page deletes blocks only when no output
\* serves the version, and the store refuses its deletes when somebody put one
\* of those blocks since the page began. So an admission may simply set the
\* marker to "dropping": the item keys go, and the served blocks stay.
\*
\* WHAT MUST NEVER HAPPEN:
\*   - a served version lacks a block (INV_Served);
\*   - an item key is left with no marker to find it by (INV_KeysMarked);
\*   - a block is left that no item key names and that was never part of an
\*     output (INV_BlocksFound);
\*   - a staged version counts an item whose block is gone (INV_RecordedLocal);
\*   - a push that was answered "taken" is dropped by a drop decided before it
\*     arrived (INV_AckedKept);
\*   - the items held have a gap, so the fetch would not know where to go on
\*     (INV_Prefix);
\*   - one transaction deletes more than a page (INV_PageBounded).
\*
\* WHAT MUST HAPPEN. A drop that started ends, or a new push stops it
\* (PROP_DropEnds).
\*
\* THE CODE. crates/database/views/src/sync/staging.rs: stage_version is Push,
\* record_staged_items is Fetch, begin_drop is BeginDrop, drop_page is
\* PageRead and PageCommit, unstage is AfterAdmission.
\* crates/database/views/src/sync/admit.rs: admit_versions is AdmitPulled,
\* admit_staged is AdmitStaged. crates/database/views/src/single/page.rs:
\* write_group is Produce. crates/database/db/src/view/staging.rs:
\* DB::drop_view_staged runs the pages. "Served" (head) means a head in any
\* output of the version's definition this node serves or builds; a view
\* deleted and made again has a new short ID but the same blocks, so then a
\* page keeps the blocks, as if the version were served. An admission deletes
\* a small version's item keys itself, which is AfterAdmission and its one
\* page at once.

\* Integers for item positions, FiniteSets for set sizes.
EXTENDS Integers, FiniteSets

\* N: how many items the version has.
CONSTANTS N
\* PageSize: how many items one drop transaction deletes at most.
CONSTANTS PageSize
\* MaxPush: how many times the version is pushed at most.
CONSTANTS MaxPush
\* MaxCrash: how many crashes can happen.
CONSTANTS MaxCrash
\* MaxHeads: how many times the version becomes a head. It does so once in
\* each output of its definition, and a node has two at most: the one it
\* serves and the one it builds. Once replaced in an output it never comes
\* back there.
CONSTANTS MaxHeads
\* The bug switches. GREEN sets every one to TRUE; each RED sets one to FALSE.
\* CheckTag: a drop starts only while the marker's tag is the one looked at.
CONSTANTS CheckTag
\* CheckMark: a page commits only while the marker is as the page read it.
CONSTANTS CheckMark
\* CheckHead: a page of a version that is served deletes no block.
CONSTANTS CheckHead
\* CheckBlocks: a page's block deletes fail when such a block was put since.
CONSTANTS CheckBlocks
\* CheckWhole: a staged version is admitted only while its marker is the one
\* it was seen whole under.
CONSTANTS CheckWhole
\* Paged: a drop deletes a page at a time (FALSE: everything at once).
CONSTANTS Paged
\* FromEnd: a page takes the last items held (FALSE: the first ones).
CONSTANTS FromEnd
\* MarkerLast: the marker goes once no item key is left (FALSE: at once).
CONSTANTS MarkerLast

\* The constants hold sensible values.
ASSUME /\ {N, PageSize, MaxPush, MaxHeads} \subseteq Nat \ {0} /\ MaxCrash \in Nat
       /\ {CheckTag, CheckMark, CheckHead, CheckBlocks, CheckWhole, Paged,
           FromEnd, MarkerLast} \subseteq BOOLEAN

\* The item positions.
Items == 1..N

VARIABLES
  mark,     \* the marker's state: "none", "staged" or "dropping"
  tag,      \* the tag of the last push (0: never pushed); the marker carries it
  keys,     \* the positions that have an item key
  blocks,   \* the positions whose block is in the block store
  head,     \* the version is a head of its group, so it can be served
  heads,    \* how many times it became a head
  looked,   \* the tag the fetch saw before it asked the peers (0: not asked)
  whole,    \* the tag under which the fetch saw every item held (0: not yet)
  page,     \* the open drop transaction: what it read, and what it deletes
  lost,     \* ghost: a drop took a push that arrived after it was decided
  largest,  \* ghost: the most items one transaction deleted
  crashes   \* crashes so far

\* Every variable.
vars == <<mark, tag, keys, blocks, head, heads, looked, whole, page, lost, largest, crashes>>

\* No drop transaction is open.
NoPage == [open |-> FALSE, tag |-> 0, victims |-> {}, wipe |-> FALSE, clash |-> FALSE]

\* Every variable holds a value of its kind.
TypeOK ==
  /\ mark \in {"none", "staged", "dropping"}                \* the marker's states
  /\ {tag, looked, whole} \subseteq 0..MaxPush              \* tags
  /\ keys \subseteq Items /\ blocks \subseteq Items         \* positions
  /\ {head, lost} \subseteq BOOLEAN                         \* yes or no
  /\ {page.open, page.wipe, page.clash} \subseteq BOOLEAN   \* the open page's flags
  /\ page.victims \subseteq Items /\ page.tag \in 0..MaxPush \* and what it read
  /\ largest \in 0..N /\ crashes \in 0..MaxCrash            \* counts
  /\ heads \in 0..MaxHeads                                  \* and one more

\* At the start the node knows nothing of the version.
Init ==
  /\ mark = "none" /\ tag = 0                \* no marker
  /\ keys = {} /\ blocks = {}                \* nothing stored
  /\ head = FALSE /\ heads = 0               \* not admitted
  /\ looked = 0 /\ whole = 0 /\ page = NoPage \* nothing running
  /\ lost = FALSE /\ largest = 0             \* nothing wrong yet
  /\ crashes = 0                             \* no crash yet

\* The open page after somebody put the blocks `put`: it clashes if it is
\* deleting one of them.
Touched(put) ==
  IF page.open /\ page.wipe /\ page.victims \cap put # {}  \* one of its victims
    THEN [page EXCEPT !.clash = TRUE] ELSE page            \* remember it

\* The version is pushed and answered "taken": its marker says "staged" with a
\* new tag, whatever it said before. A whole push stores every item too. This
\* can happen to a version already served, when another output being built
\* here lacks it.
Push(all) ==
  /\ tag < MaxPush                                         \* pushes remain
  /\ tag' = tag + 1                                        \* a tag never used before
  /\ mark' = "staged"                                      \* staged, a drop called off
  /\ keys' = IF all THEN Items ELSE keys                   \* whole: every item key
  /\ blocks' = IF all THEN Items ELSE blocks               \* and every block
  /\ page' = IF all THEN Touched(Items) ELSE page          \* the page sees the puts
  /\ UNCHANGED <<head, heads, looked, whole, lost, largest, crashes>> \* nothing else

\* The fetch stores the next item: its block and its item key together, and
\* only while the marker says "staged".
Fetch ==
  /\ mark = "staged" /\ keys # Items                       \* something is missing
  /\ LET next == Cardinality(keys) + 1                     \* the first one not held
     IN /\ keys' = keys \cup {next}                        \* its key
        /\ blocks' = blocks \cup {next}                    \* its block
        /\ page' = Touched({next})                         \* the page sees the put
  /\ UNCHANGED <<mark, tag, head, heads, looked, whole, lost, largest, crashes>> \* nothing else

\* The fetch notes the marker's tag, then asks every peer; none serves it.
Look ==
  /\ mark = "staged" /\ looked = 0                         \* a staged version
  /\ looked' = tag                                         \* the tag it saw
  /\ UNCHANGED <<mark, tag, keys, blocks, head, heads, whole, page, lost, largest, crashes>> \* nothing else

\* The fetch sees every item held, then asks the peers for the version's
\* history, which takes a while.
SeeWhole ==
  /\ mark = "staged" /\ keys = Items /\ whole = 0          \* staged and whole
  /\ whole' = tag                                          \* the tag it saw
  /\ UNCHANGED <<mark, tag, keys, blocks, head, heads, looked, page, lost, largest, crashes>> \* nothing else

\* The drop is decided in one transaction. If the version was pushed again
\* since the look, nothing is dropped (RED CheckTag: it is all the same).
BeginDrop ==
  /\ looked # 0                                            \* nobody served it
  /\ looked' = 0                                           \* the look is used up
  /\ IF mark = "staged" /\ (tag = looked \/ ~CheckTag)     \* still what was looked at
       THEN /\ mark' = "dropping"                          \* the durable mark
            /\ lost' = (lost \/ tag # looked)              \* a newer push was taken
       ELSE UNCHANGED <<mark, lost>>                       \* called off
  /\ UNCHANGED <<tag, keys, blocks, head, heads, whole, page, largest, crashes>> \* nothing else

\* A page's victims: the last PageSize items held (RED FromEnd: the first
\* ones; RED Paged: every one).
Victims ==
  IF ~Paged THEN keys                                      \* the bug: all of them
  ELSE IF FromEnd THEN {i \in keys : Cardinality({j \in keys : j > i}) < PageSize} \* the last ones
  ELSE {i \in keys : Cardinality({j \in keys : j < i}) < PageSize} \* the bug: the first ones

\* A drop transaction opens: it reads the marker, picks its page, and looks
\* whether the version is served; if so it will delete no block (RED
\* CheckHead: it deletes them all the same).
PageRead ==
  /\ ~page.open /\ mark = "dropping"                       \* a drop is under way
  /\ page' = [open |-> TRUE, tag |-> tag, victims |-> Victims, \* what it saw
              wipe |-> (~head \/ ~CheckHead), clash |-> FALSE] \* blocks go too, or not
  /\ UNCHANGED <<mark, tag, keys, blocks, head, heads, looked, whole, lost, largest, crashes>> \* nothing else

\* The store refuses the page: its marker changed since it was read (RED
\* CheckMark: never), or a block it deletes was put since (RED CheckBlocks:
\* never).
Refused ==
  \/ CheckMark /\ (mark # "dropping" \/ tag # page.tag)    \* the marker changed
  \/ CheckBlocks /\ page.clash                             \* a block was put

\* The drop transaction ends: refused, it changes nothing and a later page
\* reads again; otherwise its items go. The marker goes with the last item key
\* (RED MarkerLast: with the first page).
PageCommit ==
  /\ page.open                                             \* a page is open
  /\ page' = NoPage                                        \* it ends either way
  /\ IF Refused
       THEN UNCHANGED <<mark, keys, blocks, lost, largest>> \* nothing deleted
       ELSE /\ keys' = keys \ page.victims                 \* the item keys go
            /\ blocks' = IF page.wipe THEN blocks \ page.victims ELSE blocks \* and their blocks
            /\ mark' = IF keys' = {} \/ ~MarkerLast THEN "none" ELSE mark \* the marker last
            /\ lost' = (lost \/ mark = "staged")           \* a staged version was hit
            /\ largest' = IF Cardinality(page.victims) > largest
                            THEN Cardinality(page.victims) ELSE largest \* the page's size
  /\ UNCHANGED <<tag, head, heads, looked, whole, crashes>> \* nothing else

\* What an admission leaves of the marker: "dropping", if there was one, so
\* the item keys go.
AfterAdmission == IF mark = "none" THEN "none" ELSE "dropping"

\* A pull brings the same version with every byte and admits it, whatever the
\* marker says.
AdmitPulled ==
  /\ ~head /\ heads < MaxHeads                             \* not a head there yet
  /\ head' = TRUE /\ heads' = heads + 1                    \* it is now
  /\ blocks' = Items /\ page' = Touched(Items)             \* its bytes are all put
  /\ mark' = AfterAdmission                                \* its item keys can go
  /\ UNCHANGED <<tag, keys, looked, whole, lost, largest, crashes>> \* nothing else

\* This node's own build writes the same version, and looks at no marker.
Produce ==
  /\ ~head /\ heads < MaxHeads                             \* not a head there yet
  /\ head' = TRUE /\ heads' = heads + 1                    \* it is now
  /\ blocks' = Items /\ page' = Touched(Items)             \* its bytes are all put
  /\ UNCHANGED <<mark, tag, keys, looked, whole, lost, largest, crashes>> \* nothing else

\* The staged version is admitted from what is stored: the transaction carries
\* no item bytes. It reads the marker again, and admits nothing unless it is
\* the staged one it was seen whole under (RED CheckWhole: it admits it).
AdmitStaged ==
  /\ whole # 0 /\ whole' = 0                               \* it was seen whole
  /\ IF (mark = "staged" /\ tag = whole) \/ ~CheckWhole    \* it still is
       THEN /\ IF ~head /\ heads < MaxHeads                \* new to an output here?
                 THEN head' = TRUE /\ heads' = heads + 1   \* it is a head
                 ELSE UNCHANGED <<head, heads>>            \* it is held already
            /\ mark' = AfterAdmission                      \* its item keys can go
       ELSE UNCHANGED <<head, heads, mark>>                 \* nothing is admitted
  /\ UNCHANGED <<tag, keys, blocks, looked, page, lost, largest, crashes>> \* nothing else

\* A newer version replaces it: it is served no more.
Supersede ==
  /\ head /\ head' = FALSE                                 \* no longer a head
  /\ UNCHANGED <<mark, tag, keys, blocks, heads, looked, whole, page, lost, largest, crashes>> \* nothing else

\* The node crashes: what was in memory is gone, the store stays.
Crash ==
  /\ crashes < MaxCrash /\ crashes' = crashes + 1          \* one more crash
  /\ page' = NoPage /\ looked' = 0 /\ whole' = 0           \* memory is lost
  /\ UNCHANGED <<mark, tag, keys, blocks, head, heads, lost, largest>> \* the store is not

\* Every step the system can take.
Next ==
  \/ \E all \in BOOLEAN : Push(all)                        \* a push arrives
  \/ Fetch \/ Look \/ SeeWhole \/ BeginDrop                \* the fetch works
  \/ PageRead \/ PageCommit                                \* the drop works
  \/ AdmitPulled \/ AdmitStaged \/ Produce \/ Supersede    \* versions come and go
  \/ Crash                                                 \* the node restarts

\* The drop's pages keep running, also after a restart.
Spec == Init /\ [][Next]_vars /\ WF_vars(PageRead) /\ WF_vars(PageCommit)

\* A version that is served has every one of its blocks.
INV_Served == head => blocks = Items

\* Every item key has a marker, so a restart finds it.
INV_KeysMarked == keys # {} => mark # "none"

\* Every block is named by an item key, or was part of an output.
INV_BlocksFound == blocks \subseteq keys \/ heads > 0

\* A staged version's recorded items are all really there.
INV_RecordedLocal == mark = "staged" => keys \subseteq blocks

\* No drop takes a push that arrived after the drop was decided.
INV_AckedKept == ~lost

\* The items held are always the first ones, without a gap.
INV_Prefix == keys = 1..Cardinality(keys)

\* No transaction deletes more than one page of items.
INV_PageBounded == largest <= PageSize

\* A drop that started ends, or is called off by a push.
PROP_DropEnds == mark = "dropping" ~> mark # "dropping"
====
