---------------------- MODULE BrowserDocumentReview ----------------------
\* A browser checks the document before selection, including hidden fields.
\* Rust: runner/introspection_disabled/document.rs validate,
\* validate_selections, validate_directives and fragment_condition.
\* Red bypasses one guard; green bypasses none.
CONSTANT Bypass
\* A document has one witness and records whether validation completed.
VARIABLES witness, hidden, incompatibleParent, phase
\* Use one invalid witness per guard and keep two valid boundary cases.
Invalid == {"unknownField", "unknownArgument", "missingChildren",
            "nonComposite", "mixedAnonymous", "repeatedDirective"}
\* An incomplete table cannot prove that a field is absent from the schema.
Init == /\ witness \in Invalid \cup {"valid", "incompleteTable"}
        /\ hidden \in BOOLEAN \* Selection or inclusion may never reach this witness.
        /\ incompatibleParent \in BOOLEAN \* An enum spread can also mismatch its parent.
        /\ phase = "checking" \* No execution selection has happened.
\* Validation depends on the document, not on whether a witness will run.
Check == /\ phase = "checking"
         /\ phase' = IF witness = "nonComposite" /\ witness /= Bypass
                     THEN IF incompatibleParent /\ Bypass = "conditionOrder"
                          THEN "incompatible" ELSE "nonComposite"
                     ELSE IF witness \in Invalid /\ witness /= Bypass
                          THEN "rejected" ELSE "accept"
         /\ UNCHANGED <<witness, hidden, incompatibleParent>>
\* Validation can wait, or it can take its one decision.
Spec == Init /\ [][Check]_<<witness, hidden, incompatibleParent, phase>>
\* An exhaustive parent cannot accept an absent field.
UnknownFieldRefused == phase = "accept" => witness /= "unknownField"
\* A known field cannot accept an argument outside its input names.
UnknownArgumentRefused == phase = "accept" => witness /= "unknownArgument"
\* An object cannot be selected without subfields.
ObjectChildrenRequired == phase = "accept" => witness /= "missingChildren"
\* A fragment condition must name a composite output type.
CompositeCondition == phase = "accept" => witness /= "nonComposite"
\* A non-composite condition is reported before comparing it with the parent.
CompositeBeforeCompatibility == phase = "incompatible" => witness /= "nonComposite"
\* Anonymous operations must be alone.
AnonymousMustBeAlone == phase = "accept" => witness /= "mixedAnonymous"
\* A non-repeatable directive occurs at most once on one selection.
UniqueDirective == phase = "accept" => witness /= "repeatedDirective"
\* A valid witness cannot be refused just because more metadata is unavailable.
NoFalseRefusal == phase \in {"rejected", "nonComposite", "incompatible"} => witness \in Invalid
==========================================================================
