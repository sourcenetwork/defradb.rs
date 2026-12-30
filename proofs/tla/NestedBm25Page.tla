------------------------- MODULE NestedBm25Page -------------------------
\* A parent asks for one child. A runner adds one field at a time, then ranks
\* the children. The returned child and its points must agree with a full sort.
\* Rust: crates/engine/query/src/runner/query/nested_fulltext.rs apply_scoped_relation_fulltext_top_k, compute_scoped_fulltext_scores, retain_relation_top_k_by_score.
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits.
EXTENDS Naturals, FiniteSets                                      \* Count better hits.
CONSTANTS CutCombined, SkipOffset                                \* Plant one bug per red run.
VARIABLES fields, offset, done, scores, page                     \* The request, work and answer.

Children == 1..3                                                 \* Child numbers give input order.
Name == <<5, 0, 3>>                                              \* Child 1 leads on name.
Content == <<0, 4, 3>>                                           \* Child 2 leads on content.

\* A child's zero-based position counts higher scores and earlier ties.
Rank(points, child) ==                                           \* Sort descending, stably.
    Cardinality({d \in Children :                                \* Count all children ahead.
        points[d] > points[child] \/                             \* Better scores go first.
        (points[d] = points[child] /\ d < child)})               \* Keep input order for ties.

\* The request is a one-row page on a single field or on both fields.
Init ==                                                          \* Nothing has been searched yet.
    /\ fields \in {1, 2}                                         \* Use one or both lists.
    /\ offset \in {0, 1}                                         \* Ask for the first or second child.
    /\ done = 0                                                  \* Count completed searches.
    /\ scores = <<0, 0, 0>>                                      \* Everyone starts at zero.
    /\ page = {}                                                 \* No answer yet.

\* Search one field, possibly returning just its leading hits.
Search ==                                                        \* Advance by one field.
    /\ done < fields                                             \* Only search requested fields.
    /\ LET hits == IF done = 0 THEN Name ELSE Content             \* Read the next field's scores.
           keep == IF SkipOffset THEN 1 ELSE offset + 1          \* Include any rows to be skipped.
           bounded == fields = 1 \/ CutCombined                  \* Only a whole score may be cut.
       IN scores' = [d \in Children |-> scores[d] +              \* Add to every child's running sum.
           (IF bounded /\ Rank(hits, d) >= keep                  \* Was this hit outside the bound?
            THEN 0 ELSE hits[d])]                                \* Dropped hits contribute nothing.
    /\ done' = done + 1                                          \* Move past this field.
    /\ UNCHANGED <<fields, offset, page>>                        \* No answer mid-search.

\* Keep the best offset + 1 children, then skip the first offset of them.
Answer ==                                                        \* Only the last retained row remains.
    /\ done = fields                                             \* Wait for every search.
    /\ page' = {<<d, scores[d]>> : d \in                         \* Return both ID and score.
        {c \in Children : Rank(scores, c) = offset}}             \* Pick the requested position.
    /\ done' = fields + 1                                        \* Record completion even if the answer is empty.
    /\ UNCHANGED <<fields, offset, scores>>                      \* Retain the request and scores.

Finished ==                                                      \* Once answered, stay finished.
    /\ done > fields                                             \* The last step produced a page.
    /\ UNCHANGED <<fields, offset, done, scores, page>>           \* The page cannot change.

Next == Search \/ Answer \/ Finished                             \* No search can be skipped.

\* The chosen row equals the corresponding row computed without any cutoff.
PageMatchesFullRanking ==                                        \* Check both identity and points.
    LET full == [d \in Children |-> Name[d] +                    \* Begin with every name hit.
                    (IF fields = 2 THEN Content[d] ELSE 0)]      \* Include every requested content hit.
    IN done > fields => page = {<<d, full[d]>> : d \in           \* Compare actual and expected answers.
        {c \in Children : Rank(full, c) = offset}}               \* Rank only after adding all hits.
=========================================================================
