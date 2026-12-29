-------------------------- MODULE VersionCidOwners --------------------------
\* A reader asks for a block. The runner must pass every candidate name to
\* the transaction. It resolves aliases and considers each actual owner once.
\* Only local owners can supply rows or be named by a pruning error. A block
\* with no retained evidence must still report a blockstore miss. The separate
\* commits root must reject two names before attempting a read.
\* Rust: crates/engine/query/src/query_parse/parser.rs parse_field_to_select
\* Rust: crates/engine/query/src/runner/version.rs QueryRunner::execute_cid_query_with_version
\* Rust: crates/engine/query/src/fetcher.rs DocFetcher::get_documents_at_cid
\* Rust: crates/database/db/src/read/versioned.rs VersionedFetcher::get_documents_at_cid, VersionedFetcher::read_at_cid, VersionedFetcher::canonical_doc_id, VersionedFetcher::get_documents_at_collection_cid, VersionedFetcher::pruned_target, VersionedFetcher::is_member
EXTENDS Naturals, Sequences, FiniteSets  \* Use lists of names and sets of owners.
CONSTANT Fault  \* Each red run breaks one rule; green breaks none.
VARIABLES path, names, supplied, allowed, stage, rows, status  \* A request and the answer being built.
vars == <<path, names, supplied, allowed, stage, rows, status>>  \* All the changing values.
Local == {"J", "C"}  \* John and Chris belong to Users.
People == Local \cup {"F"}  \* Fred belongs to another collection.
Paths == {"doc", "shared", "branch", "pruned", "foreignPruned", "missing", "commits"}  \* Routes to check.
Inputs == {<<>>, <<"J">>, <<"C">>, <<"J", "C">>, <<"C", "J">>, <<"C", "C">>,  \* Both orders and duplicates.
           <<"old">>, <<"C", "old">>, <<"J", "old">>, <<"C", "F">>}  \* An alias and a foreign name.
Canon(n) == IF n = "old" THEN "C" ELSE n  \* Chris can also be named by an old ID.
Owners == CASE path = "doc" -> {"C"}  \* The composite belongs to Chris.
            [] path \in {"shared", "branch"} -> People  \* The index or collection walk supplies candidates.
            [] OTHER -> {}  \* Error paths return no rows.
Gone == IF path = "foreignPruned" THEN "F" ELSE "C"  \* Whose retained entry names the missing commit.
Init == /\ path \in Paths /\ names \in Inputs  \* Pick a route and an input list.
        /\ supplied \in BOOLEAN /\ (~supplied => names = <<>>)  \* Omission carries no names.
        /\ stage = "parse" /\ allowed = {}  \* No owners resolved yet.
        /\ rows = [o \in People |-> 0] /\ status = "pending"  \* Nothing has been served.
Candidates == IF Fault = "FirstOnly" /\ Len(names) > 0 THEN <<Head(names)>> ELSE names  \* The runner forwards the list.
Resolve == /\ stage = "parse" /\ stage' = "read"  \* Resolve all names within the read.
           /\ allowed' = IF (~supplied /\ Fault # "DropOmitted") \/ (Fault = "EmptyAll" /\ names = <<>>)  \* Only omission lifts the filter.
                         THEN People  \* Any owner can be considered.
                         ELSE {IF Fault = "RawAlias" THEN Candidates[i] ELSE Canon(Candidates[i]) : i \in DOMAIN Candidates}  \* Store canonical IDs once.
           /\ UNCHANGED <<path, names, supplied, rows, status>>  \* Keep the original request for checking.
Matches(o) == {i \in DOMAIN names : Canon(names[i]) = o}  \* Positions that actually name this owner.
Eligible(o) == /\ o \in Owners /\ (o \in Local \/ Fault = "Foreign")  \* Check block ownership and collection.
               /\ (o \in allowed \/ (path = "doc" /\ Fault = "Unfiltered" /\ Len(names) > 0)  \* A nonempty list can still be a mismatch.
                   \/ (path = "branch" /\ Fault = "WholeBranch" /\ Len(names) > 0)  \* Snapshots must also drop unlisted documents.
                   \/ (path = "shared" /\ Fault = "AllShared" /\ Len(names) > 0))  \* Sharing a field does not override the list.
               /\ ~(path = "shared" /\ Fault = "OneShared" /\ o = "J" /\ Len(names) > 1)  \* Shared owners all get a turn.
               /\ IF path = "branch" /\ Fault = "FirstBranch" /\ Len(names) > 1  \* Do not narrow a snapshot to a single named document.
                  THEN o = Canon(Head(names)) ELSE TRUE  \* The first name has no priority.
Copies(o) == IF ~Eligible(o) THEN 0  \* Never replay a rejected owner.
             ELSE IF Fault = "Repeated" /\ supplied THEN Cardinality(Matches(o)) ELSE 1  \* One row per owner, not per occurrence.
Pruned == /\ path \in {"pruned", "foreignPruned"}  \* Only a retained entry proves pruning.
          /\ (Gone \in Local \/ Fault = "ForeignPruned")  \* Check its collection before naming the document.
          /\ CASE Fault = "FirstPruned" /\ Len(names) > 0 -> Canon(Head(names)) = Gone  \* Check every listed short ID, not just the first.
                [] Fault = "AnyPruned" /\ Len(names) > 0 -> TRUE  \* A different local document's entry is not evidence.
                [] Fault = "RawPruned" /\ supplied -> Gone \in {names[i] : i \in DOMAIN names}  \* Aliases share the retained short ID.
                [] Fault = "NoPrunedScan" /\ ~supplied -> FALSE  \* Omitting the list must not lose retained evidence.
                [] OTHER -> Gone \in allowed  \* Green checks the resolved candidates.
Read == /\ stage = "read" /\ stage' = "done"  \* Answer the request once.
        /\ ~(Fault = "Stall" /\ supplied /\ names = <<>>)  \* Even an empty list needs a completed answer.
        /\ rows' = [o \in People |-> Copies(o)]  \* Reconstruct the selected owners only.
        /\ status' = CASE path = "commits" /\ Len(names) > 1 /\ Fault # "AllowCommits" -> "refused"  \* This root rejects lists of many.
                       [] path = "commits" /\ Len(names) = 1 /\ Fault = "RefuseOne" -> "refused"  \* A single name is legal.
                       [] path = "missing" /\ Fault = "AssumePruned" -> "pruned"  \* Never infer pruning from absence alone.
                       [] Pruned -> "pruned"  \* The target is known to be gone.
                       [] path \in {"pruned", "foreignPruned", "missing"} /\ Fault # "HideMissing" -> "missing"  \* No proof: keep the error.
                       [] OTHER -> "ok"  \* A mismatch is a successful empty result.
        /\ UNCHANGED <<path, names, supplied, allowed>>  \* Keep inputs and the resolved set.
Next == Resolve \/ Read  \* Translate the list, then consult the block.
Spec == Init /\ [][Next]_vars  \* Every run follows these two steps or waits.
\* Every request that still needs an answer can advance to the next stage.
INV_Pending == stage = "done" \/ ENABLED Next  \* Waiting forever cannot hide a blocked transition.
Wanted(o) == ~supplied \/ Matches(o) # {}  \* Independent oracle: look for any matching original position.
\* Every candidate route returns exactly the requested local owners, once each.
INV_Owners == (stage = "done" /\ path \in {"doc", "shared", "branch"}) =>  \* Check every completed live read.
    /\ status = "ok"  \* A live block is not a missing block.
    /\ \A o \in People : rows[o] = IF o \in Owners \cap Local /\ Wanted(o) THEN 1 ELSE 0  \* Check multiplicity for every owner.
\* Missing targets report pruning only with a matching local retained entry.
INV_Target == (stage = "done" /\ path \in {"pruned", "foreignPruned", "missing"}) =>  \* Check every completed miss.
    status = IF path = "pruned" /\ Wanted("C") THEN "pruned" ELSE "missing"  \* Do not leak foreign history or swallow misses.
\* The commits root counts names as submitted, even duplicates.
INV_Commits == (stage = "done" /\ path = "commits") => (status = "refused") = (Len(names) > 1)  \* More than one is an error.
=============================================================================
