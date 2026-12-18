-------------------------- MODULE PgCatalogPlan --------------------------
\* A client prepares SQL, asks what columns it returns, then executes it
\* twice with different limits. A word in a comment cannot turn a user's
\* table into a catalog table. Unsupported catalog SQL must be refused.
\* The columns come from the plan even if the first execution has no rows.
\* This model starts from one classification and varies only valid limits.
\* It does not prove that raw statement lowering and concrete portal lowering
\* agree, or that substitution rejects invalid bindings. Wire tests exercise
\* those boundaries in handler/protocol.rs do_describe_portal and do_query.
\* Rust: crates/database/pg-compat/src/bridge/catalog.rs catalog_statement,
\* CatalogPlan::schema and CatalogPlan::apply; handler/execute.rs execute_sql.
EXTENDS Naturals, Sequences                              \* Count rows and keep a list of answers.
CONSTANT Mode                                            \* Each red run plants one specific mistake.
VARIABLES shape, plan, header, replies                   \* Remember the request, decision, labels and answers.
VARIABLES fields, aliases, tables, bare, described, executed, relation \* Save schema, spelling and replies.
BindingVars == <<fields, aliases, tables, bare, described, executed, relation>> \* All binding state.
vars == <<shape, plan, header, replies>>                 \* The routing steps update only this part.

\* Start with a user query, an unsupported request, or a supported metadata read.
Init == /\ shape \in {"UserWithCatalogText", "Unsupported", "Metadata"} \* Explore each shape.
        /\ plan = "None" /\ header = <<>> /\ replies = <<>> \* No decisions or answers yet.

\* Choose the correct route from the parsed shape, not the spelling of the SQL.
Route == CASE shape = "UserWithCatalogText" -> "User"    \* A comment is not a table reference.
           [] shape = "Unsupported" -> "Refuse"          \* Never guess how to execute a missing plan.
           [] OTHER -> "Catalog"                         \* This request has a plan.

\* Prepare once, optionally planting a routing mistake for a red run.
Prepare == /\ plan = "None"                              \* Do not change a prior decision.
           /\ plan' = IF (Mode = "Text" /\ Route = "User") \* Wrongly match text in a user query,
                         \/ (Mode = "Accept" /\ Route = "Refuse") \* or accept unsupported SQL.
                      THEN "Catalog" ELSE Route          \* Otherwise use the correct decision.
           /\ UNCHANGED <<shape, header, replies>>       \* Preparation sends no rows or labels.

Columns == <<"oid", "typname">>                          \* SELECT * on pg_type expands to these labels.
\* Describe only a planned catalog statement, never an unsupported one.
Describe == /\ (plan = "Catalog" \/ (Mode = "Describe" /\ plan = "Refuse")) \* A broken Describe invents labels after refusal.
            /\ header = <<>>                             \* Only the first description is needed.
            /\ header' = Columns                         \* Never infer the header from rows.
            /\ UNCHANGED <<shape, plan, replies>>        \* No execution has happened yet.

\* Execute twice with different parameter values and save each response.
Execute == /\ header # <<>> /\ Len(replies) < 2           \* Wait for Describe and stop after two replies.
           /\ LET limit == Len(replies)                  \* First LIMIT 0, then LIMIT 1.
                  count == IF Mode = "Reuse" THEN 0 ELSE limit \* A stale binding gives zero twice.
                  slots == IF Mode = "Empty" /\ count = 0 THEN <<>> ELSE Columns \* A broken empty reply drops labels.
              IN replies' = Append(replies, <<slots, count>>) \* Record labels and number of rows.
           /\ UNCHANGED <<shape, plan, header>>          \* Executing cannot rewrite the description.

Next == Prepare \/ Describe \/ Execute                    \* One client action advances the protocol.
Spec == Init /\ fields = {} /\ aliases = {} /\ tables = {} /\ bare = FALSE \* No filter during routing.
             /\ described = "" /\ executed = "" /\ relation = "" \* Binding stays idle.
             /\ [][Next /\ UNCHANGED BindingVars]_<<vars, BindingVars>> \* Route, describe or execute.
\* A catalog word in a user query must never change its destination.
INV_User == shape = "UserWithCatalogText" => plan \in {"None", "User"} \* It is pending or ordinary SQL.
\* An unsupported statement cannot acquire a plan or a catalog description.
INV_Refusal == shape = "Unsupported" => (plan \in {"None", "Refuse"} /\ header = <<>>) \* It stays undescribed.
\* Every response has the described labels, even with no rows.
INV_Columns == \A i \in DOMAIN replies : replies[i][1] = header \* The first part holds the labels.
\* Each execution uses its own bound limit, not the previous one.
INV_Limit == \A i \in DOMAIN replies : replies[i][2] = i - 1 \* Reply numbers start at one; the limits are zero then one.
\* A client describes a JOIN filter and then runs it. Both must resolve each name
\* using the full schema before choosing type hints, even if no rows exist.
\* Rust: handler/query_join/predicate.rs hints, query_join/bind.rs qualified_source,
\* unqualified_source and resolve_field; bridge/params.rs parameter_literal.
\* This second specification uses two input slots and one identifier at a time.
Slots == {"Left", "Right"}                               \* Left and right input occurrences.
BindingInit == /\ fields \in SUBSET Slots                 \* Which inputs have the requested field?
               /\ aliases \in SUBSET Slots                \* Which aliases match the qualifier?
               /\ tables \in SUBSET Slots                 \* Which collection names match it?
               /\ bare \in BOOLEAN                        \* A bare name has no qualifier.
               /\ described = "Pending" /\ executed = "Pending" \* Neither operation has run.
               /\ relation = "Pending"                    \* The numeric-looking table name is unbound.
Owners == IF bare THEN fields ELSE IF aliases # {} THEN aliases ELSE tables \* Only bare names search by field.
Resolve(candidates) == CASE candidates = Slots -> "Ambiguous" \* Never guess between two matches.
                         [] candidates = {} /\ ~bare -> "NoTable" \* A qualifier must name an input.
                         [] candidates \cap fields = {} -> "NoField" \* A chosen table must own the column.
                         [] OTHER -> CHOOSE i \in candidates : TRUE \* Only one owner remains.
DescribeName == /\ described = "Pending"                  \* Describe the name once.
                /\ described' = Resolve(IF Mode = "Alias" /\ ~bare THEN tables ELSE Owners) \* Red ignores aliases.
                /\ UNCHANGED <<fields, aliases, tables, bare, executed, relation>> \* No rows are read.
ExecuteName == /\ described # "Pending" /\ executed = "Pending" \* Bind after Describe.
               /\ executed' = Resolve(IF Mode = "Hints" THEN Owners \cap {"Left"} ELSE Owners) \* Red drops unhinted slot 2.
               /\ relation' = IF Mode = "Number" THEN "Numeric" ELSE "123" \* A regclass name stays text.
               /\ UNCHANGED <<fields, aliases, tables, bare, described>> \* The schema stays fixed.
BindingSpec == BindingInit /\ shape = "" /\ plan = "" /\ header = <<>> /\ replies = <<>> \* Routing stays idle.
                           /\ [][(DescribeName \/ ExecuteName) /\ UNCHANGED vars]_<<vars, BindingVars>> \* Either step may wait.
\* Describe must honor aliases before collection names.
INV_Alias == described # "Pending" => described = Resolve(Owners) \* No alias may be skipped.
\* Both phases must reject a duplicate even if one field has no type hint.
INV_Hints == executed # "Pending" => (executed = described /\ (Owners = Slots => executed = "Ambiguous")) \* No guessing.
\* A numeric-looking table name must not turn into a numeric literal.
INV_Regclass == executed # "Pending" => relation = "123" \* Keep the bound string.
=============================================================================
