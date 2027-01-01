---------------------- MODULE DocSyncPaging ----------------------
\* Story. One node asks another for a parent document and the chunks that
\* follow it. The first reply carries the requested documents. Later replies
\* carry a bounded page of followers, the cursor that page reached, and a
\* digest of the parent heads. The requester remembers the IDs, cursor, page
\* and digest it asked for. It stops if the source parent changes, and it never
\* follows a cursor that fails to advance.
\* Never: a candidate is returned twice, a page exceeds the configured limit,
\* a changed source is reported complete, or completion omits a candidate.
\* Rust: crates/database/p2p/src/sync/doc_sync_ids.rs page_with_followers and
\* snapshot; crates/database/p2p/src/sync/doc_sync_continuation.rs validate;
\* crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs
\* SyncCoordinator::handle_doc_sync_request and handle_doc_sync_reply. A
\* follower lookup that fails aborts the reply with an error rather than a
\* partial page; this model assumes every lookup succeeds.
EXTENDS Naturals, Sequences
\* The requested parents, in request order.
Requested == <<6, 1>>
\* The followers, in stable document-ID order. They are disjoint from the
\* requested documents.
Followers == <<2, 3, 4, 5>>
\* One reply carries at most this many candidates.
PageSize == 2
\* CursorMode can break cursor progress, page bounds, initial ordering, or one
\* snapshot guard. SourceMode "edit" changes the server's source. The mode
\* "changed-reply" supplies a reply with a changed snapshot to the requester.
CONSTANTS CursorMode, SourceMode
\* phase: "requested" serves the parents first; "followers" pages them;
\* "done" completed against the current source; "aborted" detected a change.
\* cursor: the first follower of the next page; 5 means complete.
\* served: every candidate returned so far, in return order.
\* lastPage: the most recent page, for the page-bound check.
\* replyCursor: the last follower position the server reported.
\* requestSnapshot: the source version the requester pinned on page one.
\* sourceVersion: the parent head version the server serves from.
\* servedChanged: the server emitted a page after the source changed.
VARIABLES phase, cursor, served, lastPage, replyCursor, requestSnapshot, sourceVersion, servedChanged
\* Every transition accounts for the entire state.
vars == <<phase, cursor, served, lastPage, replyCursor, requestSnapshot, sourceVersion, servedChanged>>
\* The first page starts with the requested documents, before any page is served.
Init ==
  /\ phase = "requested"
  /\ cursor = 1
  /\ served = <<>>
  /\ lastPage = <<>>
  /\ replyCursor = 0
  /\ requestSnapshot = 1
  /\ sourceVersion = 1
  /\ servedChanged = FALSE
\* One reply serves the requested parents first, then bounded follower pages.
NextPage ==
  \/ LET page == IF CursorMode = "followers-first"
                 THEN SubSeq(Followers, 1, PageSize) ELSE Requested
     IN /\ phase = "requested"
        /\ lastPage' = page
        /\ served' = served \o page
        /\ phase' = IF CursorMode = "stop" THEN "done" ELSE "followers"
        /\ cursor' = 1
        /\ replyCursor' = 0
        /\ requestSnapshot' = sourceVersion
        /\ UNCHANGED <<sourceVersion, servedChanged>>
  \/ LET edited == SourceMode \in {"edit", "changed-reply"} /\ sourceVersion = 1
         changed == edited \/ sourceVersion # requestSnapshot
         serverRefuses == SourceMode = "edit" /\ changed /\ CursorMode # "server-trust"
         clientRefuses == changed /\ ~serverRefuses /\ CursorMode # "client-trust"
         end == IF CursorMode = "unbounded"
                THEN Len(Followers)
                ELSE IF cursor + PageSize - 1 > Len(Followers)
                     THEN Len(Followers)
                     ELSE cursor + PageSize - 1
         page == SubSeq(Followers, cursor, end)
         next == IF CursorMode = "restart" THEN 1 ELSE end + 1
     IN /\ phase = "followers"
        /\ cursor <= Len(Followers)
        /\ sourceVersion' = IF edited THEN 2 ELSE sourceVersion
        /\ servedChanged' = (SourceMode = "edit" /\ changed /\ ~serverRefuses)
        /\ IF serverRefuses \/ clientRefuses
           THEN /\ phase' = "aborted"
                /\ UNCHANGED <<cursor, served, lastPage, replyCursor, requestSnapshot>>
           ELSE /\ lastPage' = page
                /\ served' = served \o page
                /\ replyCursor' = end
                /\ phase' = IF next = Len(Followers) + 1 THEN "done" ELSE "followers"
                /\ cursor' = next
                /\ UNCHANGED requestSnapshot
\* The requester either takes the next enabled page or stays finished.
Next == NextPage \/ /\ phase \in {"done", "aborted"} /\ UNCHANGED vars
\* The whole behaviour starts from Init, and every enabled page is eventually taken.
Spec == Init /\ [][Next]_vars /\ WF_vars(NextPage)
\* No candidate is returned more than once.
INV_NoDuplicate == \A i, j \in 1..Len(served) : i # j => served[i] # served[j]
\* The initial page contains the requested parents before any follower.
INV_RequestedFirst == Len(served) = 0 \/ SubSeq(served, 1, Len(Requested)) = Requested
\* A changed source must be refused by the server even if the requester would reject it.
INV_ServerRejectsChangedRequest == ~servedChanged
\* Every returned page respects the configured document limit.
INV_PageBounded == Len(lastPage) <= PageSize
\* Completion returns every candidate exactly once.
INV_Complete == phase = "done" =>
                  LET AllDocs == Requested \o Followers
                  IN /\ Len(served) = Len(AllDocs)
                     /\ \A d \in 1..Len(AllDocs) : \E i \in 1..Len(served) : served[i] = d
\* Each page moves the request cursor past the reply cursor.
INV_CursorAdvances == phase \in {"followers", "done"} => cursor > replyCursor
\* Completion is only claimed against the source version pinned on page one.
INV_SnapshotPinned == phase = "done" => requestSnapshot = sourceVersion
\* The requester eventually completes or aborts after detecting a changed source.
LIVE_Complete == <> (phase \in {"done", "aborted"})
=============================================================================
