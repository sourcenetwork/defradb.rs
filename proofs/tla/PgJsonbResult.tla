---- MODULE PgJsonbResult ----
\* A client asks for one field. The bridge sees the declared column type and
\* the document value. It must not turn a string into a number, send a SQL
\* abbreviation to a JSON reader, or fill a missing cell with JSON text.
\* Rust: crates/database/pg-compat/src/encode.rs encode_value
CONSTANT Mode  \* A RED run changes one decision while keeping the same client.
VARIABLES column, value, sent  \* Pick the column and its input, then observe the cell.

Strings == {"digits", "word", "quote"}  \* These strings need quoting, including the quote itself.
Flags == {"yes", "no"}  \* Both truth values have short SQL spellings.
Absent == {"missing", "null"}  \* Neither has a SQL payload.
Present == Strings \cup Flags \cup {"number", "array", "object"}  \* Every non-null JSON shape.

Init == /\ column \in {"jsonb", "text", "bool"}  \* Use a real declared type.
        /\ value \in Absent \cup (CASE column = "text" -> Strings  \* TEXT holds ordinary strings.
                                   [] column = "bool" -> Flags  \* BOOL holds ordinary Booleans.
                                   [] OTHER -> Present)  \* JSONB accepts all the shapes.
        /\ sent = "pending"  \* The row has not yet been written.

Raw == CASE value = "digits" -> "123"  \* A SQL string can look like a number.
         [] value = "word" -> "hello"  \* A bare word need not be JSON at all.
         [] value = "quote" -> "\""  \* A quote in SQL text is a single character.
         [] value = "yes" -> "t"  \* SQL true is short.
         [] value = "no" -> "f"  \* SQL false is short too.

Json == CASE value = "digits" -> "\"123\""  \* Preserve the string boundary around digits.
          [] value = "word" -> "\"hello\""  \* Ordinary words also need quotes.
          [] value = "quote" -> "\"\\\"\""  \* Escape the quote before surrounding it.
          [] value = "yes" -> "true"  \* Use the full word for true.
          [] value = "no" -> "false"  \* Use the full word for false.
          [] value = "number" -> "123"  \* Digits here are a number.
          [] value = "array" -> "[null]"  \* A nested null stays inside its array.
          [] value = "object" -> "{}"  \* Objects retain braces, not surrounding quotes.

Encode == CASE value \in Absent -> IF Mode = value THEN "null" ELSE "SQL NULL"  \* Missing and null win before type dispatch.
            [] column # "jsonb" /\ value \in Present -> IF Mode = column THEN Json ELSE Raw  \* Keep native TEXT and BOOL separate.
            [] column = "jsonb" /\ Mode = "string" /\ value \in Strings -> Raw  \* Mutant: drop the string quotes.
            [] column = "jsonb" /\ Mode = "boolean" /\ value \in Flags -> Raw  \* Mutant: send SQL abbreviations.
            [] column = "jsonb" /\ Mode = "escape" /\ value = "quote" -> "\"\"\""  \* Mutant: quote without escaping.
            [] Mode = "number" /\ value = "number" -> "\"123\""  \* Mutant: quote a number.
            [] Mode = "array" /\ value = "array" -> "\"[null]\""  \* Mutant: quote a whole array.
            [] Mode = "object" /\ value = "object" -> "\"{}\""  \* Mutant: quote a whole object.
            [] OTHER -> Json  \* Every non-null JSONB field uses the whole JSON value.

Next == /\ UNCHANGED <<column, value>>  \* Use that same input when the bridge replies.
        /\ sent' = Encode  \* Write once; the resulting state then stays fixed.

Parse == CASE sent = "\"123\"" -> "digits"  \* The client recognizes quoted digits as a string.
           [] sent = "\"hello\"" -> "word"  \* The word must also have quotes.
           [] sent = "\"\\\"\"" -> "quote"  \* Read the escaped quotation mark once.
           [] sent = "true" -> "yes"  \* Read a JSON true.
           [] sent = "false" -> "no"  \* Read a JSON false.
           [] sent = "123" -> "number"  \* Unquoted digits cannot recover a string.
           [] sent = "[null]" -> "array"  \* A quoted array would not match.
           [] sent = "{}" -> "object"  \* A quoted object would not match.
           [] OTHER -> "invalid"  \* In particular, neither t nor f parses.

\* A JSON reader must recover the same type and value after one parse.
INV_Json == (sent # "pending" /\ column = "jsonb" /\ value \in Present) => Parse = value  \* Compare against the original input.
\* Only missing and null fields may be sent without a payload.
INV_Null == sent # "pending" => ((sent = "SQL NULL") <=> (value \in Absent))  \* Check both directions.
\* Ordinary text and Boolean columns must keep their native spellings.
INV_Native == (sent # "pending" /\ column # "jsonb" /\ value \in Present) => sent = Raw  \* Do not leak JSON quoting into SQL.
====
