/-!
A JSON order can generate several keys for the same document. A cursor
names the document, not a scalar encoding of its first matching leaf.
Following the cursor must not repeat the boundary row or skip its neighbor.

Rust: crates/engine/query/src/planner/builder/cursor.rs
`expand_cursor_plan`, `configure_scan_for_cursor`
Rust: crates/engine/query/src/plan/cursor.rs
`next_forward`, `populate_backward_buffer_slow`
-/
namespace JsonCursorBoundary
def after (key : Nat) : List Nat → List Nat -- Search for the document that supplied this token.
  | [] => []                                -- a missing boundary ends the page
  | id :: rest => if id = key then rest else after key rest -- consume through it

-- A forward cursor excludes its own document and every preceding one.
theorem resume (key : Nat) (front back : List Nat) (unique : key ∉ front) : -- Assume the ordered stream has not emitted this boundary earlier.
    after key (front ++ key :: back) = back := by -- The page starts at the following document.
  induction front with -- Strip preceding documents one by one.
  | nil => simp [after]                     -- boundary at the start
  | cons id tail ih => -- Examine a preceding document and the rest of the prefix.
    simp at unique                          -- the head is not the boundary
    simp [after, Ne.symm unique.1, ih unique.2] -- recurse on the tail

-- A backward cursor leaves just the prefix before its own document.
theorem backwards (key : Nat) (front back : List Nat) (unique : key ∉ back) : -- The boundary is likewise unique when read from the end.
    (after key (front ++ key :: back).reverse).reverse = front := by -- Return the documents before it in the original order.
  have suffix := resume key back.reverse front.reverse (by simpa using unique) -- look from the end
  simpa [List.append_assoc] using congrArg List.reverse suffix -- return rows in query order

end JsonCursorBoundary
