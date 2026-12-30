/-!
An HTTP reader can inspect a declared total before and after consuming bytes.
The total must never shrink with reads, disappear on HEAD or appear from an undeclared body.

Rust: crates/building-blocks/net/src/http/response.rs
`content_length`, `chunk`
-/
namespace HttpDeclaredLength -- An HTTP reader can inspect a declared total before and after consuming bytes.

structure Response where                                               -- Distinguish a declared total from unread bytes.
  declared : Option Nat                                                -- The server can omit the length or explicitly send zero.
  remaining : Nat                                                      -- The current body may be shorter than the declared total.

def take (r : Response) (n : Nat) : Response :=                        -- Consume a chunk without touching the headers.
  { r with remaining := r.remaining - n }                              -- Reading at end of stream leaves zero remaining.

def total (r : Response) := r.declared                                 -- Progress uses the declaration, not a size hint.

-- Any number of reads leaves the total unchanged, including the final read.
theorem drain (r : Response) (pieces : List Nat) :                     -- Do not assume a particular network frame layout.
    total (pieces.foldl take r) = total r := by                         -- Compare the final and initial declarations.
  induction pieces generalizing r with                                 -- Account for a different starting position at each step.
  | nil => rfl                                                         -- No reads change nothing.
  | cons n rest ih => exact ih (take r n)                              -- The next chunk cannot change the declaration.

-- A header on a bodyless response is still the representation length.
theorem head (n : Nat) : total ⟨some n, 0⟩ = some n := rfl              -- Include an explicit zero length.

-- An undeclared length stays unknown even at end of stream.
theorem unknown (n : Nat) : total ⟨none, n⟩ = none := rfl               -- No body estimate can invent a declaration.

end HttpDeclaredLength -- Every read position reports the same declared total.
