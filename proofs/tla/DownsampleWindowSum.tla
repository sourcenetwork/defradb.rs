---- MODULE DownsampleWindowSum ----
\* One closed window gathers integer samples in commit order. The running
\* sum must survive leaving and re-entering the source integers' range.
\* Only closing the window asks a destination to store the sum.
\* Rust: crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows,
\* crates/database/db/src/downsample/types.rs WindowSum::add and WindowSum::to_value,
\* crates/database/db/src/downsample/parse.rs numeric_value_to_normal_value.
EXTENDS Integers, Sequences

\* A tiny signed range exercises both i64 endpoints without using large TLC numbers.
Min == -4
Max == 3
\* The mutation picks one broken step; "None" follows the real path.
CONSTANT Mutation
\* Keep the input history, its modeled accumulator, the destination, and its result.
VARIABLES samples, total, target, result
vars == <<samples, total, target, result>>

\* The exact sum of the history is the reference, independent of the accumulator.
RECURSIVE ExactSum(_)
ExactSum(xs) == IF Len(xs) = 0 THEN 0 ELSE Head(xs) + ExactSum(Tail(xs))

\* The integer destination can store both endpoints and everything between.
Fits(n) == Min <= n /\ n <= Max
\* The Float tag carries the integer operand of the final cast, not its IEEE bits.
Disposition(n, dest) ==
    IF dest = "Float" THEN <<"Float", n>>
    ELSE IF Fits(n) THEN <<"Int", n>> ELSE <<"Refused", 0>>

\* Each window begins empty, with one of the two target field types.
Init == /\ samples = <<>>
        /\ total = 0
        /\ target \in {"Int", "Float"}
        /\ result = <<"Open", 0>>

\* Three samples suffice to cross a bound and then cancel back into range.
\* Broken narrow addition either wraps or reports refusal before the window closes.
AppendSample ==
    /\ result = <<"Open", 0>> /\ Len(samples) < 3
    /\ \E sample \in Min..Max:
        /\ samples' = Append(samples, sample)
        /\ LET next == total + sample IN
           /\ total' = IF Mutation = "WrapPrefix" THEN Min + ((next - Min) % (Max - Min + 1))
                       ELSE next
           /\ result' = IF Mutation = "RefuseWidePrefix" /\ ~Fits(next)
                        THEN <<"RefusedPrefix", 0>> ELSE result
    /\ UNCHANGED target

\* Finalize the completed sum as Int if it fits or as a cast operand otherwise.
Finalize(n) == IF Fits(n) THEN <<"Int", n>> ELSE <<"Float", n>>
\* A Float destination casts either kind; an Int destination accepts only Int.
Store(value, dest) ==
    IF dest = "Float" /\ ~(Mutation = "RejectWideFloat" /\ value[1] = "Float")
    THEN <<"Float", value[2]>>
    ELSE IF dest = "Int" /\ (value[1] = "Int" \/ Mutation = "AcceptWideInt")
         THEN <<"Int", value[2]>>
         ELSE <<"Refused", 0>>

\* Closing a nonempty window converts the full sum once. Broken writers either
\* silently accept a wide Int or refuse the same value for a Float field.
Close ==
    /\ result = <<"Open", 0>> /\ Len(samples) > 0
    /\ result' = Store(Finalize(total), target)
    /\ UNCHANGED <<samples, total, target>>

\* A closed window is settled and has no remaining work.
Settled == result # <<"Open", 0>> /\ UNCHANGED vars
\* Gather samples, close once, then remain in the settled state.
Spec == Init /\ [][AppendSample \/ Close \/ Settled]_vars

\* Every prefix is exact, including those outside the destination's integer range.
ExactPrefix == total = ExactSum(samples)
\* An out-of-range intermediate total cannot refuse a still-open window.
NoEarlyRefusal == result[1] # "RefusedPrefix"
\* A closed window's disposition depends only on its exact final sum and target type.
FinalDisposition == result = <<"Open", 0>> \/ result = Disposition(ExactSum(samples), target)
====
