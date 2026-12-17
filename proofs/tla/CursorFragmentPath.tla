------------------------- MODULE CursorFragmentPath -------------------------
\* A query walker opens fragment frames and closes each frame on return.
\* The ordinary walker hands its open frames to the cursor and page-info
\* walkers. All three must count only the frames still open: opening a new
\* frame at the limit is refused, but a name from a closed frame can be reused.
\*
\* Rust: crates/engine/query/src/query_parse/parser.rs parse_selection_to_selects;
\* cursor.rs parse_cursor_wrapper, parse_page_info_selection, collect_fields;
\* limits.rs FragmentPath::check_nesting, FragmentPath::insert, FragmentPath::remove.
\* Only the lifetime and weight of fragment frames are modeled. The tokens
\* are not query inputs; field shape, cycle errors and error text are omitted.
EXTENDS Naturals, Sequences, FiniteSets

\* A red run names one context to mutate; "none" keeps the rule in all contexts.
CONSTANTS SkipGuard, SkipPop

\* Two open frames fill the counter; three names make the boundary observable.
Limit == 2
Tokens == {"A", "B", "C"}

\* The stack is the reference for open calls; active is the walker's own set.
\* context says who is walking; base records the inherited ordinary depth.
VARIABLES path, active, context, base

\* The names that really have an open call, independent of the walker's set.
OpenNames == {path[i] : i \in 1..Len(path)}

\* The ordinary walker starts with no open calls or remembered names.
Init ==
    /\ path = <<>>             \* Nothing has been entered.
    /\ active = {}             \* Nothing counts against the limit.
    /\ context = "ordinary"    \* Start with ordinary selections.
    /\ base = 0                \* No caller owns any frames yet.

\* An admitted spread opens one frame; a spread that does not fit has no entry.
EnterSpread(token) ==
    /\ (context = SkipGuard \/ Cardinality(active) < Limit) \* Check before entry.
    /\ path' = Append(path, token)                           \* Open the call.
    /\ active' = active \cup {token}                         \* Count its name.
    /\ UNCHANGED <<context, base>>                           \* Stay in this walk.

\* On return, close this walk's most recent call and release its name.
ExitSpread ==
    /\ Len(path) > base                                  \* Do not close the caller's frames.
    /\ path' = SubSeq(path, 1, Len(path) - 1)             \* Remove the last call.
    /\ active' = IF context = SkipPop THEN active        \* Planted bug: retain the name.
                 ELSE active \ {path[Len(path)]}         \* Otherwise, release the name for reuse.
    /\ UNCHANGED <<context, base>>                       \* Stay in this walk.

\* The cursor walker inherits the ordinary frames without opening a spread.
EnterCursor ==
    /\ context = "ordinary"               \* The ordinary walker finds a cursor field.
    /\ context' = "cursor"                 \* Flatten the cursor field's selections.
    /\ base' = Len(path)                   \* Keep the surrounding ordinary calls open.
    /\ UNCHANGED <<path, active>>           \* The field itself adds no fragment.

\* Page info is flattened after cursor flattening has finished, not during it.
EnterPageInfo ==
    /\ context = "cursor"                   \* The cursor field found page info.
    /\ Len(path) = base                      \* Its own calls must have returned first.
    /\ context' = "pageInfo"                \* Now flatten the page-info selections.
    /\ UNCHANGED <<path, active, base>>      \* Inherit only the surrounding ordinary frames.

\* Finish the cursor work, with or without page info, after its spreads return.
ExitCursor ==
    /\ context \in {"cursor", "pageInfo"}    \* Either finishing pass can hand back control.
    /\ Len(path) = base                      \* Only the caller's frames remain open.
    /\ context' = "ordinary"                \* Resume ordinary selections.
    /\ base' = 0                            \* Those ordinary frames can now return.
    /\ UNCHANGED <<path, active>>            \* Crossing a field boundary does not pop a spread.

\* Walk another spread, return from one, or move between selection contexts.
Next ==
    \/ \E token \in Tokens \ active : EnterSpread(token) \* Try any name not currently held.
    \/ ExitSpread                                         \* Return from a fragment.
    \/ EnterCursor                                        \* Start cursor flattening.
    \/ EnterPageInfo                                      \* Start page-info flattening.
    \/ ExitCursor                                         \* Finish the cursor work.

\* The walker never opens more fragment calls than the allowed number.
DepthWithinLimit == Len(path) <= Limit

\* The walker counts exactly the open calls, never names from earlier paths.
ActiveNamesMatchPath == active = OpenNames

=============================================================================
