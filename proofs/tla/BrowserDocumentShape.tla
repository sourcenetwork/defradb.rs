------------------------ MODULE BrowserDocumentShape ------------------------
\* The browser checks every operation before choosing one. An unselected or
\* skipped field can still be invalid, and two operations cannot share a name.
\* Rust: runner/introspection_disabled/document.rs validate, validate_selections.
\* Ordinary routing: query_parse/parser.rs check_operation_names runs before exports and routing.
EXTENDS Sequences, FiniteSets
\* Each switch can remove one guard independently.
CONSTANTS CheckNames, CheckLeaves
\* These inputs stay fixed until the whole document has been checked.
VARIABLES names, leaf, children, hidden, introspection, phase
\* Remember output shapes below a root introspection field.
KnowIntrospectionShape == TRUE
\* Red makes that part of the type graph unknown.
Off == FALSE
\* Names identify operations only when none repeat.
Unique == Cardinality({names[i] : i \in DOMAIN names}) = Len(names)
\* A leaf can have no child selections, whether or not anyone would execute them.
ShapeValid == ~(leaf /\ children)
\* A small request can contain either distinct or duplicate operation names.
Init == /\ names \in {<<"A", "B">>, <<"A", "A">>, <<"A", "B", "B">>}
        /\ leaf \in BOOLEAN \* This witness field may be an object or a leaf.
        /\ children \in BOOLEAN \* The caller may ask for child fields.
        /\ hidden \in BOOLEAN \* Execution may never reach this field.
        /\ introspection \in BOOLEAN \* The field may be below a root meta field.
        /\ phase = "checking" \* Operation selection has not happened.
\* Neither operation selection nor inclusion can weaken document validation.
Check == /\ phase = "checking"
         /\ phase' = IF (Unique \/ ~CheckNames)
                        /\ (ShapeValid \/ (~CheckLeaves /\ hidden)
                            \/ (introspection /\ ~KnowIntrospectionShape))
                     THEN "selecting" ELSE "rejected"
         /\ UNCHANGED <<names, leaf, children, hidden, introspection>>
\* The check may pause without changing the request.
Spec == Init /\ [][Check]_<<names, leaf, children, hidden, introspection, phase>>
\* Operation selection sees each name at most once.
INV_UniqueBeforeSelection == phase = "selecting" => Unique
\* No scalar selection can be hidden from validation.
INV_LeavesBeforeSelection == phase = "selecting" => ShapeValid
\* Neither guard rejects an otherwise valid document.
INV_NoFalseRefusal == phase = "rejected" => ~(Unique /\ ShapeValid)
=============================================================================
