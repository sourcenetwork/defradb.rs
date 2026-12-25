/-!
Deciding a collection `create` from checks on the objects a document names.

A policy resource may say who may add a document to its collection, such as
`create: author->publish`: the document names an author through a field, and
whoever creates it must hold `publish` on that author. The document does not
exist yet, so the only relationships it has are the ones the node derives
from its fields (`book:<new>#author@author:<id>`). acp-rs decides `create`
over those derived relationships plus the stored grants.

The node decides the same thing before the create's transaction (and the
local engine inside it), one permission check per linked object: an arrow
`r->p` holds when some derived relationship of relation `r` links an object
on which the creator holds `p`. Unions, intersections and differences combine
the answers.

What must never happen: the node's answer differs from acp-rs's, so a create
acp-rs refuses passes the node (and takes a document ID), or one it admits is
refused. Also: an arrow whose relation the document does not carry (its field
was null) never holds, and a name that is not an arrow (which acp-rs refuses
in `create`) never admits anything.

A document can also be linked to a further object after its create, through the
relationship API. A link through a relation `create` follows files the document
under that object, so it is decided as the create of a document carrying it: the
new link stands in for whatever the document already holds in that relation, and
its links in other relations stay. What must never happen: the object the
document was created under vouches for another one, so a creator files the
document under an object it has no right on. A link through any other relation is
not this decision's business.

Rust owner: `authorize_create` and `admits` in
`crates/engine/acp/src/create_decision.rs`, over `RelationExpression` in
`crates/building-blocks/zanzibar/src/expression/mod.rs`. For a later link:
`followed_relations` and `authorize_create_through` in `create_decision.rs`, and
`check_link` in `crates/engine/acp/src/zanzibar/acp/create_gate.rs`.
-/
namespace CreateDecision

/-- A relationship the node derives from the new document's fields. -/
structure Derived where
  -- The relation it is in, such as `author`.
  relation : String
  -- The object it links, such as `author:<id>`.
  target : String
  deriving DecidableEq, Repr

/-- A `create` expression, as the parser builds it. -/
inductive Expr where
  -- `r->p`: a linked object through relation `r`, on which `p` holds.
  | arrow (relation computed : String)
  -- Any other name (`_this`, a relation or permission of the same
  -- resource); acp-rs refuses these in `create`.
  | other (name : String)
  -- `a + b`.
  | union (a b : Expr)
  -- `a & b`.
  | inter (a b : Expr)
  -- `a - b`.
  | diff (a b : Expr)
  deriving Repr

/-- acp-rs's answer: an arrow holds when some derived relationship of its
relation links an object on which the creator holds the computed name, as
the grants say (`grant computed target`). Other names hold nothing: the new
object has no relationships but the derived ones, whose subjects are objects,
not the creator. -/
def reference (grant : String → String → Bool) (derived : List Derived) : Expr → Prop
  -- Some derived relationship of this relation links a granted object.
  | .arrow r p => ∃ d ∈ derived, d.relation = r ∧ grant p d.target = true
  -- Nothing on the new object names the creator.
  | .other _ => False
  -- Either side holds.
  | .union a b => reference grant derived a ∨ reference grant derived b
  -- Both sides hold.
  | .inter a b => reference grant derived a ∧ reference grant derived b
  -- The first holds and the second does not.
  | .diff a b => reference grant derived a ∧ ¬ reference grant derived b

/-- The node's decision: each arrow asks the permission check of every
linked object of its relation, in order, and stops at the first yes. -/
def admits (check : String → String → Bool) (derived : List Derived) : Expr → Bool
  -- Filter the derived relationships to this relation, then ask each.
  | .arrow r p => (derived.filter (fun d => d.relation = r)).any (fun d => check p d.target)
  -- Never admits.
  | .other _ => false
  -- Either answer.
  | .union a b => admits check derived a || admits check derived b
  -- Both answers.
  | .inter a b => admits check derived a && admits check derived b
  -- The first answer and not the second.
  | .diff a b => admits check derived a && !admits check derived b

/-- When the node's checks answer as the grants do, the node's decision is
acp-rs's, for every expression and every set of derived relationships. -/
theorem decide_is_reference (grant : String → String → Bool) (derived : List Derived) :
    ∀ e, admits grant derived e = true ↔ reference grant derived e := by
  -- By the shape of the expression.
  intro e
  induction e with
  | arrow r p =>
    -- An arrow: `any` over the filtered list is "some member satisfies".
    simp [admits, reference, List.any_eq_true, List.mem_filter, and_assoc]
  | other n =>
    -- Never true on either side.
    simp [admits, reference]
  | union a b iha ihb =>
    -- `||` is `∨`, side by side.
    simp [admits, reference, iha, ihb]
  | inter a b iha ihb =>
    -- `&&` is `∧`, side by side.
    simp [admits, reference, iha, ihb]
  | diff a b iha ihb =>
    -- `&& !` is "and not": write each side's answer as a Boolean, rewrite
    -- the references by the two answers, then try each pair of answers.
    show (admits grant derived a && !admits grant derived b) = true ↔
      (reference grant derived a ∧ ¬ reference grant derived b)
    rw [← iha, ← ihb]
    cases admits grant derived a <;> cases admits grant derived b <;> simp

/-- An arrow through a relation the document carries no relationship of (its
bound field was null) never admits, whatever the checks say. -/
theorem arrow_needs_its_relation (check : String → String → Bool)
    (derived : List Derived) (r p : String)
    (none : ∀ d ∈ derived, d.relation ≠ r) :
    admits check derived (.arrow r p) = false := by
  -- No member survives the filter, so `any` is false.
  rw [admits, Bool.eq_false_iff]
  -- Suppose some member answered yes: it passed the filter, so its relation
  -- is `r`, which no member's is.
  intro h
  obtain ⟨d, hmem, _⟩ := List.any_eq_true.mp h
  have hd := List.mem_filter.mp hmem
  exact none d hd.1 (by simpa using hd.2)

/-- A name that is not an arrow admits nothing, alone or as the base of a
difference. -/
theorem other_never_admits (check : String → String → Bool) (derived : List Derived)
    (n : String) (e : Expr) :
    admits check derived (.other n) = false ∧
      admits check derived (.diff (.other n) e) = false := by
  -- Both reduce to `false` by definition.
  simp [admits]

/-- Whether `create` follows relation `r` through some arrow. -/
def follows (r : String) : Expr → Bool
  -- An arrow follows its own relation.
  | .arrow r' _ => r' == r
  -- Any other name follows nothing.
  | .other _ => false
  -- A combination follows what either side follows.
  | .union a b => follows r a || follows r b
  | .inter a b => follows r a || follows r b
  | .diff a b => follows r a || follows r b

/-- The links a new link is decided on: itself, and the document's links in
every other relation. The ones it already holds in the same relation are left
out. -/
def decidedOn (links : List Derived) (new : Derived) : List Derived :=
  new :: links.filter (fun d => d.relation ≠ new.relation)

/-- Whether `new` may be added to a document holding `links`: always when
`create` does not follow its relation, else as a create over `decidedOn`. -/
def linkAdmits (check : String → String → Bool) (links : List Derived)
    (new : Derived) (e : Expr) : Bool :=
  !follows new.relation e || admits check (decidedOn links new) e

/-- Under `create: r->p`, a link through `r` is admitted exactly when the
requester holds `p` on the object it names, whatever the document already
links. -/
theorem link_needs_its_own_object (check : String → String → Bool)
    (links : List Derived) (r p target : String) :
    linkAdmits check links ⟨r, target⟩ (.arrow r p) = check p target := by
  -- Every other link of relation `r` was filtered out, so only `target` is
  -- asked.
  have none : (links.filter (fun d => d.relation ≠ r)).filter
      (fun d => d.relation = r) = [] := by
    simp [List.filter_filter, List.filter_eq_nil_iff]
  simp [linkAdmits, follows, admits, decidedOn, none]

/-- Deciding on the document's own links as well would be wrong: some document
created under an object its creator holds would admit a link to one it does
not. -/
theorem an_existing_link_must_not_vouch :
    ∃ (check : String → String → Bool) (links : List Derived) (new : Derived) (e : Expr),
      admits check (new :: links) e = true ∧ linkAdmits check links new e = false :=
  -- The creator holds `p` on "own" only.
  ⟨fun _ target => target == "own", [⟨"r", "own"⟩], ⟨"r", "foreign"⟩, .arrow "r" "p",
    by decide, by decide⟩

/-- A link through a relation `create` does not follow is admitted. -/
theorem other_relations_are_free (check : String → String → Bool)
    (links : List Derived) (new : Derived) (e : Expr)
    (free : follows new.relation e = false) :
    linkAdmits check links new e = true := by
  -- The first disjunct holds.
  simp [linkAdmits, free]

/-- A link `create` follows is admitted only when a create over the same links
would be. -/
theorem a_link_is_no_wider_than_a_create (check : String → String → Bool)
    (links : List Derived) (new : Derived) (e : Expr)
    (followed : follows new.relation e = true)
    (admitted : linkAdmits check links new e = true) :
    admits check (decidedOn links new) e = true := by
  -- The first disjunct is false, so the second holds.
  simpa [linkAdmits, followed] using admitted

end CreateDecision
