---- MODULE PgGroupKeys ----
\* A client receives a column type before any group rows. An empty query
\* still has a type, and two different prices must never both arrive as zero.
\* Rust: crates/database/pg-compat/src/handler/query_aggregate.rs,
\* handle_group_by and encode_grouped_response; src/encode.rs, encode_value.
EXTENDS Naturals, Sequences
CONSTANT Mode                 \* Normal encoding or one broken rule.
VARIABLES kind, keys, liveKind, label

\* Strings stand for already computed scalars, not floating point arithmetic.
Samples == [float |-> <<"1.25", "2.5">>, integer |-> <<"7">>, bool |-> <<"t", "f">>]
\* Ordinary projection assigns these PostgreSQL types to the three kinds.
Types == [float |-> "FLOAT8", integer |-> "INT8", bool |-> "BOOL"]

\* Try every kind with no rows, an absent value, or distinct present keys.
Init == /\ kind \in DOMAIN Samples
        /\ keys \in {<<>>, <<"NULL">>, Samples[kind]}
        /\ label \in {"source", "alias"}
        /\ liveKind \in DOMAIN Samples  \* Replacement after BEGIN may change the type.
Next == UNCHANGED <<kind, keys, liveKind, label>>

\* Build the header before encoding any rows.
Header == CASE Mode = "text" \/ (Mode = "infer" /\ Len(keys) = 0) -> "TEXT"
            [] Mode = "live" -> Types[liveKind]
            [] OTHER -> Types[kind]  \* Resolve the source on the rows' snapshot.
OutputName == IF Mode = "ignoreAlias" THEN "source" ELSE label

\* Write a single key as a nullable PostgreSQL text-format field.
Write(key) == CASE Mode = "readAlias" /\ label # "source" -> "NULL"
                 [] key = "NULL" -> "NULL"  \* Stand-in for a null wire field.
                 [] Header = "FLOAT8" /\ Mode = "integer" -> "0"  \* Failed integer conversion.
                 [] OTHER -> key           \* The ordinary scalar round trip.
\* Emit exactly one field per input group, in the same order.
Values == [i \in DOMAIN keys |-> Write(keys[i])]

\* The client sees the projection type even if no group survives.
INV_SchemaType == Header = Types[kind]
INV_OutputName == OutputName = label
\* Each decoded value is the key of its own group.
INV_KeyValues == Values = keys
====
