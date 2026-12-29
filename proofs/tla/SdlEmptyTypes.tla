----------------------- MODULE SdlEmptyTypes -----------------------
\* The reader walks past lookalike definitions in text and nested data.
\* It must mark only the real empty definitions, including adjacent ones.
\* crates/engine/query/src/sdl_parse/prescan.rs: preprocess_empty_types.
EXTENDS Naturals, Sequences                                      \* Count positions in a list.
CONSTANT Bug                                                      \* Each red run breaks one rule.
VARIABLES pos, mode, depth, marks                                  \* Next token, text kind, nesting, edits.
vars == <<pos, mode, depth, marks>>                                \* All of the reader's memory.
\* Each empty token stands for a whole matching header and empty body.
Input == <<"quote", "empty", "escapedQuote", "empty", "open", "quote", \* The unmatched brace is string content.
           "block", "empty", "escapedBlock", "empty", "block",     \* A block including escaped triple quotes.
           "hash", "empty", "quote", "lineEnd",                   \* A comment with an unmatched quote.
           "open", "empty", "open", "close", "empty", "close",     \* Lookalikes before and after an inner body.
           "empty", "empty">>                                     \* Two real definitions finish the file.
Real == {Len(Input) - 1, Len(Input)}                               \* Only the final two positions should change.
Init == /\ pos = 1                                                \* Start at the first token.
        /\ mode = "code"                                         \* No quote or comment is open.
        /\ depth = 0                                              \* Nothing surrounds the reader.
        /\ marks = {}                                             \* No edits yet.
\* A delimiter changes what counts as code only in its own context.
NextMode(t) == CASE mode = "code" ->                               \* In code we may enter any protected region.
                       CASE t = "quote" /\ Bug # "Quote" -> "quote" \* A single quote starts a string.
                         [] t = "block" /\ Bug # "Block" -> "block" \* Three quotes start a block.
                         [] t = "hash" /\ Bug # "Comment" -> "comment" \* A hash starts a comment.
                         [] OTHER -> mode                          \* Otherwise keep reading code.
                 [] mode = "comment" -> IF t = "lineEnd" /\ Bug # "LineEnd" THEN "code" ELSE mode \* Newline ends the comment.
                 [] mode = "quote" -> IF (t = "quote" /\ Bug # "QuoteEnd") \/ \* A closing quote resumes code.
                                         (Bug = "Escape" /\ t = "escapedQuote") THEN "code" ELSE mode \* Escapes do not end strings.
                 [] OTHER -> IF (t = "block" /\ Bug # "BlockEnd") \/ \* A closing triple quote resumes code.
                                (Bug = "BlockEscape" /\ t = "escapedBlock") THEN "code" ELSE mode \* Escaped triples stay in the block.
\* Only punctuation outside strings and comments can change the nesting level.
NextDepth(t) == IF mode # "code" /\ Bug # "TextBrace" THEN depth    \* Protected braces are only text.
                ELSE CASE t = "open" /\ Bug # "Open" -> depth + 1   \* Enter a body or argument list.
                       [] t = "close" /\ Bug # "Close" -> depth - 1 \* Return to the enclosing level.
                       [] OTHER -> depth                           \* Other tokens leave the level alone.
Step == /\ pos <= Len(Input)                                       \* A token remains.
        /\ LET t == Input[pos] IN                                  \* Read just this token.
           /\ mode' = NextMode(t)                                  \* Remember whether text continues.
           /\ depth' = NextDepth(t)                                \* Check the brace in its original context.
           /\ marks' = IF t = "empty" /\ mode = "code"             \* Only consider empty bodies in code.
                          /\ (depth = 0 \/ Bug = "Nested")         \* Require a top-level definition.
                          /\ Bug # "Skip"                          \* Do not disable real insertions.
                       THEN marks \cup {pos} ELSE marks            \* Keep all earlier edits too.
        /\ pos' = pos + 1                                          \* Never reread a token.
Spec == Init /\ [][Step]_vars                                      \* Follow the reader to the end.
\* No edit can be made inside a string, comment or nested data.
INV_TextIntact == marks \subseteq Real                             \* Every marked position is real.
\* Every real definition already passed must have received its field.
INV_RealPatched == {i \in Real : i < pos} \subseteq marks          \* Neither adjacent definition was skipped.
===================================================================
