/-!
The story, in plain words. A materialized view keeps its items in a cache.
The node fills the cache by running the view's own query, and that query
needs a field list. The view declares its fields; its source query names
fields too, but a lens on the view can add fields the source never names.
So the list is built from the view's fields: every plain field the view
declares, and every relation field the source query selects something of.
A relation field carries a list of its own, for the type its documents have. That
is the type of the relation the source reads, which may give it another
relation's name, such as `publisher: author { name }`.

That inner list follows the same rule, one level down, and keeps three more
kinds of names. The first are the names every type has, such
as `__typename`, when the source asks for them. The second are the names the
source gives a real collection's fields: a collection does not know that this
view calls its `title` a `heading`. The third are plain values the source gives
under the name of a relation, such as `publisher: title` for a book that also
has a publisher: the value is there, so its name is asked for with nothing
inside. A type made for the view declares all it answers, so the second kind is
not added for it.

Names that start with `_` are the node's own. The view itself leaves them out,
because a cached item gets an ID of its own. A related document keeps those
the source asks for.

A `Blob` field is always given an inner list, because a bare `Blob` select is
refused: the members the source selects, or `{ hash size local }` when it
selects none, which is what a value can answer without reading its bytes. What
counts is the field the source reads under that name, so a `Blob` given the name
of a relation is a `Blob` here.

What must never happen: a `Blob` field is asked for bare (the query would be
refused), a plain field a type declares is missing from its
list, or a name the source gives a related document is lost although the view
answers it (either value would be lost from every cached item), or a field
nobody declares or gives is asked for.

Rust owner: crates/database/views/src/selection.rs `cache_selection`,
`declared_fields`, `blob_members` and `related_fields`, used by
crates/database/db/src/view/paged.rs `DB::view_output`.
-/
namespace ViewCacheSelection

-- A field a type declares: its name, whether it is a relation, and whether the
-- source reads a Blob under it.
structure Field where
  name : String
  relation : Bool
  blob : Bool

-- One entry of a field list: a plain name, or a relation or a Blob with its
-- inner list.
inductive Entry where
  | plain (name : String)
  | related (name : String) (inner : List Entry)

-- The name an entry asks for.
def Entry.name : Entry → String
  | .plain name => name
  | .related name _ => name

-- Whether a name is one of the node's own (it starts with `_`).
def internal (name : String) : Bool :=
  name.startsWith "_"

-- The names every type has without declaring them.
def everyType : List String :=
  ["_docID", "_deleted", "__typename", "_version"]

-- What a Blob answers with when its source selects no member of it.
def blobIdentity : List Entry :=
  [.plain "hash", .plain "size", .plain "local"]

-- The members asked of a Blob: those the source selects, or else the identity.
def members (inner : List Entry) : List Entry :=
  if inner.isEmpty then blobIdentity else inner

-- The entry for one declared field. `given` holds the names the source gives at
-- this level, and `innerOf` the list of the type the source reads there, which is
-- empty when the source selects nothing of it.
def entry (given : List String) (innerOf : String → List Entry) (f : Field) : Option Entry :=
  -- A relation is asked for only with something inside.
  if f.relation then
    if (innerOf f.name).isEmpty then none else some (.related f.name (innerOf f.name))
  -- A plain field is asked for, one of the node's own only when the source does.
  else if internal f.name && !given.contains f.name then none
  -- A Blob is never asked for bare.
  else if f.blob then some (.related f.name (members (innerOf f.name)))
  else some (.plain f.name)

-- The entries of a type's declared fields.
def declared (given : List String) (innerOf : String → List Entry) (fields : List Field) :
    List Entry :=
  fields.filterMap (entry given innerOf)

-- The view's own list: the node's own names the source gives do not count.
def selection (given : List String) (innerOf : String → List Entry) (fields : List Field) :
    List Entry :=
  declared (given.filter (fun name => !internal name)) innerOf fields

-- Whether a name the source gives is added to a related type's list. `plain`
-- says that the source gives the name with nothing inside, and `made` that the
-- type was made for the view.
def added (made : Bool) (plain : String → Bool) (fields : List Field) (name : String) : Bool :=
  -- The type has a relation of that name, and the source gives a plain value.
  fields.any (fun f => f.name == name && f.relation) && plain name ||
  -- Or the type does not declare it, and every type has it or it is a collection.
  !fields.any (fun f => f.name == name) && (everyType.contains name || !made)

-- A related type's list: its declared fields, then the added names. An added
-- name keeps what the source selects inside it, which this model leaves out.
def relatedSelection (made : Bool) (plain : String → Bool) (given : List String)
    (innerOf : String → List Entry) (fields : List Field) : List Entry :=
  declared given innerOf fields ++ (given.filter (added made plain fields)).map .plain

-- Every plain field a type declares, other than the node's own and Blobs, is in
-- its list, whatever the source query names.
theorem plain_field_declared (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (f : Field) (isDeclared : f ∈ fields) (plain : f.relation = false)
    (notBlob : f.blob = false) (own : internal f.name = false) :
    Entry.plain f.name ∈ declared given innerOf fields := by
  -- The entry comes from the field itself.
  refine List.mem_filterMap.mpr ⟨f, isDeclared, ?_⟩
  -- A plain field that is not the node's own always gives its name.
  simp [entry, plain, notBlob, own]

-- Every Blob field a type declares, other than the node's own, is in its list with
-- an inner list: what the source selects of it, the identity otherwise.
theorem blob_field_selects_an_inner (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (f : Field) (isDeclared : f ∈ fields) (plain : f.relation = false)
    (blob : f.blob = true) (own : internal f.name = false) :
    Entry.related f.name (members (innerOf f.name)) ∈ declared given innerOf fields := by
  -- The entry comes from the field itself.
  refine List.mem_filterMap.mpr ⟨f, isDeclared, ?_⟩
  -- A Blob that is not the node's own always gives its name with its members.
  simp [entry, plain, blob, own]

-- The members asked of a Blob are never none, so it is never asked for bare.
theorem members_not_empty (inner : List Entry) : members inner ≠ [] := by
  -- The source selects none, and the identity has three, or it selects some.
  cases inner <;> simp [members, blobIdentity]

-- So the view's own list holds every plain field the view declares.
theorem plain_field_selected (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (f : Field) (isDeclared : f ∈ fields) (plain : f.relation = false)
    (notBlob : f.blob = false) (own : internal f.name = false) :
    Entry.plain f.name ∈ selection given innerOf fields :=
  -- The view's list is the declared list with fewer given names.
  plain_field_declared _ innerOf fields f isDeclared plain notBlob own

-- Every entry made from declared fields names a declared field.
theorem declared_is_declared (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (e : Entry) (chosen : e ∈ declared given innerOf fields) :
    ∃ f ∈ fields, f.name = e.name := by
  -- Unpack the filterMap: e came from some declared field.
  obtain ⟨f, isDeclared, made⟩ := List.mem_filterMap.mp chosen
  -- That field is the one.
  refine ⟨f, isDeclared, ?_⟩
  -- Each way an entry is made keeps the field's own name.
  unfold entry at made
  split at made
  · -- A relation: with an empty inner list there is no entry, else it has the name.
    split at made
    · cases made
    · cases made; rfl
  · -- Any other field: a name left out gives no entry, else it has the name.
    split at made
    · cases made
    · -- A Blob and a plain field both keep it.
      split at made
      · cases made; rfl
      · cases made; rfl

-- Every entry of the view's own list names a field the view declares.
theorem selected_is_declared (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (e : Entry) (chosen : e ∈ selection given innerOf fields) :
    ∃ f ∈ fields, f.name = e.name :=
  -- The view's list is the declared list with fewer given names.
  declared_is_declared _ innerOf fields e chosen

-- A name the source gives a related document is in the related type's list when
-- the type does not declare it and the view answers it all the same.
theorem given_name_kept (made : Bool) (plain : String → Bool) (given : List String)
    (innerOf : String → List Entry) (fields : List Field) (name : String)
    (isGiven : name ∈ given) (undeclared : ∀ f ∈ fields, f.name ≠ name)
    (answered : name ∈ everyType ∨ made = false) :
    Entry.plain name ∈ relatedSelection made plain given innerOf fields := by
  -- It is one of the added names, the second part of the list.
  refine List.mem_append.mpr (Or.inr (List.mem_map.mpr ⟨name, ?_, rfl⟩))
  -- The source gives it; what is left is that `added` says yes.
  refine List.mem_filter.mpr ⟨isGiven, ?_⟩
  -- No declared field has the name, and one of the two reasons holds.
  simp only [added, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', List.any_eq_false,
    List.contains_iff_mem, beq_iff_eq]
  exact Or.inr ⟨undeclared, answered⟩

-- A plain value the source gives under the name of a relation is in the list,
-- whatever kind of type it is.
theorem plain_value_kept (made : Bool) (plain : String → Bool) (given : List String)
    (innerOf : String → List Entry) (fields : List Field) (f : Field)
    (isDeclared : f ∈ fields) (relation : f.relation = true) (isGiven : f.name ∈ given)
    (isPlain : plain f.name = true) :
    Entry.plain f.name ∈ relatedSelection made plain given innerOf fields := by
  -- It is one of the added names, the second part of the list.
  refine List.mem_append.mpr (Or.inr (List.mem_map.mpr ⟨f.name, ?_, rfl⟩))
  -- The source gives it; what is left is that `added` says yes.
  refine List.mem_filter.mpr ⟨isGiven, ?_⟩
  -- The relation itself is the field of that name.
  simp only [added, Bool.and_eq_true, Bool.or_eq_true, List.any_eq_true, beq_iff_eq]
  exact Or.inl ⟨⟨f, isDeclared, rfl, relation⟩, isPlain⟩

-- A type made for the view is asked only for what it declares or every type has.
theorem made_type_is_declared (plain : String → Bool) (given : List String)
    (innerOf : String → List Entry) (fields : List Field) (e : Entry)
    (chosen : e ∈ relatedSelection true plain given innerOf fields) :
    (∃ f ∈ fields, f.name = e.name) ∨ e.name ∈ everyType := by
  -- The entry is in one of the two parts of the list.
  cases List.mem_append.mp chosen with
  | inl fromType => exact Or.inl (declared_is_declared given innerOf fields e fromType)
  | inr fromSource =>
    -- An added name: a relation the type declares, or a name every type has.
    obtain ⟨name, kept, same⟩ := List.mem_map.mp fromSource
    have yes := (List.mem_filter.mp kept).2
    simp only [added, Bool.and_eq_true, Bool.or_eq_true, Bool.not_true, Bool.false_eq_true,
      or_false, List.contains_iff_mem, List.any_eq_true, beq_iff_eq] at yes
    cases yes with
    | inl relation =>
      obtain ⟨⟨f, isDeclared, named, _⟩, _⟩ := relation
      exact Or.inl ⟨f, isDeclared, named.trans (same ▸ rfl)⟩
    | inr every => exact Or.inr (same ▸ every.2)

-- No relation or Blob is asked for with nothing inside, which the node would refuse.
theorem no_empty_relation (given : List String) (innerOf : String → List Entry)
    (fields : List Field) (name : String) :
    Entry.related name [] ∉ declared given innerOf fields := by
  -- Suppose it is there: it came from some declared field.
  intro chosen
  obtain ⟨f, _, made⟩ := List.mem_filterMap.mp chosen
  -- Only a relation or a Blob gives such an entry, and never with an empty list.
  unfold entry at made
  split at made
  · split at made
    · cases made
    · rename_i notEmpty
      injection made with same
      injection same with _ empty
      exact notEmpty (by simp [empty])
  · split at made
    · cases made
    · split at made
      · injection made with same
        injection same with _ empty
        exact members_not_empty _ empty
      · injection made with same
        cases same

end ViewCacheSelection
