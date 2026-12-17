---- MODULE PgWirePreparedArity ----
\* Parse must reject bad numbers or save one count for Describe and Bind.
\* A client can ask for the count before sending values. Only an exact set
\* of values may pass Bind, and only real parameters may be substituted.
\* We start with classified occurrences, not SQL bytes. We check which text
\* Execute would replace, not how it quotes values or runs the resulting SQL.
\* Both wire counts include unused slots; a bound null is still one value.
\*
\* crates/database/pg-compat/src/bridge/params.rs:
\*   parameter_spans classifies occurrences, parameter_number checks numbers,
\*   count_params finds the highest, and substitute_params replaces the spans.
\* crates/database/pg-compat/src/handler/protocol.rs:
\*   DefraQueryParser::parse_sql saves PreparedSql::arity. get_parameter_types
\*   supplies DefraQueryHandler::do_describe_statement with that many types.
\*   DefraQueryHandler::on_bind checks the count before creating a portal;
\*   DefraQueryHandler::do_query substitutes the admitted values.
EXTENDS Integers, Sequences  \* We use whole numbers and lists of occurrences.

\* The RED runs turn off one protection at a time.
CONSTANTS CheckedConversion,  \* Refuse a number too large for the wire.
          UseDeclared,        \* Keep even the declared slots the SQL never uses.
          DescribePrepared,   \* Report the saved count instead of rescanning.
          AdmissionRule,      \* Decide whether Bind needs exactly that many values.
          LexicalSubstitution \* Ignore lookalikes when applying bound values.

Capacity == 65535  \* The largest count in an unsigned two-byte field.
WireCounts == {0, 1, 2, Capacity}  \* Sample both ends and two small counts.
CandidateNumbers == WireCounts \cup {Capacity + 1}  \* Also try one too large.
Occurrence == [context : {"parameter", "value", "comment", "identifier"}, \* Where a number appears.
               number : CandidateNumbers]  \* The digits after its dollar sign.
Statements == UNION {[1..n -> Occurrence] : n \in 0..2}  \* Include empty lists, repeats and gaps.
NoCount == -1  \* Distinguish a missing count from a real count of zero.

\* Track one client's choices and what the server has done with them.
VARIABLES declared, occurrences, phase, prepared, described, supplied, admitted
vars == <<declared, occurrences, phase, prepared, described, supplied, admitted>>  \* One whole state.

\* Start with a Parse request and no responses yet.
Init ==
    /\ declared \in WireCounts     \* The client's list of types has this length.
    /\ occurrences \in Statements  \* Pick the dollar-number occurrences in the SQL.
    /\ phase = "parse"             \* Parse comes first.
    /\ prepared = NoCount          \* No statement exists yet.
    /\ described = NoCount         \* No count has been reported.
    /\ supplied = NoCount          \* The client has sent no Bind.
    /\ admitted = FALSE            \* No Bind has passed.

\* Keep the location of every placeholder, including repeated uses of a slot.
ParameterIndices == {i \in DOMAIN occurrences : occurrences[i].context = "parameter"}
\* Counting cares about slot numbers, not the locations or their multiplicity.
Positions == {occurrences[i].number : i \in ParameterIndices}
\* Pick the count at least as large as every other count in this nonempty set.
Maximum(counts) == CHOOSE n \in counts : \A m \in counts : m <= n

\* A positional number must fit and is never zero.
Convert(n) ==
    CASE n = 0 -> NoCount           \* The first slot is one.
      [] n <= Capacity -> n         \* A valid position keeps its number.
      [] CheckedConversion -> NoCount  \* Reject overflow.
      [] OTHER -> n % (Capacity + 1)   \* The broken conversion wraps around.

\* A single invalid position spoils the entire statement.
Highest ==
    LET converted == {Convert(n) : n \in Positions}  \* Check every real position.
    IN IF NoCount \in converted THEN NoCount ELSE Maximum(converted \cup {0})  \* Empty SQL contributes zero.

\* Reject the request or save the larger of the declared and inferred counts.
Parse ==
    /\ phase = "parse"              \* Only the initial request can prepare a statement.
    /\ IF Highest = NoCount         \* Did a position fail conversion?
       THEN /\ prepared' = NoCount  \* Do not install a statement.
            /\ phase' = "done"     \* This request cannot be described or bound.
       ELSE /\ prepared' = IF UseDeclared THEN Maximum({declared, Highest}) ELSE Highest  \* RED forgets declarations.
            /\ phase' = "ready"    \* The client may now Describe or Bind.
    /\ UNCHANGED <<declared, occurrences, described, supplied, admitted>>  \* No other messages yet.

\* The client may ask once how many values the server expects.
Describe ==
    /\ phase = "ready"          \* Only a prepared statement can answer.
    /\ described = NoCount      \* A second Describe adds no new case.
    /\ described' = IF DescribePrepared THEN prepared ELSE Highest  \* RED looks only at the SQL.
    /\ UNCHANGED <<declared, occurrences, phase, prepared, supplied, admitted>>  \* Describe only observes.

\* Compare the Bind count with the saved count.
Allows(count) ==
    CASE AdmissionRule = "at-least" -> count >= prepared  \* RED permits extra values.
      [] AdmissionRule = "at-most" -> count <= prepared   \* RED permits missing values.
      [] AdmissionRule = "exact" -> count = prepared      \* Neither mismatch is allowed.

\* Try a Bind with or without a preceding Describe.
Bind ==
    /\ phase = "ready"              \* Parse must have succeeded.
    /\ supplied' \in WireCounts     \* Pick a number of values, including nulls.
    /\ admitted' = Allows(supplied')  \* Record whether the count passes.
    /\ phase' = "done"             \* One Bind settles the decision.
    /\ UNCHANGED <<declared, occurrences, prepared, described>>  \* No change to the statement.

\* Which occurrences would Execute replace using the supplied values?
Replaced ==
    LET candidates == IF LexicalSubstitution THEN ParameterIndices ELSE DOMAIN occurrences  \* RED scans raw text.
    IN {i \in candidates : occurrences[i].number \in 1..supplied}  \* Only a slot with a value can be replaced.

Next == Parse \/ Describe \/ Bind  \* Take any message allowed in the current phase.
Spec == Init /\ [][Next]_vars     \* Start fresh, then take messages or wait.

\* All recorded answers and counts must stay in their expected ranges.
TypeOK ==
    /\ phase \in {"parse", "ready", "done"}  \* One of the three protocol stages.
    /\ prepared \in WireCounts \cup {NoCount}  \* A saved count or none.
    /\ described \in WireCounts \cup {NoCount}  \* A reported count or none.
    /\ supplied \in WireCounts \cup {NoCount}  \* A client's count or none.
    /\ admitted \in BOOLEAN  \* The Bind decision is yes or no.

\* Parse succeeds exactly when every real position fits the wire and is positive.
INV_CheckedConversion ==
    phase # "parse" =>  \* Check after Parse has answered.
        ((prepared # NoCount) <=> (\A n \in Positions : n \in 1..Capacity))  \* Compare with the original numbers.

\* The saved count fits the wire and covers exactly the declared or referenced slots.
INV_ResolvedArity ==
    prepared # NoCount =>  \* Check every successful Parse.
        /\ prepared \in 0..Capacity  \* The count itself may be zero.
        /\ prepared = Maximum(Positions \cup {declared})  \* Keep trailing declarations as well as gaps.

\* Whenever Describe answers, it reports the count Parse saved.
INV_DescribeArity == described # NoCount => described = prepared

\* Bind passes precisely when it supplies as many values as Parse required.
INV_ExactBind ==
    admitted <=> (supplied # NoCount /\ supplied = prepared)  \* A missing Bind is not a zero-length Bind.

\* A successful Bind lets Execute replace every real placeholder and no lookalikes.
INV_Substitution == admitted => Replaced = ParameterIndices
====
