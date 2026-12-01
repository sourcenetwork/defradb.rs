-- AddView keeps the original action claims when a build attempt restarts.
-- The successful commit clears and announces precisely those claims.
namespace AddViewAction

-- Each list entry is one action lease. Retrying leaves the list untouched.
def afterRetries (claims : List Nat) : Nat → List Nat
  | 0 => claims  -- A request with no retries keeps its initial leases.
  | n + 1 => afterRetries claims n  -- A retry uses the same leases.

-- The transaction publishes the original ordered list once on success.
def completions (claims : List Nat) (committed : Bool) : List Nat :=
  if committed then claims else []  -- An uncommitted attempt contributes no events.

-- Every retry keeps exactly the same claims.
theorem retries_keep_claims (claims : List Nat) (n : Nat) :
    afterRetries claims n = claims := by
  induction n with  -- Prove it for zero retries and for each additional retry.
  | zero => rfl  -- With zero retries the definition returns the original list.
  | succ n ih => exact ih  -- One more retry leaves the same claim list.

-- A commit publishes exactly the original leases after any number of retries.
theorem success_completes_claims (claims : List Nat) (n : Nat) :
    completions (afterRetries claims n) true = claims :=
  retries_keep_claims claims n  -- A commit emits the preserved list.

-- A failed request has no completions after any number of retries.
theorem failure_has_no_completions (claims : List Nat) (n : Nat) :
    completions (afterRetries claims n) false = [] := rfl

end AddViewAction
