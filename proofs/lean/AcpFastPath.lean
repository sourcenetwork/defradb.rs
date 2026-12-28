-- Soundness of the Zanzibar read fast-path static analyzer (`PolicyFastPaths`).
-- Models crates/engine/acp/src/zanzibar/acp/session.rs PolicyFastPaths,
-- collect_safe_direct_grants, and expr_denies_without_non_owner_tuples.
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
-- short-circuit order for an object whose direct grants are `hasDirect` and whose non-owner
-- tuple presence is `hasNonOwner`.
mutual
  def evalExpr
      (fuel : Nat)
      (env : Nat → Option RelExpr)
      (hasDirect : Nat → Bool)
      (hasNonOwner : Bool)
      (ownerRel : Nat)
      (curRel : Nat)
      (e : RelExpr) : EvalOut :=
    match fuel with
    | 0 => EvalOut.err
    | fuel' + 1 =>
      match e with
      | RelExpr.this => EvalOut.ok (hasDirect curRel)
      | RelExpr.computed rel =>
          match env rel with
          | none => EvalOut.err
          | some sub => evalExpr fuel' env hasDirect hasNonOwner ownerRel rel sub
      | RelExpr.union arms =>
          evalUnion fuel' env hasDirect hasNonOwner ownerRel curRel arms
      | RelExpr.intersection arms =>
          evalInter fuel' env hasDirect hasNonOwner ownerRel curRel arms
      | RelExpr.difference base sub =>
          match evalExpr fuel' env hasDirect hasNonOwner ownerRel curRel base with
          | EvalOut.err => EvalOut.err
          | EvalOut.ok false => EvalOut.ok false
          | EvalOut.ok true =>
              match evalExpr fuel' env hasDirect hasNonOwner ownerRel curRel sub with
              | EvalOut.err => EvalOut.err
              | EvalOut.ok b => EvalOut.ok (!b)
      | RelExpr.ttu tupleRel _ =>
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
      (curRel : Nat) : List RelExpr → EvalOut
    | [] => EvalOut.ok false
    | arm :: rest =>
        match evalExpr fuel env hasDirect hasNonOwner ownerRel curRel arm with
        | EvalOut.err => EvalOut.err
        | EvalOut.ok true => EvalOut.ok true
        | EvalOut.ok false => evalUnion fuel env hasDirect hasNonOwner ownerRel curRel rest

  def evalInter
      (fuel : Nat)
      (env : Nat → Option RelExpr)
      (hasDirect : Nat → Bool)
      (hasNonOwner : Bool)
      (ownerRel : Nat)
      (curRel : Nat) : List RelExpr → EvalOut
    | [] => EvalOut.ok true
    | arm :: rest =>
        match evalExpr fuel env hasDirect hasNonOwner ownerRel curRel arm with
        | EvalOut.err => EvalOut.err
        | EvalOut.ok false => EvalOut.ok false
        | EvalOut.ok true => evalInter fuel env hasDirect hasNonOwner ownerRel curRel rest
end

-- Static collector mirroring `collect_safe_direct_grants`: returns `(infallible, directRels)`.
-- Stops at the first arm that could fail on depth, missing relation, TTU, fixed target,
-- intersection, or difference.
mutual
  def collectSafeDirectGrants
      (fuel : Nat) (env : Nat → Option RelExpr) (curRel : Nat) (e : RelExpr) : Bool × List Nat :=
    match fuel with
    | 0 => (false, [])
    | fuel' + 1 =>
      match e with
      | RelExpr.this => (true, [curRel])
      | RelExpr.computed rel =>
          match env rel with
          | none => (false, [])
          | some sub => collectSafeDirectGrants fuel' env rel sub
      | RelExpr.union arms => collectSafeUnion fuel' env curRel arms
      | _ => (false, [])

  def collectSafeUnion
      (fuel : Nat) (env : Nat → Option RelExpr) (curRel : Nat) : List RelExpr → Bool × List Nat
    | [] => (true, [])
    | arm :: rest =>
        let (ok1, r1) := collectSafeDirectGrants fuel env curRel arm
        if ok1 then
          let (ok2, r2) := collectSafeUnion fuel env curRel rest
          (ok2, r1 ++ r2)
        else
          (false, r1)
end

-- Static analyzer mirroring `expr_denies_without_non_owner_tuples`.
mutual
  def exprDeniesWithoutNonOwner
      (fuel : Nat) (env : Nat → Option RelExpr) (ownerRel : Nat) (e : RelExpr) : Bool :=
    match fuel with
    | 0 => false
    | fuel' + 1 =>
      match e with
      | RelExpr.this => true
      | RelExpr.computed rel =>
          match env rel with
          | none => false
          | some sub => exprDeniesWithoutNonOwner fuel' env ownerRel sub
      | RelExpr.ttu tupleRel _ => tupleRel != ownerRel
      | RelExpr.union arms => allDenies fuel' env ownerRel arms
      | RelExpr.intersection [] => false
      | RelExpr.intersection (arm :: rest) => allDenies fuel' env ownerRel (arm :: rest)
      | RelExpr.difference _ _ => false
      | RelExpr.fixedTarget => false

  def allDenies (fuel : Nat) (env : Nat → Option RelExpr) (ownerRel : Nat) : List RelExpr → Bool
    | [] => true
    | arm :: rest =>
        exprDeniesWithoutNonOwner fuel env ownerRel arm && allDenies fuel env ownerRel rest
end

private theorem collect_safe_union_step
    (fuel : Nat)
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (hasNonOwner : Bool)
    (ownerRel : Nat)
    (ihExpr : ∀ curRel e,
      let res := collectSafeDirectGrants fuel env curRel e
      (res.1 = true → evalExpr fuel env hasDirect hasNonOwner ownerRel curRel e ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalExpr fuel env hasDirect hasNonOwner ownerRel curRel e = EvalOut.ok true)) :
    ∀ curRel arms,
      let res := collectSafeUnion fuel env curRel arms
      (res.1 = true → evalUnion fuel env hasDirect hasNonOwner ownerRel curRel arms ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalUnion fuel env hasDirect hasNonOwner ownerRel curRel arms = EvalOut.ok true) := by
  intro curRel arms
  induction arms with
  | nil => simp [collectSafeUnion, evalUnion]
  | cons arm rest ihRest =>
      have ⟨hArmNoErr, hArmGrant⟩ := ihExpr curRel arm
      rcases ihRest with ⟨hRestNoErr, hRestGrant⟩
      cases hC1 : collectSafeDirectGrants fuel env curRel arm with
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
            cases hC2 : collectSafeUnion fuel env curRel rest with
            | mk ok2 r2 =>
              simp only [hC2] at hRestNoErr hRestGrant
              refine ⟨?_, ?_⟩
              · intro hOk
                simp only [collectSafeUnion, hC1, hC2, ↓reduceIte] at hOk
                have hA := hArmNoErr rfl
                have hR := hRestNoErr hOk
                simp only [evalUnion]
                cases hEv : evalExpr fuel env hasDirect hasNonOwner ownerRel curRel arm with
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
                  cases hEv : evalExpr fuel env hasDirect hasNonOwner ownerRel curRel arm with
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
    ∀ fuel curRel e,
      let res := collectSafeDirectGrants fuel env curRel e
      (res.1 = true → evalExpr fuel env hasDirect hasNonOwner ownerRel curRel e ≠ EvalOut.err) ∧
      (∀ r, r ∈ res.2 → hasDirect r = true →
        evalExpr fuel env hasDirect hasNonOwner ownerRel curRel e = EvalOut.ok true) := by
  intro fuel
  induction fuel with
  | zero =>
      intro curRel e
      simp [collectSafeDirectGrants]
  | succ f ih =>
      intro curRel e
      cases e with
      | this =>
          refine ⟨by intro _; simp [evalExpr], ?_⟩
          intro r hMem hDir
          simp only [collectSafeDirectGrants, List.mem_singleton] at hMem
          subst hMem
          simp [evalExpr, hDir]
      | computed rel =>
          cases hEnv : env rel with
          | none => simp [collectSafeDirectGrants, hEnv]
          | some sub =>
              have ⟨hNoErr, hGrant⟩ := ih rel sub
              refine ⟨?_, ?_⟩
              · intro hOk
                simp only [collectSafeDirectGrants, hEnv] at hOk
                simp only [evalExpr, hEnv]
                exact hNoErr hOk
              · intro r hMem hDir
                simp only [collectSafeDirectGrants, hEnv] at hMem
                simp only [evalExpr, hEnv]
                exact hGrant r hMem hDir
      | union arms =>
          have ⟨hNoErr, hGrant⟩ :=
            collect_safe_union_step f env hasDirect hasNonOwner ownerRel ih curRel arms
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
    (ownerRel curRel r : Nat)
    (e : RelExpr)
    (hMem : r ∈ (collectSafeDirectGrants fuel env curRel e).2)
    (hDirect : hasDirect r = true) :
    evalExpr fuel env hasDirect hasNonOwner ownerRel curRel e = EvalOut.ok true :=
  (collect_safe_sound_aux env hasDirect hasNonOwner ownerRel fuel curRel e).2 r hMem hDirect

-- Promise: when `exprDeniesWithoutNonOwner` holds and the object has no non-owner tuples
-- and no matching direct grant on any relation, the full evaluator returns `EvalOut.ok false`
-- (never `ok true` and never `EvalOut.err`).
theorem fast_deny_implies_engine_deny
    (env : Nat → Option RelExpr)
    (hasDirect : Nat → Bool)
    (ownerRel : Nat)
    (hNoDirect : ∀ r, hasDirect r = false) :
    ∀ fuel curRel e,
      exprDeniesWithoutNonOwner fuel env ownerRel e = true →
      evalExpr fuel env hasDirect false ownerRel curRel e = EvalOut.ok false := by
  intro fuel
  induction fuel with
  | zero =>
      intro curRel e hDeny
      simp [exprDeniesWithoutNonOwner] at hDeny
  | succ f ih =>
      have hUnion : ∀ curRel arms,
          allDenies f env ownerRel arms = true →
          evalUnion f env hasDirect false ownerRel curRel arms = EvalOut.ok false := by
        intro curRel arms
        induction arms with
        | nil => intro _; simp [evalUnion]
        | cons arm rest ihRest =>
            intro hAll
            simp only [allDenies, Bool.and_eq_true] at hAll
            have hA := ih curRel arm hAll.1
            have hR := ihRest hAll.2
            simp [evalUnion, hA, hR]
      intro curRel e hDeny
      cases e with
      | this =>
          simp [evalExpr, hNoDirect curRel]
      | computed rel =>
          cases hEnv : env rel with
          | none => simp [exprDeniesWithoutNonOwner, hEnv] at hDeny
          | some sub =>
              simp only [exprDeniesWithoutNonOwner, hEnv] at hDeny
              simp only [evalExpr, hEnv]
              exact ih rel sub hDeny
      | ttu tupleRel _ =>
          simp only [exprDeniesWithoutNonOwner] at hDeny
          simp [evalExpr, hDeny]
      | union arms =>
          simp only [exprDeniesWithoutNonOwner] at hDeny
          simp only [evalExpr]
          exact hUnion curRel arms hDeny
      | intersection arms =>
          cases arms with
          | nil => simp [exprDeniesWithoutNonOwner] at hDeny
          | cons arm rest =>
              simp only [exprDeniesWithoutNonOwner, allDenies, Bool.and_eq_true] at hDeny
              have hA := ih curRel arm hDeny.1
              simp [evalExpr, evalInter, hA]
      | difference _ _ => simp [exprDeniesWithoutNonOwner] at hDeny
      | fixedTarget => simp [exprDeniesWithoutNonOwner] at hDeny

end AcpFastPath
