/-!
A SQL client requests distinct projected rows from a collection.
Offsets can spell the same instant, but spelling matters for ordinary text.
Never drop a later instant, merge unequal tuples or return two copies of a null.

Rust: crates/database/pg-compat/src/handler/query_distinct.rs
`handle_distinct`, `distinct_rows`
Rust: crates/database/pg-compat/src/encode.rs
`resolve_fields`, `encode_rows`
-/
namespace PgDistinctInstant -- A SQL client requests distinct projected rows from a collection.

def instant (localTime offset : Int) : Int := localTime - offset -- Remove the displayed offset to obtain a common time.

-- Moving the clock and its offset together must preserve a timestamp key.
theorem shifted (clock offset delta : Int) : -- Include both east and west offsets.
    instant (clock + delta) (offset + delta) = instant clock offset := by -- The two representations denote one instant.
  unfold instant -- Expose subtraction from the displayed time.
  omega -- The same adjustment occurs on both sides of the subtraction.

-- A change to the instant cannot disappear with the offset.
theorem later (clock offset delta : Int) (h : 0 < delta) : -- A later instant is a different row.
    instant clock offset ≠ instant (clock + delta) offset := by -- The offset does not change here.
  unfold instant -- Compare in a common time basis.
  omega -- A strictly positive difference survives normalization.

-- Other projected values remain part of the comparison, including nulls.
theorem tuple (time : Option Int) (left right : Option String) (h : left ≠ right) : -- Text is not parsed as a timestamp.
    (time, left) ≠ (time, right) := by -- A differing second field separates the rows.
  intro same -- Suppose a row was dropped despite its different text.
  exact h (congrArg Prod.snd same) -- The second projection would have had to agree.

end PgDistinctInstant -- Preserve projected tuple equality, original values and SQL nulls.
