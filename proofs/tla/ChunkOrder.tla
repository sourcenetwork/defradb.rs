--------------------------- MODULE ChunkOrder ---------------------------
\* The story. A chunked text is read in order, a page at a time. A chunk stores
\* no place of its own, so a read cuts the parent's current text with the
\* field's settings and finds the chunk in the cut; the order a read reports is
\* the order the splitter gives. Each page returns a token, and the page after
\* it continues from that token.
\* What must never happen: a page that skips a place of the text, a page read on
\* from a token made before the text was edited (the page it answers with is not
\* the page the reader was reading), or a page showing a chunk of a parent the
\* reader did not name.
\* Rust: crates/engine/query/src/plan/chunk_order/mod.rs ChunkOrderNode::page_value
\* (the places a page takes and the token it returns) and ChunkOrderNode::page_start
\* (where a page starts, and the refusal of a stale token); crates/engine/query/
\* src/plan/chunk_order/places.rs places, places_of; crates/engine/query/src/plan/
\* chunk_order/token.rs PageToken::new, PageToken::encode, PageToken::decode;
\* crates/engine/query/src/planner/chunk_order.rs (one source) and
\* crates/engine/query/src/plan/chunk_order/mod.rs single_source.
EXTENDS Naturals, FiniteSets
\* Direction: "fwd" reads the text forward, "bwd" backward from its end.
\* Chunks: the places the parent's text cuts into. Limit: the most chunks one
\* page holds. Stride: the places a page steps between the chunks it shows.
\* CheckStale: TRUE when a token made before an edit is refused. OneSource: TRUE
\* when the query's filter is checked for the single parent it names.
\* MayEdit: TRUE when the text may be edited between two pages.
CONSTANTS Direction, Chunks, Limit, Stride, CheckStale, OneSource, MayEdit
\* at: the place the next page starts at; past the end (Chunks + 1 forward,
\* 0 backward) once the text is exhausted. shown: the places read so far.
\* stale: TRUE when the token in hand was made before the text changed.
\* served: TRUE when a page was served from a stale token. foreign: the chunks
\* of a parent the reader did not name that the read showed.
VARIABLES at, shown, stale, served, foreign
\* Every variable, for stuttering steps.
vars == <<at, shown, stale, served, foreign>>
\* The text is read forward unless the model says otherwise.
Forward == Direction = "fwd"
\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b
\* The larger of two numbers.
Max(a, b) == IF a > b THEN a ELSE b
\* The places the reader has read.
Read == {p \in 1..Chunks : shown[p]}
\* How many places the reader has read.
Count == Cardinality(Read)
\* The places a page of at most Limit chunks shows from `start`: every Stride-th
\* place the way the page reads, and no place outside the text.
PagePlaces(start) ==
  IF Forward
  THEN {start + k * Stride : k \in 0..Limit - 1} \cap (1..Chunks)
  ELSE {start - k * Stride : k \in 0..Limit - 1} \cap (1..Chunks)
\* A place is left for a page to show.
Enabled == IF Forward THEN at <= Chunks ELSE at >= 1
\* Where the page after this one starts: past the end once the text runs out.
NextAt ==
  IF Forward
  THEN Min(at + Limit * Stride, Chunks + 1)
  ELSE Max(at - Limit * Stride, 0)
\* A reader starts at the end it reads from, having read nothing.
Init == /\ at = IF Forward THEN 1 ELSE Chunks
        /\ shown = [p \in 1..Chunks |-> FALSE]
        /\ stale = FALSE
        /\ served = FALSE
        /\ foreign = 0
\* A page takes the next places of the text and hands on a token for the page
\* after it. A page asked for with a stale token is served only when the token's
\* text is not checked.
Page == /\ Enabled
        /\ ~stale \/ ~CheckStale
        /\ shown' = [p \in 1..Chunks |-> shown[p] \/ (p \in PagePlaces(at))]
        /\ at' = NextAt
        /\ served' = (served \/ stale)
        /\ stale' = FALSE
        /\ UNCHANGED foreign
\* A page asked for with a stale token is refused, and the reader keeps where
\* it was.
Refuse == /\ Enabled
          /\ stale
          /\ CheckStale
          /\ stale' = FALSE
          /\ UNCHANGED <<at, shown, served, foreign>>
\* The text is edited while the reader holds a token, so its token is stale.
Edit == /\ MayEdit
        /\ ~stale
        /\ stale' = TRUE
        /\ UNCHANGED <<at, shown, served, foreign>>
\* The query's filter is not checked for the one parent it names, so the scan
\* hands the reader a chunk of another parent.
Foreign == /\ ~OneSource
           /\ Enabled
           /\ foreign' = foreign + 1
           /\ UNCHANGED <<at, shown, stale, served>>
\* The reader does nothing.
Stutter == UNCHANGED vars
\* Any page is served or refused, overtaken by an edit, strayed by the scan, or
\* not asked for at all.
Next == Page \/ Refuse \/ Edit \/ Foreign \/ Stutter
\* The whole behaviour.
Spec == Init /\ [][Next]_vars
\* Every variable stays in its range.
TypeOK == /\ at \in 0..Chunks + 1
          /\ shown \in [1..Chunks -> BOOLEAN]
          /\ stale \in BOOLEAN
          /\ served \in BOOLEAN
          /\ foreign \in 0..Chunks
\* What the reader is shown is the text in order: the places read are the ones
\* from the end it reads from, with no place skipped and none shown twice.
INV_ReadIsTheTextInOrder ==
  IF Forward THEN Read = 1..Count ELSE Read = (Chunks - Count + 1)..Chunks
\* The read shows only chunks of the one parent the query names.
INV_ReadOnlyNamedParent == foreign = 0
\* A page made on a text that has changed since its token was issued is refused
\* rather than answered with a page of the changed text.
INV_NoPageFromStaleToken == served = FALSE
\* The read stops at the end of the text: a page moves the reader past the end
\* only once it has shown the chunk at that end.
INV_ReadStopsAtEnd ==
  /\ (at = Chunks + 1) => shown[Chunks]
  /\ (at = 0) => shown[1]
=============================================================================
