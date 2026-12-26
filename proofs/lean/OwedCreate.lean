/-!
Deciding a create under a parent whose registration the node still owes Vera.

A collection's `create`, such as `parent->update`, asks whether the creator
holds `update` on the parent. For a parent Vera holds, Vera's state answers.
For one it does not hold yet, the node reads the permission's expression over
what it recorded when the parent was made: who made it (its owner), the
relationships its registration carries, and the grants its creator staged. An
arrow leads to another object, which again is owed or held by Vera.

What must never happen: the node admits somebody the parent, once registered
exactly as recorded, would refuse. Vera may know more by then (a relationship
added elsewhere), so more relationships must never turn a yes into a no. A
difference does that, so on an owed object it admits nobody. And a record that
is not live (Vera refused it, or it lacks a credential) must admit nobody,
whatever it says.

When a takeover voids what Vera had confirmed, the node sends it all again, and
a document waits for the grants its creator may have been admitted on. What
must never happen: a grant that counted is left out, for Vera would then refuse
the document for good. A grant of a name the decision never asks for cannot
count, so it may be left out.

Rust owner: `OwedCreate` in `crates/engine/acp/src/owed_create.rs`; for the
names a decision asks for, `asked_names` there. The order
in which the registrations are then sent is `proofs/tla/OwedParent.tla`.
-/
namespace OwedCreate

/-- The expression of a permission or relation. -/
inductive Expr where
  -- The owner of the object.
  | owner
  -- A relation held directly.
  | direct (relation : String)
  -- `r->p`: a linked object through relation `r`, on which `p` holds.
  | arrow (relation computed : String)
  -- `a + b`.
  | union (a b : Expr)
  -- `a & b`.
  | inter (a b : Expr)
  -- `a - b`.
  | diff (a b : Expr)

/-- What is known of one object, for one fixed actor. -/
structure Facts where
  -- Whether the actor owns it.
  owns : Bool
  -- The relations the actor holds on it directly.
  holds : List String
  -- The objects it links, each with its relation.
  links : List (String × String)

/-- An object's record on the node. -/
structure Record where
  -- Whether it waits for its first sending with a credential.
  live : Bool
  -- What it says.
  facts : Facts

/-- One expression over `facts`, asking `next` about linked objects. A
difference is decided by `minus`. -/
def eval (minus : Bool → Bool → Bool) (next : String → String → Bool)
    (facts : Facts) : Expr → Bool
  | .owner => facts.owns
  | .direct r => facts.holds.contains r
  | .arrow r p => facts.links.any (fun l => l.1 == r && next l.2 p)
  | .union a b => eval minus next facts a || eval minus next facts b
  | .inter a b => eval minus next facts a && eval minus next facts b
  | .diff a b => minus (eval minus next facts a) (eval minus next facts b)

/-- The node's answer: Vera's for an object it holds (`none` recorded), and the
record's while it is live. Depth is bounded; past the bound nothing holds. -/
def decide (policy : String → String → Expr) (vera : String → String → Bool)
    (records : String → Option Record) : Nat → String → String → Bool
  | 0, _, _ => false
  | n + 1, object, name =>
    match records object with
    | none => vera object name
    | some record =>
      record.live &&
        eval (fun _ _ => false) (decide policy vera records n) record.facts
          (policy object name)

/-- The answer once every recorded object is registered with `registered`,
where a difference is a difference. -/
def settled (policy : String → String → Expr) (vera : String → String → Bool)
    (records : String → Option Record) (registered : String → Facts) :
    Nat → String → String → Bool
  | 0, _, _ => false
  | n + 1, object, name =>
    match records object with
    | none => vera object name
    | some _ =>
      eval (fun a b => a && !b) (settled policy vera records registered n)
        (registered object) (policy object name)

/-- `more` says everything `less` says. -/
def Extends (less more : Facts) : Prop :=
  (less.owns = true → more.owns = true) ∧
  (∀ r, r ∈ less.holds → r ∈ more.holds) ∧
  (∀ l, l ∈ less.links → l ∈ more.links)

/-- An expression that holds over less, with differences refused, holds over
more, when the linked objects' answers only turn from no to yes. -/
theorem eval_mono (next next' : String → String → Bool) (less more : Facts)
    (known : Extends less more)
    (grows : ∀ o p, next o p = true → next' o p = true) :
    ∀ e, eval (fun _ _ => false) next less e = true →
      eval (fun a b => a && !b) next' more e = true := by
  obtain ⟨owns, holds, links⟩ := known
  -- By the shape of the expression.
  intro e
  induction e with
  | owner => exact owns
  | direct r =>
    intro h
    simp only [eval, List.contains_iff_mem] at h ⊢
    exact holds r h
  | arrow r p =>
    -- The same link is there, and its object still answers yes.
    intro h
    simp only [eval, List.any_eq_true, Bool.and_eq_true] at h ⊢
    obtain ⟨l, member, same, yes⟩ := h
    exact ⟨l, links l member, same, grows _ _ yes⟩
  | union a b iha ihb =>
    intro h
    simp only [eval, Bool.or_eq_true] at h ⊢
    exact h.imp iha ihb
  | inter a b iha ihb =>
    intro h
    simp only [eval, Bool.and_eq_true] at h ⊢
    exact h.imp iha ihb
  | diff a b _ _ =>
    -- Refused, so there is nothing to show.
    intro h
    simp [eval] at h

/-- Whoever the node admits holds the name once the recorded objects are
registered with at least what their records say. -/
theorem admitted_holds_once_registered (policy : String → String → Expr)
    (vera : String → String → Bool) (records : String → Option Record)
    (registered : String → Facts)
    (faithful : ∀ o record, records o = some record →
      Extends record.facts (registered o)) :
    ∀ n o p, decide policy vera records n o p = true →
      settled policy vera records registered n o p = true := by
  -- By the depth still allowed.
  intro n
  induction n with
  | zero => intro o p h; simp [decide] at h
  | succ n ih =>
    intro o p h
    unfold decide at h
    unfold settled
    split at h
    · -- Vera holds the object: the same answer.
      next none => simpa [none] using h
    · -- The node's record: it is live and its expression holds.
      next record found =>
        rw [Bool.and_eq_true] at h
        exact eval_mono _ _ _ _ (faithful o record found) ih _ h.2

/-- A record that is not live admits nobody. -/
theorem a_dead_record_admits_nobody (policy : String → String → Expr)
    (vera : String → String → Bool) (records : String → Option Record)
    (n : Nat) (o p : String) (record : Record)
    (recorded : records o = some record) (dead : record.live = false) :
    decide policy vera records n o p = false := by
  cases n with
  | zero => rfl
  | succ n => simp [decide, recorded, dead]

/-- Taking a difference on an owed object at its word would be wrong: what the
record lacks and Vera holds can refuse what the node admitted. -/
theorem a_difference_must_not_admit :
    ∃ (less more : Facts) (e : Expr), Extends less more ∧
      eval (fun a b => a && !b) (fun _ _ => false) less e = true ∧
      eval (fun a b => a && !b) (fun _ _ => false) more e = false :=
  -- Somebody banned meanwhile.
  ⟨⟨true, [], []⟩, ⟨true, ["banned"], []⟩, .diff .owner (.direct "banned"),
    ⟨id, by simp, by simp⟩, by decide, by decide⟩

/-- The names an expression asks for: the relations it reads and, through an
arrow, the name it computes on the linked object. -/
def names : Expr → List String
  -- Ownership asks for no name.
  | .owner => []
  | .direct r => [r]
  -- The relation it follows, and the name it computes there.
  | .arrow r p => [r, p]
  -- Both sides, whatever joins them.
  | .union a b => names a ++ names b
  | .inter a b => names a ++ names b
  | .diff a b => names a ++ names b

/-- `f` and `g` differ at most in names that are not `asked`. -/
def SameAsked (asked : String → Prop) (f g : Facts) : Prop :=
  f.owns = g.owns ∧
  (∀ r, asked r → f.holds.contains r = g.holds.contains r) ∧
  (∀ r, asked r → ∀ q : String → Bool,
    f.links.any (fun l => l.1 == r && q l.2) = g.links.any (fun l => l.1 == r && q l.2))

/-- One expression answers the same over facts that differ only in names it
does not ask for. -/
theorem eval_asked (minus : Bool → Bool → Bool) (next next' : String → String → Bool)
    (asked : String → Prop) (f g : Facts) (same : SameAsked asked f g)
    (nexts : ∀ o p, asked p → next o p = next' o p) :
    ∀ e, (∀ n ∈ names e, asked n) → eval minus next f e = eval minus next' g e := by
  obtain ⟨owns, holds, links⟩ := same
  -- By the shape of the expression.
  intro e
  induction e with
  | owner => intro _; exact owns
  | direct r => intro h; exact holds r (h r (by simp [names]))
  | arrow r p =>
    -- The computed name is asked for, so linked objects answer the same.
    intro h
    have computed : (fun o => next o p) = (fun o => next' o p) :=
      funext fun o => nexts o p (h p (by simp [names]))
    have followed := links r (h r (by simp [names])) (fun o => next o p)
    simp only [eval]
    rw [followed]
    simp only [congrFun computed]
  | union a b iha ihb =>
    intro h
    simp only [names, List.mem_append] at h
    simp only [eval, iha fun n m => h n (.inl m), ihb fun n m => h n (.inr m)]
  | inter a b iha ihb =>
    intro h
    simp only [names, List.mem_append] at h
    simp only [eval, iha fun n m => h n (.inl m), ihb fun n m => h n (.inr m)]
  | diff a b iha ihb =>
    intro h
    simp only [names, List.mem_append] at h
    simp only [eval, iha fun n m => h n (.inl m), ihb fun n m => h n (.inr m)]

/-- Leaving out a grant of a name never asked for changes no answer: `asked`
holds with a name every name its expression asks for, on any object. -/
theorem an_unasked_name_changes_nothing (policy : String → String → Expr)
    (vera : String → String → Bool) (records : String → Option Record)
    (all fewer : String → Facts) (asked : String → Prop)
    (closed : ∀ o p, asked p → ∀ n ∈ names (policy o p), asked n)
    (same : ∀ o, SameAsked asked (all o) (fewer o)) :
    ∀ n o p, asked p →
      settled policy vera records all n o p = settled policy vera records fewer n o p := by
  -- By the depth still allowed.
  intro n
  induction n with
  | zero => intro o p _; rfl
  | succ n ih =>
    intro o p h
    unfold settled
    split
    · -- Vera holds the object: the same answer.
      rfl
    · -- Sent again: its expression asks only for names in `asked`.
      exact eval_asked _ _ _ asked _ _ (same o) (fun o p h => ih o p h) _ (closed o p h)

/-- An archive can spare its actor's history only while registration permits reads.
The same visibility guard applies to using a staged parent as evidence.
Rust checks this in query's txn/context.rs (spared_by_owed_archive) and
acp's pending.rs (PendingRegistration::vouches). -/
def usable (hidden authorized : Bool) : Bool :=
  -- The actor's authority never overrides a hidden registration.
  !hidden && authorized

/-- Neither an archive nor a renewed credential exposes a hidden create. -/
theorem hidden_denies_use (authorized : Bool) : usable true authorized = false := by
  -- Visibility is checked before the exception.
  simp [usable]

end OwedCreate
