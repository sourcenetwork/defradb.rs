----------------------- MODULE RestDocumentLeaves -----------------------
\* A reader asks for one document. The server starts with its ID and visits
\* each schema field. Before asking GraphQL it must have every scalar and
\* scalar array, no links and just one ID. The lookup itself is assumed.
\* Rust: crates/engine/query/src/rest/operations.rs, RestOperationsImpl::fetch_full_document.
\* Requirement: defra.http.document_leaves.
EXTENDS Naturals, Sequences                         \* Count and append field names.
CONSTANT Fault                                      \* Each red run breaks one decision.
VARIABLES cursor, selected                           \* Next field and selection so far.
Schema == <<"id", "label", "readings", "notes">>    \* ID, scalar, scalar array, relation array.
Keep(f) ==                                          \* Should we add this field?
    CASE f = "id" -> Fault = "RepeatId"             \* The ID is already first.
      [] f = "notes" -> Fault = "ExpandLink"        \* A list of objects is not a leaf.
      [] f = "readings" -> Fault # "DropArray"      \* Include a list of scalar values.
      [] OTHER -> Fault # "DropScalar"              \* Include the ordinary scalar.
Init ==                                             \* Start building the query.
    /\ cursor = 1                                   \* Begin at the first schema entry.
    /\ selected = <<"id">>                          \* Always ask for the ID.
Done == cursor > Len(Schema)                        \* All fields have been visited.
Next ==                                             \* Scan one entry, or keep the finished query.
    IF Done THEN UNCHANGED <<cursor, selected>>      \* Finished selections stay put.
    ELSE LET f == Schema[cursor] IN                 \* Take the next field.
        /\ cursor' = cursor + 1                     \* Move forward once.
        /\ selected' = IF Keep(f)                   \* Apply the selector.
                       THEN Append(selected, f)     \* Ask for the field by name.
                       ELSE selected                \* Skip it without altering earlier fields.
\* The final query asks for exactly the same fields as an explicit leaf selection.
SameSelection == Done => selected = <<"id", "label", "readings">>
=============================================================================
