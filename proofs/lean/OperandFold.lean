/-!
# Folding a row's pending operands as a binary counter

The story. A document row in the store is a base value plus a run of pending
merge operands, each a later write to some of the row's parts. A read folds
them: the old way applied the operands to the base one at a time, in commit
order. Now the merge operator reads the operands one at a time and, while
every part of an operand belongs to a type whose merge is exact (the
`folds_exactly` of `crates/building-blocks/crdt/src/field/mod.rs`), folds it
into a small stack instead of applying it. The stack works like a binary
counter: a new operand enters at level 0, and whenever the top of the stack
holds a fold of the same level, the two fold together (the earlier one on the
left) and go up one level. An operand that does not fold exactly first lands
the stack (folds it into one operand, bottom to top, and applies that to the
document) and is then applied on its own. At the end the stack lands once more.

Who acts: one reader, folding one row. What can happen: any number of
operands, any mix of ones that fold exactly and ones that do not, a stack of
any shape when one that does not arrives. What must never happen: the value
read differs from the value applying the operands one at a time gives.

The laws are held only on the operands that fold exactly, and `exact` is the
predicate that marks them. On those, and only those, folding two operands is
associative and applying two in turn equals applying their fold; that is what
`folds_exactly` promises the operator, and nothing is assumed about an operand
that does not. An inexact operand is never folded: it is applied to the
document on its own, so it needs no law at all. This is the gap the floating
point case sits in — two Float64 increments may cancel when folded and not
when applied in turn — so a mixed run is argued from the weaker assumptions
here, not from laws over every operand. `closed` says a fold of two exact
operands stays exact (their parts are the union of both operands' parts), which
is what lets a counter entry meet a later operand. No law about swapping
operands is used, so the fold keeps commit order and a priority tie picks what
it picked. The model is total: the operator's refusals (a name or kind clash,
a part whose merge refuses) are argued in the Rust comment, not here.

The Rust this models: `crates/engine/storage/src/backends/regolith/merge/mod.rs`,
the document branch of `DefraMergeOperator::full_merge` (`push`, `step`,
`stream`) and `DefraMergeOperator::land` (`land`). A row with no base applies
every operand on its own, which is `stream` with `exact` false everywhere.
-/

namespace OperandFold

/-- How a row's operands fold into each other and apply to a base, with the
    laws held on the operands `exact` marks and on those only. -/
structure ExactFold (B O : Type) where
  -- Fold a later operand into an earlier one (`StoredDocument::fold`).
  fold : O → O → O
  -- Apply an operand to a base (`StoredDocument::apply`).
  apply : B → O → B
  -- Whether every part of the operand folds exactly (`folds_exactly`).
  exact : O → Bool
  -- A fold of two exact operands is itself exact: the parts of both, so every
  -- part of the result, fold exactly. This is what lets a counter entry stay
  -- on the stack and meet a later operand.
  closed : ∀ x y, exact x = true → exact y = true → exact (fold x y) = true
  -- Folding three exact operands associates: any grouping of a run of exact
  -- operands folds to the same operand.
  assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
    fold (fold x y) z = fold x (fold y z)
  -- Applying two exact operands in turn equals applying their fold.
  action : ∀ (b : B) (x y), exact x = true → exact y = true →
    apply (apply b x) y = apply b (fold x y)

variable {B O : Type}

/-- Every operand of a run folds exactly. -/
def ExactOps (exact : O → Bool) (l : List O) : Prop := ∀ x ∈ l, exact x = true

/-- Every operand a stack holds folds exactly. The stack only ever holds
    exact operands, so `push` may fold its top with a new one. -/
def ExactStack (exact : O → Bool) (s : List (Nat × O)) : Prop :=
  ∀ e ∈ s, exact e.2 = true

/-- The left-to-right fold of a run: the first operand, with each later one
    folded into it in order; `none` for no operands. -/
def leftFold (f : O → O → O) : List O → Option O
  -- No operands fold to nothing.
  | [] => none
  -- Start from the first operand and fold the rest in, one by one.
  | x :: xs => some (xs.foldl f x)

/-- Fold one more operand `y` onto what a run folded to: `y` alone after an
    empty run, `a ⊕ y` after a run that folded to `a`. -/
def snoc (f : O → O → O) : Option O → O → O
  -- Nothing before: `y` is the whole fold.
  | none, y => y
  -- A fold `a` before: `y` folds into it on the right.
  | some a, y => f a y

/-- Adding an operand at the end of a run folds it onto the run's fold. -/
theorem leftFold_append_single (f : O → O → O) :
    ∀ (l : List O) (y : O), leftFold f (l ++ [y]) = some (snoc f (leftFold f l) y)
  -- An empty run: `[y]` folds to `y`.
  | [], _ => by simp [leftFold, snoc]
  -- A run `x :: xs`: folding over `xs ++ [y]` is folding over `xs`, then `y`.
  | x :: xs, y => by simp [leftFold, snoc, List.foldl_append]

/-- **Associativity, used.** With exact `e` and `x`, folding `e ⊕ x` onto a
    fold `a` (`a` itself exact, when there is one) equals folding `e` in and
    then `x`: the regrouping `assoc` allows. -/
theorem snoc_fold (f : O → O → O) (exact : O → Bool)
    (assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
      f (f x y) z = f x (f y z))
    (o : Option O) (e x : O) (he : exact e = true) (hx : exact x = true)
    (ha : ∀ a, o = some a → exact a = true) :
    snoc f o (f e x) = snoc f (some (snoc f o e)) x := by
  -- Split on whether anything came before.
  cases o with
  -- Nothing before: both sides are `e ⊕ x`.
  | none => rfl
  -- A fold `a` before: `a ⊕ (e ⊕ x) = (a ⊕ e) ⊕ x`.
  | some a => exact (assoc a e x (ha a rfl) he hx).symm

/-- Folding a run of exact operands into an exact one keeps it exact: `closed`,
    one operand at a time. -/
theorem foldl_exact (f : O → O → O) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true) :
    ∀ (l : List O) (x : O), exact x = true → ExactOps exact l →
      exact (l.foldl f x) = true
  -- Nothing left: the seed is what it was.
  | [], x, hx, _ => hx
  -- Fold `y` in (still exact, by `closed`), then the rest.
  | y :: ys, x, hx, hs =>
      foldl_exact f exact closed ys (f x y) (closed x y hx (hs y (by simp)))
        (fun p hp => hs p (by simp [hp]))

/-- A run of exact operands folds to an exact operand. -/
theorem leftFold_exact (f : O → O → O) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true) :
    ∀ (l : List O), ExactOps exact l → ∀ a, leftFold f l = some a → exact a = true
  -- No operands fold to nothing, so there is no `a`.
  | [], _, a, h => by simp [leftFold] at h
  -- `y :: ys` folds to `ys.foldl f y`, exact by `foldl_exact`.
  | y :: ys, hs, a, h => by
      have hy : exact y = true := hs y (by simp)
      have hys : ExactOps exact ys := fun p hp => hs p (by simp [hp])
      simp only [leftFold, Option.some.injEq] at h
      rw [← h]
      exact foldl_exact f exact closed ys y hy hys

/-- The stack, top first: each entry is a level and the fold of the operands
    it stands for. Push `x` at level `n`: while the top has level `n`, fold
    the top (earlier, on the left) with `x` and go up a level; then sit on top
    (`pending.pop_if` and `pending.push` in `full_merge`). -/
def push (f : O → O → O) : List (Nat × O) → Nat → O → List (Nat × O)
  -- An empty stack: `x` is the only entry.
  | [], n, x => [(n, x)]
  -- A top `e` at level `l`: carry when the levels match, otherwise sit on it.
  | (l, e) :: rest, n, x =>
      if l = n then push f rest (n + 1) (f e x) else (n, x) :: (l, e) :: rest

/-- Pushing an exact operand keeps every entry exact: `closed` for a carry,
    the operand itself for a new top. -/
theorem push_exact (f : O → O → O) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true) :
    ∀ (s : List (Nat × O)) (n : Nat) (x : O),
      ExactStack exact s → exact x = true → ExactStack exact (push f s n x)
  -- An empty stack: only `x`, which is exact.
  | [], _, _, _, hx => by
      intro e he
      simp only [push, List.mem_singleton] at he
      subst he
      exact hx
  -- A top `e` at level `l`: a carry folds `e` into `x`, both exact.
  | (l, e) :: rest, n, x, hs, hx => by
      have he : exact e = true := hs (l, e) (by simp)
      have hr : ExactStack exact rest := fun p hp => hs p (by simp [hp])
      simp only [push]
      split
      · exact push_exact f exact closed rest (n + 1) (f e x) hr (closed e x he hx)
      · intro p hp
        simp only [List.mem_cons] at hp
        rcases hp with rfl | hp
        · exact hx
        · rcases hp with rfl | hp
          · exact he
          · exact hr p hp

/-- The operands a stack holds, bottom (earliest) first: the order `land`
    folds them in. -/
def entries (s : List (Nat × O)) : List O :=
  -- The list keeps the top first, so reverse it and drop the levels.
  s.reverse.map Prod.snd

/-- A stack's operands are exact when its entries are. -/
theorem entries_exact (exact : O → Bool) (s : List (Nat × O))
    (hs : ExactStack exact s) : ExactOps exact (entries s) := by
  intro x hx
  simp only [entries, List.mem_map] at hx
  obtain ⟨e, he, rfl⟩ := hx
  -- Reversing keeps every entry, so `e` is in `s`.
  exact hs e (by simpa [List.mem_reverse] using he)

/-- A stack with one more entry on top lists that entry last. -/
theorem entries_cons (n : Nat) (x : O) (s : List (Nat × O)) :
    entries ((n, x) :: s) = entries s ++ [x] := by
  -- Reversing puts the new top at the end.
  simp [entries]

/-- **Pushing is folding on the right.** The stack's operands, folded bottom
    to top after pushing `x`, give what they gave before with `x` folded on.
    The levels never matter to the value, only to the cost. -/
theorem push_fold (f : O → O → O) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true)
    (assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
      f (f x y) z = f x (f y z)) :
    ∀ (s : List (Nat × O)) (n : Nat) (x : O),
      ExactStack exact s → exact x = true →
      leftFold f (entries (push f s n x))
        = some (snoc f (leftFold f (entries s)) x)
  -- An empty stack becomes `[x]`, which folds to `x`.
  | [], _, _, _, _ => by simp [push, entries, leftFold, snoc]
  -- A top `e` at level `l`.
  | (l, e) :: rest, n, x, hs, hx => by
      have he : exact e = true := hs (l, e) (by simp)
      have hr : ExactStack exact rest := fun p hp => hs p (by simp [hp])
      -- Unfold one push step.
      simp only [push]
      -- Either the top carries with `x`, or `x` sits on it.
      split
      -- A carry: `rest` gets `e ⊕ x`; by induction that is `rest`'s fold, then
      -- `e ⊕ x`, which associativity regroups into `rest`'s fold, `e`, `x`.
      · rw [push_fold f exact closed assoc rest (n + 1) (f e x) hr (closed e x he hx),
          entries_cons, leftFold_append_single]
        congr 1
        exact snoc_fold f exact assoc (leftFold f (entries rest)) e x he hx
          (fun a ha => leftFold_exact f exact closed (entries rest)
            (entries_exact exact rest hr) a ha)
      -- No carry: `x` lands on top, so it is simply folded on last.
      · rw [entries_cons, leftFold_append_single]

/-- Land a stack on a document `d`: fold its operands bottom to top and apply
    the result once; an empty stack leaves `d` as it is (`land`). -/
def land (f : O → O → O) (apply : B → O → B) (d : B) (s : List (Nat × O)) : B :=
  -- Fold the stack's operands, earliest first.
  match leftFold f (entries s) with
  -- Nothing waiting: the document is unchanged.
  | none => d
  -- One folded operand: apply it to the document.
  | some c => apply d c

/-- Landing a stack after pushing an exact operand gives what landing it first
    and then applying that operand gives. -/
theorem land_push (f : O → O → O) (apply : B → O → B) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true)
    (assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
      f (f x y) z = f x (f y z))
    (action : ∀ (b : B) (x y), exact x = true → exact y = true →
      apply (apply b x) y = apply b (f x y))
    (d : B) (s : List (Nat × O)) (x : O)
    (hs : ExactStack exact s) (hx : exact x = true) :
    land f apply d (push f s 0 x) = apply (land f apply d s) x := by
  -- The pushed stack folds to the old fold with `x` folded on.
  simp only [land]
  rw [push_fold f exact closed assoc s 0 x hs hx]
  -- Split on whether the old stack held anything.
  cases h : leftFold f (entries s) with
  -- Empty before: both sides apply `x` to `d`.
  | none => simp [h, snoc]
  -- A fold `a` before, exact: applying `a ⊕ x` is applying `a`, then `x`.
  | some a =>
      simp only [h]
      exact (action d a x
        (leftFold_exact f exact closed (entries s) (entries_exact exact s hs) a h)
        hx).symm

/-- Landing an empty stack changes nothing. -/
theorem land_nil (f : O → O → O) (apply : B → O → B) (d : B) :
    land f apply d [] = d := by
  -- An empty stack has no operands to fold.
  rfl

/-- One operand of the stream, on a state `(document, stack)`: an operand
    that folds exactly is pushed at level 0; one that does not lands the stack
    and then applies on its own, leaving the stack empty. `exact` says which
    operands fold exactly (`folds_exactly`, and a base being present). -/
def step (f : O → O → O) (exact : O → Bool) (apply : B → O → B)
    (st : B × List (Nat × O)) (x : O) : B × List (Nat × O) :=
  -- Push an exact operand; otherwise land the stack, then apply the operand.
  if exact x = true then (st.1, push f st.2 0 x)
  else (apply (land f apply st.1 st.2) x, [])

/-- The whole read: start from the base and an empty stack, take the operands
    in commit order, then land what is left on the stack. -/
def stream (f : O → O → O) (exact : O → Bool) (apply : B → O → B)
    (b : B) (ops : List O) : B :=
  -- Run every operand through `step`, then land the final stack.
  let st := ops.foldl (step f exact apply) (b, [])
  land f apply st.1 st.2

/-- From any state, streaming the rest of the operands and landing gives what
    landing the state and applying the rest one at a time gives. Only an exact
    operand is folded, and every stack this reaches holds exact ones. -/
theorem stream_from (f : O → O → O) (exact : O → Bool) (apply : B → O → B)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true)
    (assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
      f (f x y) z = f x (f y z))
    (action : ∀ (b : B) (x y), exact x = true → exact y = true →
      apply (apply b x) y = apply b (f x y)) :
    ∀ (ops : List O) (d : B) (s : List (Nat × O)), ExactStack exact s →
      (let st := ops.foldl (step f exact apply) (d, s); land f apply st.1 st.2)
        = ops.foldl apply (land f apply d s)
  -- No operands left: both sides land the state.
  | [], _, _, _ => rfl
  -- An operand `x`, then the rest.
  | x :: xs, d, s, hs => by
      -- Take `x` through one step.
      simp only [List.foldl_cons, step]
      -- Either `x` folds exactly or it does not.
      split
      · rename_i hx
        -- Pushed: by induction, and landing after the push is applying `x`.
        rw [stream_from f exact apply closed assoc action xs d (push f s 0 x)
              (push_exact f exact closed s 0 x hs hx),
            land_push f apply exact closed assoc action d s x hs hx]
      · rename_i hx
        -- Applied on its own: by induction, from an empty stack.
        rw [stream_from f exact apply closed assoc action xs
              (apply (land f apply d s) x) [] (by intro e he; simp at he),
            land_nil]

/-- **Same value.** Reading a row by the binary-counter stream, whatever mix
    of exact and inexact operands it holds, gives what applying the operands
    to the base one at a time, in commit order, gives. Only the exact ones are
    folded, so only they need the laws. -/
theorem stream_applies_like_one_at_a_time (m : ExactFold B O) (b : B) (ops : List O) :
    stream m.fold m.exact m.apply b ops = ops.foldl m.apply b := by
  -- Start from the base and an empty stack, which lands to the base.
  unfold stream
  rw [stream_from m.fold m.exact m.apply m.closed m.assoc m.action ops b []
        (by intro e he; simp at he),
      land_nil]

/-- The binary-counter fold of a run on its own: push every operand, then
    fold the stack bottom to top; `none` for no operands. -/
def counterFold (f : O → O → O) (ops : List O) : Option O :=
  leftFold f (entries (ops.foldl (fun s x => push f s 0 x) []))

/-- Two runs that fold alike still fold alike with the same operands added
    after them. -/
theorem leftFold_append_congr (f : O → O → O) : ∀ (t l₁ l₂ : List O),
    leftFold f l₁ = leftFold f l₂ → leftFold f (l₁ ++ t) = leftFold f (l₂ ++ t)
  -- Nothing added: the runs are the ones that fold alike.
  | [], _, _, h => by simpa using h
  -- Add `y`, then the rest: both runs with `y` on the end fold alike.
  | y :: t, l₁, l₂, h => by
      -- With `y` on the end, each side is its old fold with `y` folded on.
      have hy : leftFold f (l₁ ++ [y]) = leftFold f (l₂ ++ [y]) := by
        rw [leftFold_append_single, leftFold_append_single, h]
      -- The longer runs fold alike with the rest added, by induction.
      simpa using leftFold_append_congr f t (l₁ ++ [y]) (l₂ ++ [y]) hy

/-- Pushing a run of exact operands onto a stack folds the run onto the
    stack's operands. -/
theorem counter_from (f : O → O → O) (exact : O → Bool)
    (closed : ∀ x y, exact x = true → exact y = true → exact (f x y) = true)
    (assoc : ∀ x y z, exact x = true → exact y = true → exact z = true →
      f (f x y) z = f x (f y z)) :
    ∀ (ops : List O) (s : List (Nat × O)), ExactOps exact ops → ExactStack exact s →
      leftFold f (entries (ops.foldl (fun s x => push f s 0 x) s))
        = leftFold f (entries s ++ ops)
  -- No operands: the stack is unchanged.
  | [], _, _, _ => by simp
  -- Push `x`, then the rest by induction.
  | x :: xs, s, ho, hs => by
      have hx : exact x = true := ho x (by simp)
      have hxs : ExactOps exact xs := fun p hp => ho p (by simp [hp])
      -- Take `x` off the run and push the rest by induction.
      simp only [List.foldl_cons]
      rw [counter_from f exact closed assoc xs _ hxs (push_exact f exact closed s 0 x hs hx)]
      -- The stack with `x` pushed folds like its old operands followed by `x`.
      have hpx : leftFold f (entries (push f s 0 x))
          = leftFold f (entries s ++ [x]) := by
        rw [push_fold f exact closed assoc s 0 x hs hx, leftFold_append_single]
      -- So it folds alike with the rest of the run added too.
      simpa using leftFold_append_congr f xs _ _ hpx

/-- **Same operand.** The binary-counter fold of a run of exact operands is
    its left-to-right fold, whatever its length. -/
theorem counterFold_eq_leftFold (m : ExactFold B O) (ops : List O)
    (ho : ExactOps m.exact ops) :
    counterFold m.fold ops = leftFold m.fold ops := by
  -- Start from an empty stack, which holds no operands.
  unfold counterFold
  rw [counter_from m.fold m.exact m.closed m.assoc ops [] ho
        (by intro e he; simp at he)]
  rfl

/-- **The guard is needed.** Only an operand whose every part folds exactly may
    be stacked, because the laws `assoc` and `action` are asked of those parts
    alone. Take `fold` as subtraction, which is not associative, and pretend a
    run of operands is exact (`exact` true everywhere, the guard let through):
    `[0, 1, 1, 1]` folds as `(0 - 1) - (1 - 1) = -1` on the counter and `-3`
    left to right. The two disagree, so a value that is not exact must keep
    commit order: which is what the Rust guard does for a Float64 counter,
    whose sums round. -/
theorem counterFold_ne_leftFold_without_assoc :
    counterFold (fun a b : Int => a - b) [0, 1, 1, 1]
      ≠ leftFold (fun a b : Int => a - b) [0, 1, 1, 1] := by
  -- Both sides are small enough to compute: `some (-1)` against `some (-3)`.
  decide

end OperandFold
