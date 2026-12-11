---- MODULE FloatJsonBoundary ----
\* A client selects a finite Float. The server chooses a JSON number spelling
\* that must not turn 2^63 into the signed maximum or remove a zero's sign.
\* Rust owner: crates/building-blocks/document/src/encoding.rs (float64_to_json).
\* Inputs are the finite whole values at the conversion boundary and both zeros.
EXTENDS Integers

\* Each RED case restores an old mistake or omits one signed narrowing bound.
CONSTANTS ExactBoundary, KeepSign, CheckLowerBound, CheckUpperBound

\* TLC's integers cannot hold 2^63; ranks preserve the order of the test points.
\* Rank 3 stands for 2^63; rank 2 is i64::MAX, which is not a binary64 input.
\* Rank 1 is the binary64 predecessor, 2^63 - 1024, not i64::MAX.
Edge == 3
\* Each input carries its rank and whether it is the separately spelled -0.0.
Whole(n) == [value |-> n, negativeZero |-> FALSE]
\* Negative zero needs a separate flag because its mathematical value is zero.
NegZero == [value |-> 0, negativeZero |-> TRUE]
\* These are the points where representation can change, plus a positive zero.
Inputs == {Whole(-Edge - 1), Whole(-Edge), Whole(0), NegZero,
           Whole(Edge - 2), Whole(Edge), Whole(Edge + 1)}

\* The answer records both the selected JSON form and the number it carries.
Token(form, n) == [form |-> form, value |-> n]
\* Saturation at the old upper comparison changed 2^63 to 2^63 - 1.
\* When the sign switch is off, negative zero becomes ordinary integer zero.
\* Each signed bound can be omitted independently after the exact unsigned case.
Render(f) ==
    IF f = Whole(Edge)
    THEN IF ExactBoundary THEN Token("unsigned", Edge) ELSE Token("signed", Edge - 1)
    ELSE IF f.negativeZero /\ KeepSign
    THEN Token("negative zero", 0)
    ELSE IF (~CheckLowerBound \/ -Edge <= f.value)
            /\ (~CheckUpperBound \/ f.value < Edge)
    THEN Token("signed", f.value)
    ELSE Token("float", f.value)

\* TLC chooses one client input and records the first answer to it.
VARIABLES input, output
\* The empty spelling marks a request not yet answered.
Init == /\ input \in Inputs
        /\ output = Token("not rendered", 0)
\* Once the answer has been written, the state does not change again.
Next == /\ output.form = "not rendered"
        /\ output' = Render(input)
        /\ UNCHANGED input
\* These are the initialization and rendering steps TLC explores.
Spec == Init /\ [][Next]_<<input, output>>

\* Every answer preserves its numerical magnitude.
INV_ExactValue == output.form # "not rendered" => output.value = input.value
\* Once written, 2^63 uses the exact unsigned decimal spelling.
INV_UnsignedBoundary == (output.form # "not rendered" /\ input = Whole(Edge))
                       => output = Token("unsigned", Edge)
\* Once written, negative zero still has a negative sign.
INV_SignedZero == (output.form # "not rendered" /\ input.negativeZero)
                  => output = Token("negative zero", 0)
\* A whole number takes the signed integer path exactly within its range,
\* except that negative zero is not eligible for integer rendering.
INV_SignedRange == (output.form # "not rendered" /\ ~input.negativeZero)
                    => ((output.form = "signed")
                        <=> (-Edge <= input.value /\ input.value < Edge))
====
