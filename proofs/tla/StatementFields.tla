--------------------------- MODULE StatementFields ---------------------------
\* A client prepares an insert with or without an input parameter.
\* It needs every parameter type before binding, but no result columns unless the insert returns values.
\* A bound portal reports the same result shape without repeating the parameter types.
\* Rust: crates/database/pg-compat/src/handler/protocol.rs
\* `on_describe`, `do_describe_statement`
EXTENDS Sequences                                              \* Keep types and messages in wire order.
CONSTANT Fault                                                 \* Change one reply rule for each red check.
VARIABLES phase, params, fields, portal, messages               \* A single Describe and the complete response.
vars == <<phase, params, fields, portal, messages>>             \* Carry all choices through the response.
Init == /\ phase = "start"                                    \* The client has prepared a command.
        /\ params \in {<<>>, <<25>>, <<23,25>>}               \* No inputs, one text value, or two different inputs.
        /\ fields \in {<<>>, <<"name">>}                     \* Only RETURNING supplies a field here.
        /\ portal \in BOOLEAN                                 \* Describe either the statement or its binding.
        /\ messages = <<>>                                    \* No frames sent yet.
Types == IF Fault = "drop" THEN <<>> ELSE params              \* A faulty reply forgets type information.
Prefix == IF (portal /\ Fault # "portal") \/ Fault = "skip"   \* Wrongly repeat or omit the input frame.
          THEN <<>> ELSE <<<<"types", Types>>>>                \* A zero-length type list still has a frame.
Output == IF (fields = <<>> /\ (Fault # "input" \/ params = <<>>)) \/ Fault = "hide" \* A broken rule consults the inputs or hides fields.
          THEN <<"none", <<>>>> ELSE <<"row", fields>>         \* An empty field list must never be sent as a row.
Next == /\ phase = "start" /\ phase' = "done"                 \* Finish one Describe without running the statement.
        /\ UNCHANGED <<params, fields, portal>>                 \* Do not change the request to fit the reply.
        /\ messages' = Append(Prefix, Output)                  \* Result metadata follows the input frame.
\* A statement lists every parameter, but both targets agree on whether rows have fields.
INV_Shape == phase = "done" =>                                 \* Compare both frame order and content.
    messages = Append(IF portal THEN <<>> ELSE <<<<"types", params>>>>, \* No parameter frame on a portal.
                      IF fields = <<>> THEN <<"none", <<>>>>   \* A command sends NoData with an empty body.
                      ELSE <<"row", fields>>)                  \* Only output columns create a row description.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
