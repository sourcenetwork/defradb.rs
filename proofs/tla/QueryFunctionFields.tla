---- MODULE QueryFunctionFields ----
\* The story, in plain words.
\*
\* A query may select a virtual field computed by a registered WASM transform.
\* The query reads the stored document, runs the transform, and returns the
\* computed value in memory. It must not change the stored document, and it
\* must not answer with a computed value unless the transform is registered.
\*
\* Who acts: a writer changes a stored value, a registration step makes the
\* transform available, and a reader asks for the computed field.
\*
\* What must never happen:
\*   1. a query answers with a function value before the transform is known -
\*      INV_TransformBeforeValue;
\*   2. a query changes the stored value - INV_ReadNoWrite;
\*   3. one run answers the same function request with two values -
\*      INV_Deterministic.
\*
\* The guard is `RequireTransform`: Query may compute only while the transform
\* is registered. Its RED configuration turns that guard off and must violate
\* INV_TransformBeforeValue.
\*
\* Rust: crates/database/db/src/read/lensed/functions.rs
\* apply_function_fields; crates/database/db/src/read/lensed/fetcher/migration.rs
\* process_document; crates/database/db/src/read/lensed/autocommit/migration.rs
\* process_document.
EXTENDS Naturals

CONSTANTS
  StoredValues,      \* the values a stored document may hold
  FunctionValue,     \* the transform's deterministic output
  None,              \* stands for "no answer yet"
  MaxSteps,          \* how many steps a run takes (bounds TLC)
  RequireTransform   \* TRUE: queries compute only after registration

VARIABLES
  registered, \* TRUE once the transform is known
  stored,     \* the stored document value
  answer,     \* the function-field answer, or None before a query
  readWrote,  \* TRUE if a query changed the stored value
  steps       \* how many steps have run

vars == <<registered, stored, answer, readWrote, steps>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ registered \in BOOLEAN
  /\ stored \in StoredValues
  /\ answer \in StoredValues \cup {FunctionValue, None}
  /\ readWrote \in BOOLEAN
  /\ steps \in 0..MaxSteps

\* Nothing is registered, some document is stored, and no query answered yet.
Init ==
  /\ registered = FALSE
  /\ stored \in StoredValues
  /\ answer = None
  /\ readWrote = FALSE
  /\ steps = 0

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* Registration makes the transform available and touches nothing else.
Register ==
  /\ Step
  /\ registered' = TRUE
  /\ UNCHANGED <<stored, answer, readWrote>>

\* A writer changes the stored value; this is not a read side effect.
Write(v) ==
  /\ Step
  /\ v \in StoredValues
  /\ stored' = v
  /\ UNCHANGED <<registered, answer, readWrote>>

\* A query computes only when its guard permits it. It never writes storage.
Query ==
  /\ Step
  /\ registered \/ ~RequireTransform
  /\ answer' = FunctionValue
  /\ readWrote' = (readWrote \/ FALSE)
  /\ UNCHANGED <<registered, stored>>

Next ==
  \/ Register
  \/ \E v \in StoredValues : Write(v)
  \/ Query

Spec == Init /\ [][Next]_vars

\* A computed answer exists only after the transform is registered.
INV_TransformBeforeValue == answer = FunctionValue => registered

\* A query never changed the stored document.
INV_ReadNoWrite == ~readWrote

\* A query has at most the one deterministic function value.
INV_Deterministic == answer \in {None, FunctionValue}

====
