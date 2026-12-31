/-!
A reader expects the declared type even after a source migration or a lens.
Check the value that reaches the view, not a different field chosen by a
response alias. A mismatch must not replace a previously valid cache.

Rust: crates/engine/query/src/planner/view_builder.rs
`build_view_plan`
Rust: crates/engine/query/src/plan/view.rs
`new`, `next`, `check_scalar`
Rust: crates/engine/query/src/plan/lens_node.rs
`lens_doc_to_doc`
-/
namespace ViewScalarResult

-- Reading.value is 7, yet Display.value promises text. Decide on the
-- projected value, not the input: a lens can produce the text "seven".
inductive Shape where                                           -- scalar representations seen at the boundary
  | number | text | missing                                      -- a nullable field can also hold null
  deriving BEq -- Compare the observed and declared scalar shapes.
open Shape -- Use the names of the three shapes directly.

def valid (declared actual : Shape) : Bool :=                    -- shape check after the lens
  actual == missing || actual == declared                        -- null or a matching scalar

def refresh (old declared result : Shape) :=                     -- stage a replacement cache
  if valid declared result then result else old                  -- preserve committed rows on rejection

-- A number returned for a text column leaves the old rows intact.
theorem mismatch (old : Shape) :                                 -- source integer, view string
    refresh old text number = old := by                          -- no untyped publication
  rfl                                                            -- both conditions are false

-- Turning the number into text before publication makes it valid.
theorem convert (old : Shape) :                                  -- the lens may make the same source safe
    refresh old text text = text := by                           -- publish the converted value
  rfl                                                            -- the shapes match

end ViewScalarResult
