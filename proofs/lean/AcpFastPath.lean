-- Who acts:
--   When a compiled query scans a policied collection, `ZanzibarReadSession` inspects
--   the Zanzibar policy once and precomputes three read fast paths in `PolicyFastPaths`:
--   1. `is_first_direct_leaf` (`owner_first_in_read`): whether an O(1) point check on
--      `owner` is the very first direct leaf evaluated by `"read"`, so it can grant
--      without skipping any earlier arm that could error.
--   2. `collect_safe_direct_grants`: the prefix of direct relations whose matching tuple
--      unconditionally grants the expression before any fallible operator or cycle.
--   3. `expr_denies_without_non_owner_tuples`: whether every read expression is
--      guaranteed to return `Ok(false)` (neither granting nor erroring) when an object
--      has no non-owner tuples and the caller does not match `owner`.
--
-- What can happen:
--   A policy expression can reference computed relations, unions, intersections,
--   differences, tuple-to-usersets, fixed targets, missing relations, or cycles.
--   The full Zanzibar evaluator (`PermissionEngine::evaluate_expr_inner`) evaluates
--   arms left-to-right, truncates a revisited computed relation in `trail` to `false`
--   without erroring, and errors on missing relations or exhausted depth.
--
-- What must never happen:
--   No fast path may ever disagree with the full Zanzibar evaluator:
--   - A fast allow (`isFirstDirectLeaf` or `collectSafeDirectGrants`) must never grant
--     a document where the full evaluator would deny or error.
--   - A fast deny (`exprDeniesWithoutNonOwner`) must never deny a document where the
--     full evaluator would grant or error (including when a computed-userset cycle
--     truncates to `false`).
--
-- Models `crates/engine/acp/src/zanzibar/acp/session.rs`:
--   `PolicyFastPaths`, `is_first_direct_leaf`, `collect_safe_direct_grants`,
--   and `expr_denies_without_non_owner_tuples`.
namespace AcpFastPath

-- Abstract Zanzibar relation expression AST matching `zanzibar::expression::RelationExpression`.
inductive RelExpr where
  | this
  | computed (rel : Nat)
  | union (arms : List RelExpr)
  | intersection (arms : List RelExpr)
  | difference (base sub : RelExpr)
  | ttu (tupleRel computedRel : Nat)
  | fixedTarget

-- Three-valued evaluation outcome: granted (`ok true`), denied (`ok false`), or
-- evaluation error (`err`: missing relation, depth exceeded, or step budget exceeded).
inductive EvalOut where
  | ok (granted : Bool)
  | err
  deriving DecidableEq

-- Fuel-bounded evaluator modelling `PermissionEngine::evaluate_expr_inner` in left-to-right
-- short-circuit order for an object whose direct grants are `hasDirect`, whose non-owner
-- tuple presence is `hasNonOwner`, and whose active cycle trail is `trail`.
mutual
  def evalExpr
      (fuel : Nat)
      (env : Nat → Option RelExpr)
      (hasDirect : Nat → Bool)
      (hasNonOwner : Bool)
      (ownerRel : Nat)
      (trail : List Nat)
      (curRel : Nat)
      (e : RelExpr) : EvalOut :=
    match fuel with
    | 0 => EvalOut.err
    | fuel' + 1 =>
      match e with
      | RelExpr.this => EvalOut.ok (hasDirect curRel)
      | RelExpr.computed rel =>
          -- Revisiting a relation already on the active trail truncates the cycle to `false`.
          if rel ∈ trail then
            EvalOut.ok false
          else
            match env rel with
            | none => EvalOut.err
            | some sub => evalExpr fuel' env hasDirect hasNonOwner ownerRel (rel :: trail) rel sub
      | RelExpr.union arms =>
          evalUnion fuel' env hasDirect hasNonOwner ownerRel trail curRel arms
      | RelExpr.intersection arms =>
          evalInter fuel' env hasDirect hasNonOwner ownerRel trail curRel arms
      | RelExpr.difference base sub =>
          match evalExpr fuel' env hasDirect hasNonOwner ownerRel trail curRel base with
          | EvalOut.err => EvalOut.err
          | EvalOut.ok false => EvalOut.ok false
          | EvalOut.ok true =>
              match evalExpr fuel' env hasDirect hasNonOwner ownerRel trail curRel sub with
              | EvalOut.err => EvalOut.err
              | EvalOut.ok b => EvalOut.ok (!b)
      | RelExpr.ttu tupleRel _ =>
          -- When the object has no non-owner tuples, any TTU on a non-owner tuple relation
          -- finds zero tuples and evaluates to `false`.
          if !hasNonOwner && tupleRel != ownerRel then
            EvalOut.ok false
          else
            EvalOut.err
      | RelExpr.fixedTarget => EvalOut.err

  def evalUnion
      (fuel : Nat)
      (env : Nat → Option RelExpr)
      (hasDirect : Nat → Bool)
      (hasNonOwner : Bool)
      (ownerRel : Nat)
      (trail : List Nat)
      (curRel : Nat) : List RelExpr → EvalOut
    | [] => EvalOut.ok false
    | arm :: rest =>
        match evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel arm with
        | EvalOut.err => EvalOut.err
        | EvalOut.ok true => EvalOut.ok true
        | EvalOut.ok false => evalUnion fuel env hasDirect hasNonOwner ownerRel trail curRel rest

  def evalInter
      (fuel : Nat)
      (env : Nat → Option RelExpr)
      (hasDirect : Nat → Bool)
      (hasNonOwner : Bool)
      (ownerRel : Nat)
      (trail : List Nat)
      (curRel : Nat) : List RelExpr → EvalOut
    | [] => EvalOut.ok true
    | arm :: rest =>
        match evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel arm with
        | EvalOut.err => EvalOut.err
        | EvalOut.ok false => EvalOut.ok false
        | EvalOut.ok true => evalInter fuel env hasDirect hasNonOwner ownerRel trail curRel rest
end

-- Static check mirroring `is_first_direct_leaf`: returns `true` only when `targetRel`
-- is the very first direct `This` leaf reached by left-to-right evaluation with no
-- cycle, missing relation, or preceding sibling arm.
def isFirstDirectLeaf
    (fuel : Nat)
    (env : Nat → Option RelExpr)
    (targetRel : Nat)
    (trail : List Nat)
    (curRel : Nat)
    (e : RelExpr) : Bool :=
  match fuel with
  | 0 => false
  | fuel' + 1 =>
    match e with
    | RelExpr.this => curRel == targetRel
    | RelExpr.computed rel =>
        if rel ∈ trail then
          false
        else
          match env rel with
          | none => false
          | some sub => isFirstDirectLeaf fuel' env targetRel (rel :: trail) rel sub
    | RelExpr.union (first :: _) =>
        isFirstDirectLeaf fuel' env targetRel trail curRel first
    | _ => false

-- Static collector mirroring `collect_safe_direct_grants`: returns `(infallible, directRels)`.
-- Stops at the first arm that could fail on depth, cycle, missing relation, TTU, fixed target,
-- intersection, or difference.
mutual
  def collectSafeDirectGrants
      (fuel : Nat) (env : Nat → Option RelExpr) (trail : List Nat) (curRel : Nat) (e : RelExpr) :
      Bool × List Nat :=
    match fuel with
    | 0 => (false, [])
    | fuel' + 1 =>
      match e with
      | RelExpr.this => (true, [curRel])
      | RelExpr.computed rel =>
          if rel ∈ trail then
            (false, [])
          else
            match env rel with
            | none => (false, [])
            | some sub => collectSafeDirectGrants fuel' env (rel :: trail) rel sub
      | RelExpr.union arms => collectSafeUnion fuel' env trail curRel arms
      | _ => (false, [])

  def collectSafeUnion
      (fuel : Nat) (env : Nat → Option RelExpr) (trail : List Nat) (curRel : Nat) :
      List RelExpr → Bool × List Nat
    | [] => (true, [])
    | arm :: rest =>
        let (ok1, r1) := collectSafeDirectGrants fuel env trail curRel arm
        if ok1 then
          let (ok2, r2) := collectSafeUnion fuel env trail curRel rest
          (ok2, r1 ++ r2)
        else
          (false, r1)
end

-- Static analyzer mirroring `expr_denies_without_non_owner_tuples`.
-- Tracks `trail` to mirror Zanzibar's cycle truncation (`true` on revisiting a relation
-- already on the active stack) and short-circuits `ownerRel` once `PolicyFastPaths::analyze`
-- has verified that `owner` is a plain `This` relation.
mutual
  def exprDeniesWithoutNonOwner
      (fuel : Nat) (env : Nat → Option RelExpr) (ownerRel : Nat) (trail : List Nat) (e : RelExpr) :
      Bool :=
    match fuel with
    | 0 => false
    | fuel' + 1 =>
      match e with
      | RelExpr.this => true
      | RelExpr.computed rel =>
          if rel == ownerRel then
            true
          else if rel ∈ trail then
            true
          else
            match env rel with
            | none => false
            | some sub => exprDeniesWithoutNonOwner fuel' env ownerRel (rel :: trail) sub
      | RelExpr.ttu tupleRel _ => tupleRel != ownerRel
      | RelExpr.union arms => allDenies fuel' env ownerRel trail arms
      | RelExpr.intersection [] => false
      | RelExpr.intersection (arm :: rest) => allDenies fuel' env ownerRel trail (arm :: rest)
      | RelExpr.difference _ _ => false
      | RelExpr.fixedTarget => false

  def allDenies
      (fuel : Nat) (env : Nat → Option RelExpr) (ownerRel : Nat) (trail : List Nat) :
      List RelExpr → Bool
    | [] => true
    | arm :: rest =>
        exprDeniesWithoutNonOwner fuel env ownerRel trail arm &&
          allDenies fuel env ownerRel trail rest
end

-- Promise: when `isFirstDirectLeaf` confirms that `targetRel` is the very first direct leaf
-- evaluated by `e`, a matching direct tuple on `targetRel` causes the full evaluator to
-- return `EvalOut.ok true` without hitting any earlier error or cycle.
theorem first_direct_leaf_implies_engine_allow
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (hasNonOwner : Bool)
    (ownerRel targetRel : Nat)
    (hDirect : hasDirect targetRel = true) :
    ∀ fuel trail curRel e,
      isFirstDirectLeaf fuel env targetRel trail curRel e = true →
      evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e = EvalOut.ok true := by
  intro fuel
  induction fuel with
  | zero =>
      intro trail curRel e hFirst
      simp [isFirstDirectLeaf] at hFirst
  | succ f ih =>
      intro trail curRel e hFirst
      cases e with
      | this =>
          simp only [isFirstDirectLeaf, beq_iff_eq] at hFirst
          subst hFirst
          simp [evalExpr, hDirect]
      | computed rel =>
          by_cases hMem : rel ∈ trail
          · simp [isFirstDirectLeaf, hMem] at hFirst
          · cases hEnv : env rel with
            | none => simp [isFirstDirectLeaf, hMem, hEnv] at hFirst
            | some sub =>
                simp only [isFirstDirectLeaf, hMem, hEnv, ↓reduceIte] at hFirst
                simp only [evalExpr, hMem, hEnv, ↓reduceIte]
                exact ih (rel :: trail) rel sub hFirst
      | union arms =>
          cases arms with
          | nil => simp [isFirstDirectLeaf] at hFirst
          | cons first rest =>
              simp only [isFirstDirectLeaf] at hFirst
              have hHead := ih trail curRel first hFirst
              simp [evalExpr, evalUnion, hHead]
      | intersection _ => simp [isFirstDirectLeaf] at hFirst
      | difference _ _ => simp [isFirstDirectLeaf] at hFirst
      | ttu _ _ => simp [isFirstDirectLeaf] at hFirst
      | fixedTarget => simp [isFirstDirectLeaf] at hFirst

private theorem collect_safe_union_step
    (fuel : Nat)
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (hasNonOwner : Bool)
    (ownerRel : Nat)
    (ihExpr : ∀ trail curRel e,
      let res := collectSafeDirectGrants fuel env trail curRel e
      (res.1 = true → evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e = EvalOut.ok true)) :
    ∀ trail curRel arms,
      let res := collectSafeUnion fuel env trail curRel arms
      (res.1 = true → evalUnion fuel env hasDirect hasNonOwner ownerRel trail curRel arms ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalUnion fuel env hasDirect hasNonOwner ownerRel trail curRel arms = EvalOut.ok true) := by
  intro trail curRel arms
  induction arms with
  | nil => simp [collectSafeUnion, evalUnion]
  | cons arm rest ihRest =>
      have ⟨hArmNoErr, hArmGrant⟩ := ihExpr trail curRel arm
      rcases ihRest with ⟨hRestNoErr, hRestGrant⟩
      cases hC1 : collectSafeDirectGrants fuel env trail curRel arm with
      | mk ok1 r1 =>
        simp only [hC1] at hArmNoErr hArmGrant
        cases ok1 with
        | false =>
            refine ⟨?_, ?_⟩
            · simp [collectSafeUnion, hC1]
            · intro r hMem hDir
              simp only [collectSafeUnion, hC1, Bool.false_eq_true, ↓reduceIte] at hMem
              have hEval := hArmGrant r hMem hDir
              simp [evalUnion, hEval]
        | true =>
            cases hC2 : collectSafeUnion fuel env trail curRel rest with
            | mk ok2 r2 =>
              simp only [hC2] at hRestNoErr hRestGrant
              refine ⟨?_, ?_⟩
              · intro hOk
                simp only [collectSafeUnion, hC1, hC2, ↓reduceIte] at hOk
                have hA := hArmNoErr rfl
                have hR := hRestNoErr hOk
                simp only [evalUnion]
                cases hEv : evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel arm with
                | err => exact False.elim (hA hEv)
                | ok b =>
                  cases b with
                  | true => simp
                  | false => exact hR
              · intro r hMem hDir
                simp only [collectSafeUnion, hC1, hC2, ↓reduceIte, List.mem_append] at hMem
                rcases hMem with hIn1 | hIn2
                · have hEval := hArmGrant r hIn1 hDir
                  simp [evalUnion, hEval]
                · have hA := hArmNoErr rfl
                  have hR := hRestGrant r hIn2 hDir
                  simp only [evalUnion]
                  cases hEv : evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel arm with
                  | err => exact False.elim (hA hEv)
                  | ok b =>
                    cases b with
                    | true => rfl
                    | false => exact hR

private theorem collect_safe_sound_aux
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (hasNonOwner : Bool)
    (ownerRel : Nat) :
    ∀ fuel trail curRel e,
      let res := collectSafeDirectGrants fuel env trail curRel e
      (res.1 = true → evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e = EvalOut.ok true) := by
  intro fuel
  induction fuel with
  | zero =>
      intro trail curRel e
      simp [collectSafeDirectGrants]
  | succ f ih =>
      intro trail curRel e
      cases e with
      | this =>
          refine ⟨by intro _; simp [evalExpr], ?_⟩
          intro r hMem hDir
          simp only [collectSafeDirectGrants, List.mem_singleton] at hMem
          subst hMem
          simp [evalExpr, hDir]
      | computed rel =>
          by_cases hInTrail : rel ∈ trail
          · simp [collectSafeDirectGrants, hInTrail]
          · cases hEnv : env rel with
            | none => simp [collectSafeDirectGrants, hInTrail, hEnv]
            | some sub =>
                have ⟨hNoErr, hGrant⟩ := ih (rel :: trail) rel sub
                refine ⟨?_, ?_⟩
                · intro hOk
                  simp only [collectSafeDirectGrants, hInTrail, hEnv, ↓reduceIte] at hOk
                  simp only [evalExpr, hInTrail, hEnv, ↓reduceIte]
                  exact hNoErr hOk
                · intro r hMem hDir
                  simp only [collectSafeDirectGrants, hInTrail, hEnv, ↓reduceIte] at hMem
                  simp only [evalExpr, hInTrail, hEnv, ↓reduceIte]
                  exact hGrant r hMem hDir
      | union arms =>
          have ⟨hNoErr, hGrant⟩ :=
            collect_safe_union_step f env hasDirect hasNonOwner ownerRel ih trail curRel arms
          refine ⟨?_, ?_⟩
          · intro hOk
            simp only [collectSafeDirectGrants] at hOk
            simp only [evalExpr]
            exact hNoErr hOk
          · intro r hMem hDir
            simp only [collectSafeDirectGrants] at hMem
            simp only [evalExpr]
            exact hGrant r hMem hDir
      | intersection _ => simp [collectSafeDirectGrants]
      | difference _ _ => simp [collectSafeDirectGrants]
      | ttu _ _ => simp [collectSafeDirectGrants]
      | fixedTarget => simp [collectSafeDirectGrants]

-- Promise: any direct relation collected by `collectSafeDirectGrants` whose direct tuple
-- matches the subject causes the full evaluator to return `EvalOut.ok true` (never `ok false`
-- and never `EvalOut.err` from an earlier arm).
theorem fast_allow_implies_engine_allow
    (fuel : Nat)
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (hasNonOwner : Bool)
    (ownerRel : Nat)
    (trail : List Nat)
    (curRel r : Nat)
    (e : RelExpr)
    (hMem : r ∈ (collectSafeDirectGrants fuel env trail curRel e).2)
    (hDirect : hasDirect r = true) :
    evalExpr fuel env hasDirect hasNonOwner ownerRel trail curRel e = EvalOut.ok true :=
  (collect_safe_sound_aux env hasDirect hasNonOwner ownerRel fuel trail curRel e).2 r hMem hDirect

-- Promise: when `owner` is a direct `This` relation, `exprDeniesWithoutNonOwner` holds
-- within analysis depth `fuel`, and the object has no non-owner tuples and no matching
-- direct grant on any relation, the full evaluator (with at least `fuel + 1` depth, matching
-- `MAX_FAST_PATH_DEPTH = 16 < MAX_EVALUATION_DEPTH = 64`) returns `EvalOut.ok false`
-- — including on computed-userset cycles truncated by `trail`.
theorem fast_deny_implies_engine_deny
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (ownerRel : Nat)
    (hOwnerThis : env ownerRel = some RelExpr.this)
    (hNoDirect : ∀ r, hasDirect r = false) :
    ∀ fuel trail curRel e,
      exprDeniesWithoutNonOwner fuel env ownerRel trail e = true →
      evalExpr (fuel + 1) env hasDirect false ownerRel trail curRel e = EvalOut.ok false := by
  intro fuel
  induction fuel with
  | zero =>
      intro trail curRel e hDeny
      simp [exprDeniesWithoutNonOwner] at hDeny
  | succ f ih =>
      have hUnion : ∀ trail curRel arms,
          allDenies f env ownerRel trail arms = true →
          evalUnion (f + 1) env hasDirect false ownerRel trail curRel arms = EvalOut.ok false := by
        intro trail curRel arms
        induction arms with
        | nil => intro _; simp [evalUnion]
        | cons arm rest ihRest =>
            intro hAll
            simp only [allDenies, Bool.and_eq_true] at hAll
            have hA := ih trail curRel arm hAll.1
            have hR := ihRest hAll.2
            simp [evalUnion, hA, hR]
      intro trail curRel e hDeny
      cases e with
      | this =>
          simp [evalExpr, hNoDirect curRel]
      | computed rel =>
          by_cases hOwner : rel == ownerRel
          · have hEq : rel = ownerRel := beq_iff_eq.mp hOwner
            subst hEq
            by_cases hInTrail : rel ∈ trail
            · simp [evalExpr, hInTrail]
            · simp [evalExpr, hInTrail, hOwnerThis, hNoDirect rel]
          · by_cases hInTrail : rel ∈ trail
            · simp [evalExpr, hInTrail]
            · cases hEnv : env rel with
              | none => simp [exprDeniesWithoutNonOwner, hOwner, hInTrail, hEnv] at hDeny
              | some sub =>
                  simp only [exprDeniesWithoutNonOwner, hOwner, hInTrail, hEnv,
                    Bool.false_eq_true, ↓reduceIte] at hDeny
                  simp only [evalExpr, hInTrail, hEnv, ↓reduceIte]
                  exact ih (rel :: trail) rel sub hDeny
      | ttu tupleRel _ =>
          simp only [exprDeniesWithoutNonOwner] at hDeny
          simp [evalExpr, hDeny]
      | union arms =>
          simp only [exprDeniesWithoutNonOwner] at hDeny
          simp only [evalExpr]
          exact hUnion trail curRel arms hDeny
      | intersection arms =>
          cases arms with
          | nil => simp [exprDeniesWithoutNonOwner] at hDeny
          | cons arm rest =>
              simp only [exprDeniesWithoutNonOwner, allDenies, Bool.and_eq_true] at hDeny
              have hA := ih trail curRel arm hDeny.1
              simp [evalExpr, evalInter, hA]
      | difference _ _ => simp [exprDeniesWithoutNonOwner] at hDeny
      | fixedTarget => simp [exprDeniesWithoutNonOwner] at hDeny

end AcpFastPath
