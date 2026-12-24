/-!
The root walker borrows fields, expands each named fragment once, and caches
the longest named-spread suffix and root count. Reusing a fragment must still
check the new path's depth and count its roots again. Only a successful singleton is cloned for event scoping.
Rust: subscription/root_fields.rs collect_root_fields and single_root_field;
subscription.rs scope_root_selection; operation_kind.rs selects transport.
-/
namespace SubscriptionRootMemo
-- A suffix is measured relative to the fragment entry, not its first caller.
def fits (depth suffix limit : Nat) : Prop := depth + suffix ≤ limit
-- A reused suffix cannot hide a deeper path exceeding the budget.
theorem deeper_path_refused (depth suffix limit : Nat) (over : limit < depth + suffix) :
    ¬ fits depth suffix limit := by
  -- The cached sum and the budget cannot satisfy opposite inequalities.
  exact Nat.not_le.mpr over
-- Completing a named child adds one spread to its parent's longest suffix.
def includeChild (previous child : Nat) : Nat := max previous (child + 1)
-- The resulting summary accounts for every named step in the child path.
theorem child_is_covered (previous child : Nat) :
    child + 1 ≤ includeChild previous child := by
  -- Taking the maximum cannot shorten the child path.
  exact Nat.le_max_right _ _
-- A memo hit adds the cached root count of the fragment to the running count.
def reuse (counted cached : Nat) : Nat := counted + cached
-- A repeated reference counts the fragment's roots again, as the parser does.
theorem reuse_counts_each_path (roots : Nat) : reuse roots roots = 2 * roots := by
  -- Two equal summands are twice the summand.
  simp [reuse, Nat.two_mul]
-- Each reference either reuses its memo slot or expands and records a new one.
def expansions (requests completed : List Nat) : Nat :=
  match requests with
  -- No references require no work.
  | [] => 0
  -- A memo hit is free; a miss costs one expansion and becomes a hit later.
  | name :: rest => if name ∈ completed then expansions rest completed
                   else 1 + expansions rest (name :: completed)
-- Recording a fragment makes every later reference to it reuse the cache.
theorem memo_hit (name : Nat) (rest completed : List Nat) :
    expansions (name :: rest) (name :: completed) = expansions rest (name :: completed) := by
  -- The head reference is already present in the memo list.
  simp [expansions]
-- Processing references cannot expand more fragments than there are references.
theorem expansions_bounded (requests completed : List Nat) :
    expansions requests completed ≤ requests.length := by
  -- A hit costs zero, and a miss costs at most the one reference removed.
  induction requests generalizing completed with
  | nil => simp [expansions]
  | cons name rest ih =>
    -- Apply the same bound to the remaining references in either cache state.
    simp only [expansions, List.length_cons]
    split
    · exact Nat.le_trans (ih completed) (Nat.le_succ _)
    · simpa [Nat.add_comm] using Nat.succ_le_succ (ih (name :: completed))
-- Routing borrows; scoping clones only a successful singleton root.
def scopeClones (count : Nat) : Nat := if count = 1 then 1 else 0
-- Multiple roots require no owned AST construction.
theorem rejected_roots_not_cloned (count : Nat) (many : count ≠ 1) :
    scopeClones count = 0 := by
  -- Rejection precedes construction of the scoped field.
  simp [scopeClones, many]
-- A zero budget allows the direct root with no named steps.
theorem direct_zero : fits 0 0 0 := by
  -- Zero steps fit exactly.
  exact Nat.le_refl _
-- A zero budget forbids entering even one named fragment.
theorem named_zero (suffix : Nat) : ¬ fits 1 suffix 0 := by
  -- Any named spread contributes a positive step.
  simp [fits]
end SubscriptionRootMemo
