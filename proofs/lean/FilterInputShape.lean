/-!
# Filter input validation skips variable positions

A request writes a filter as a literal, and may put a variable anywhere
inside it. graphql-go checks the literal's keys against the filter's input
type, treating every variable as valid: the variable's value is checked
later, by coercion. So the literal's errors must never depend on what a
variable holds. In the Rust code the filter's conditions already hold each
variable's value, and the walk skips the positions the parser recorded.

What must never happen: a variable's value adds or hides a literal error.

This models `literal` in
`crates/engine/query/src/query_parse/filter_shape/walk.rs`, which
`check` (in `crates/engine/query/src/query_parse/filter_shape/mod.rs`) runs on every filter
`validate_operation` sees: selects, relation selections and `GROUP`,
`_commits` and the `links` and `heads` below it or a `_version`, mutation
filters, and aggregate selectors parsed by
`parse_aggregate_target_obj` and `parse_aggregate_target_from_json` in
`query_parse/aggregates.rs`. `truncate_` is checked before
`Mutation::truncate_filter` folds its `docID` list in.
-/
namespace FilterInputShape

-- A filter value, with an object written as a list of fields.
inductive Value where
  -- A variable's position, holding the value it was given.
  | filled : String → Value → Value
  -- A plain value with no keys to check (a number, a string).
  | scalar : Value
  -- The end of an object's fields.
  | done : Value
  -- One field (its key and value), then the object's other fields.
  | field : String → Value → Value → Value

-- The literal check: every key the input type at `path` does not define is
-- an error at that key, and its value is not looked into, since there is no
-- type to check it against (`literal_fields` stops at `Field::Unknown`); a
-- variable position is never looked into either.
def walk (defined : List String → String → Bool) (path : List String) : Value → List (List String)
  -- A variable is assumed valid here.
  | .filled _ _ => []
  -- A plain value has no keys.
  | .scalar => []
  -- No fields left.
  | .done => []
  -- A defined key: its value's errors, then the others'. An undefined key:
  -- that key's one error, then the others'.
  | .field k v rest =>
      (if defined path k then walk defined (path ++ [k]) v else [path ++ [k]])
        ++ walk defined path rest

-- Below an undefined key nothing is reported: `{nope: {deeper: 1}}` gives
-- the one error at `nope`, never a second at `deeper`.
theorem unknown_key_is_one_error
    (defined : List String → String → Bool) (path : List String) (k : String) (v : Value)
    (hk : defined path k = false) :
    walk defined path (.field k v .done) = [path ++ [k]] := by
  -- The key is undefined, so its value is skipped and no fields follow.
  simp [walk, hk]

-- Forget every variable's value, keeping only where the variable was.
def erase : Value → Value
  -- The position stays; the value is replaced by nothing to check.
  | .filled n _ => .filled n .done
  -- Plain values stay.
  | .scalar => .scalar
  -- The end stays.
  | .done => .done
  -- Fields are erased one by one.
  | .field k v rest => .field k (erase v) (erase rest)

-- The literal's errors are the same whatever its variables hold.
theorem literal_walk_skips_variable_positions
    (defined : List String → String → Bool) (path : List String) (v : Value) :
    walk defined path v = walk defined path (erase v) := by
  -- By induction on the value, at every path.
  induction v generalizing path with
  -- A variable: both sides are empty.
  | filled n x _ => rfl
  -- A plain value: both sides are empty.
  | scalar => rfl
  -- The end: both sides are empty.
  | done => rfl
  -- A field: its own error is unchanged, and both parts follow by induction.
  | field k x rest ihx ihrest =>
      simp only [walk, erase]
      rw [ihx, ihrest]

-- Two fillings of the same variable give the same literal errors.
theorem variable_value_never_matters
    (defined : List String → String → Bool) (path : List String) (n : String) (x y : Value) :
    walk defined path (.filled n x) = walk defined path (.filled n y) := by
  -- Neither side looks inside the variable.
  rfl

/-!
## A variable that fills a whole list is still checked

After the literal check, coercion checks each variable's value against the
input type at its position. `walk::shape_at` finds that type by following the
variable's path from the filter's root, and `filter_shape::check` skips the
variable when `shape_at` finds nothing. A variable can stand for a whole
`_and` or `_or` list (`_and: $c`): its path ends on a key whose value is a
list. If `shape_at` dropped that path, a bad list would never be checked.

What must never happen: a variable at a list key is skipped. This models
`shape_at` and `variable_list` in
`crates/engine/query/src/query_parse/filter_shape/walk.rs`. For the model, the
type a key leads to depends only on the key, which is all the theorem needs.
-/

-- One step down a filter path: a key of an object, or an element of a list.
inductive Step where
  -- An object key.
  | key : String → Step
  -- A list element, by its place.
  | index : Nat → Step

-- Where a key leads: nowhere (the type lacks it), one value, or a list.
inductive Lead where
  -- The type does not define the key.
  | unknown
  -- The key holds one value.
  | one
  -- The key holds a list of values.
  | listOf

-- Follows `path`, `inList` saying whether the last key led to a list. The
-- answer is whether the path ends on a list, or `none` when it leaves the
-- input types.
def shapeAt (lead : String → Lead) : Bool → List Step → Option Bool
  -- The path is used up: say whether it ended on a list.
  | inList, [] => some inList
  -- An element of the list the last key led to.
  | true, .index _ :: rest => shapeAt lead false rest
  -- An element where there is no list: outside the input types.
  | false, .index _ :: _ => none
  -- A key: follow where it leads.
  | _, .key k :: rest =>
      match lead k with
      -- An undefined key: outside the input types.
      | .unknown => none
      -- One value: carry on.
      | .one => shapeAt lead false rest
      -- A list: the next step may be one of its elements.
      | .listOf => shapeAt lead true rest

-- A path `shapeAt` follows, extended by a key that leads to a list, is still
-- followed, and ends on a list: the variable there is checked as a list.
theorem whole_list_variable_is_checked
    (lead : String → Lead) (k : String) (hk : lead k = .listOf) :
    ∀ (path : List Step) (b : Bool) (x : Bool),
      shapeAt lead b path = some x → shapeAt lead b (path ++ [.key k]) = some true := by
  -- By induction on the path, from any starting list flag.
  intro path
  induction path with
  -- An empty path: the one key leads to a list.
  | nil =>
      intro b x _
      cases b <;> simp [shapeAt, hk]
  -- A step, then the rest of the path.
  | cons s rest ih =>
      intro b x h
      cases s with
      -- A key: whichever way it leads, the rest follows by induction.
      | key k' =>
          cases hl : lead k' with
          -- An undefined key cannot be followed, so the premise is false.
          | unknown => cases b <;> simp [shapeAt, hl] at h
          -- One value: the rest starts outside a list.
          | one =>
              cases b <;> simp [shapeAt, hl] at h ⊢ <;> exact ih false x h
          -- A list: the rest starts inside it.
          | listOf =>
              cases b <;> simp [shapeAt, hl] at h ⊢ <;> exact ih true x h
      -- An element: only inside a list, and the rest follows by induction.
      | index i =>
          cases b with
          -- Outside a list the premise is false.
          | false => simp [shapeAt] at h
          -- Inside a list the rest starts outside one.
          | true =>
              simp [shapeAt] at h ⊢
              exact ih false x h

/-!
## Literal errors win across every root, excluded mutations included

A request can have several roots (two collections in one query, several
mutations), and a mutation `@skip` or `@include` leaves out still has its
filters checked, because graphql-go validates the whole document before
anything runs. Each root yields at most one literal error and at most one
variable error. graphql-go reports literal errors first: a variable error is
only the answer when no root at all has a literal error.

What must never happen: a variable error under an earlier root hides a
literal error under a later one, or an excluded mutation's error is dropped.

This models `filter_shape::check` and `Found` in
`crates/engine/query/src/query_parse/filter_shape/mod.rs`, which
`check_filter_shapes` in `crates/engine/query/src/query_parse/validation.rs`
runs over every root, and over `mutations` then `excluded` for a mutation.
-/

-- What one root's check found: maybe a literal error, maybe a variable error.
structure Outcome where
  -- The root's literal error, if any.
  literal : Option String
  -- The root's variable error, if any.
  coerced : Option String

-- Keep the first literal error and the first variable error seen so far.
def absorb (found : Outcome) (root : Outcome) : Outcome :=
  -- Each kind keeps what it had, or else takes this root's.
  { literal := found.literal.or root.literal, coerced := found.coerced.or root.coerced }

-- Run every root's outcome into one, in request order, from nothing found.
def combine (roots : List Outcome) : Outcome :=
  -- Fold left from an empty outcome.
  roots.foldl absorb ⟨none, none⟩

-- The answer: a literal error if there is one, else a variable error.
def answer (o : Outcome) : Option String :=
  -- Literal first, as graphql-go validates before it coerces.
  o.literal.or o.coerced

-- Folding never loses a literal error once one is held.
theorem foldl_keeps_literal (roots : List Outcome) (found : Outcome) (e : String)
    (h : found.literal = some e) : (roots.foldl absorb found).literal = some e := by
  -- By induction on the roots left, from any outcome holding the error.
  induction roots generalizing found with
  -- No roots left: the outcome is unchanged.
  | nil => simpa using h
  -- One more root: absorbing it keeps the held literal error.
  | cons r rest ih =>
      apply ih
      simp [absorb, h]

-- Folding from any start, a root with a literal error leaves one held.
theorem foldl_finds_literal (roots : List Outcome) (start r : Outcome) (e : String)
    (hr : r ∈ roots) (he : r.literal = some e) :
    ∃ e', (roots.foldl absorb start).literal = some e' := by
  -- By induction on the roots, from any starting outcome.
  induction roots generalizing start with
  -- No roots: the premise that `r` is among them is false.
  | nil => simp at hr
  -- One root `x`, then the others.
  | cons x rest ih =>
      simp only [List.foldl]
      cases hx : (absorb start x).literal with
      -- Nothing held after `x`: so `r` is not `x`, and is among the others.
      | none =>
          have hne : r ≠ x := by
            -- `x` added no literal error, but `r` has one, so they differ.
            intro hrx
            subst hrx
            cases hs : start.literal <;> simp [absorb, hs, he] at hx
          have hrest : r ∈ rest := by
            -- `r` is in the list and is not its head.
            simpa [hne] using hr
          exact ih (absorb start x) hrest
      -- A literal error is held after `x`: the fold keeps it.
      | some e' => exact ⟨e', foldl_keeps_literal rest _ e' hx⟩

-- If any root has a literal error, the answer is a literal error, never a
-- variable error.
theorem literal_anywhere_wins (roots : List Outcome) (r : Outcome) (e : String)
    (hr : r ∈ roots) (he : r.literal = some e) :
    ∃ e', answer (combine roots) = some e' ∧ (combine roots).literal = some e' := by
  -- The combined outcome holds a literal error, and the answer takes it.
  obtain ⟨e', h⟩ := foldl_finds_literal roots ⟨none, none⟩ r e hr he
  exact ⟨e', by simp [answer, combine, h], h⟩

-- An excluded mutation with a literal error fails the request too.
theorem excluded_literal_is_reported (run excluded : List Outcome) (r : Outcome) (e : String)
    (hr : r ∈ excluded) (he : r.literal = some e) :
    ∃ e', answer (combine (run ++ excluded)) = some e' := by
  -- The excluded root is among all the roots checked.
  obtain ⟨e', h, _⟩ := literal_anywhere_wins (run ++ excluded) r e (by simp [hr]) he
  exact ⟨e', h⟩

/-!
## A repeated selector keeps the spelling whose error comes first

A request may write the same selection twice, once with its selector written
out and once with a variable that holds the same thing. The parser keeps one of
the two. Their mistake is the same, but it is a literal error for the written
one and a variable error for the other, and a literal error is reported first.

What must never happen: which of the two came first decides which error the
request gets.

This models `keep_literal_selectors` in
`crates/engine/query/src/query_parse/parser.rs`.
-/

-- A selector as the request spells it.
structure Spelling where
  -- Whether a variable gives it.
  fromVariable : Bool
  -- The mistake in it, if any.
  mistake : Option String

-- What checking one selector finds.
def Spelling.outcome (s : Spelling) : Outcome :=
  -- A variable's mistake is a variable error, a written one's a literal error.
  if s.fromVariable then ⟨none, s.mistake⟩ else ⟨s.mistake, none⟩

-- The spelling kept of two equal selectors, the first one met and its repeat.
def keep (first again : Spelling) : Spelling :=
  -- The repeat replaces the first only to turn a variable into a written one.
  if first.fromVariable && !again.fromVariable then again else first

-- Promise: when either spelling is written out, their mistake is a literal
-- error, whichever came first.
theorem repeated_mistake_is_literal (first again : Spelling) (e : String)
    (hf : first.mistake = some e) (ha : again.mistake = some e)
    (h : first.fromVariable = false ∨ again.fromVariable = false) :
    (keep first again).outcome.literal = some e := by
  -- Look at each of the two: written out, or from a variable.
  cases hv : first.fromVariable <;> cases hw : again.fromVariable <;>
    simp_all [keep, Spelling.outcome]

/-!
## An aggregate that answers has calculated a number

`AVG(books: {field: rating})` holds a selector: the object after `books:`.
Its input type lists the keys it may hold, and the fields `field` may name,
which are the numeric ones. A variable may give something that is no object at
all, such as `7`. An aggregate that skips this check still runs: it finds no
numbers and answers `0` or `null`, or ignores the selector and counts every
document, which reads like a real result.

Inside a document an aggregate can also read the document's own values:
`SUM(scores: {})` adds up a list of numbers, and `MAX(age: {})` reads one. There
is nothing to name there, so such a selector has no `field`. What has to be
right instead is `scores` or `age` itself.

A selector may instead give the time between two dates, `{duration: {from:
createdAt, to: closedAt, unit: DAYS}}`, which `SUM`, `AVG`, `MIN` and `MAX`
take in place of a `field`. Giving both is refused with one error that says
which two keys clash, and nothing else. `EARLIEST` and `LATEST` take a `field`
that names a date, and no duration.

What must never happen: a selector that is no object, has an unknown key, or
reads something that is not a number (a date, for `EARLIEST` and `LATEST`), is
accepted; or one that gives both a field and a duration. `COUNT` takes no
`field`, so over documents only the first two apply to it.

This models `check` in
`crates/engine/query/src/query_parse/filter_shape/selector.rs`.
-/

-- What is wrong with a selector, one entry per message.
inductive Fault where
  -- The value is not an object.
  | notAnObject
  -- A key the input type does not have.
  | unknownKey : String → Fault
  -- `field` names something that is not a number.
  | notANumber : String → Fault
  -- `field` was left out, and no duration was given.
  | noField
  -- Both `field` and `duration` were given.
  | bothGiven
  -- The duration has a part that is wrong: an unknown key, a missing or invalid
  -- `from`, `to` or `unit`.
  | badDuration
  -- The aggregate can't read the field it was given, such as `SUM(name: {})`.
  | notTaken

-- What an aggregate reads from.
inductive Host where
  -- Documents: a collection, `GROUP` or a relation. `field` picks the value.
  | documents
  -- The document's own list or number. The flag says the aggregate takes it.
  | values : Bool → Host

-- What a request gives as a selector.
inductive Selector where
  -- Something else than an object, which only a variable can give.
  | other
  -- An object with these keys, what its `field` names if it has one, and
  -- whether it gives a `duration` the aggregate takes. For `COUNT`, `EARLIEST`
  -- and `LATEST` the flag is false, and a `duration` key is just an unknown key.
  | object : List String → Option String → Bool → Selector

-- One fault for each key the input type lacks, in order.
def unknownKeys (defined : String → Bool) (keys : List String) : List Fault :=
  -- Keep the keys that are not defined, and report each.
  (keys.filter (fun k => !defined k)).map .unknownKey

-- Every fault of a selector. `counts` says the aggregate is `COUNT`. `number`
-- says a name may be calculated: a numeric field (a date field for `EARLIEST`
-- and `LATEST`), or over `GROUP` also a number the inner `GROUP` selects.
-- `durationOk` says the duration, when one is given, is well formed.
def faults (counts : Bool) (defined number : String → Bool) (durationOk : Bool) :
    Host → Selector → List Fault
  -- A field the aggregate can't read: refused whatever the selector is.
  | .values false, _ => [.notTaken]
  -- Not an object: nothing else can be said about it.
  | .values true, .other => [.notAnObject]
  -- The same over documents.
  | .documents, .other => [.notAnObject]
  -- The document's own values: only the keys can be wrong.
  | .values true, .object keys _ _ => unknownKeys defined keys
  -- Documents. `COUNT` has no `field` or `duration`: only the keys can be wrong.
  | .documents, .object keys named hasDuration =>
    if counts then unknownKeys defined keys
    -- A `field` and a `duration` together: that one error, nothing else. The key
    -- alone counts, so `field: null` clashes too.
    else if hasDuration = true ∧ (named.isSome = true ∨ "field" ∈ keys) then [.bothGiven]
    else
      match named, hasDuration with
      -- A duration alone: each key the type lacks, then what is wrong with it.
      | _, true => unknownKeys defined keys ++ (if durationOk then [] else [.badDuration])
      -- Neither: each key the type lacks, then `field` is required.
      | none, false => unknownKeys defined keys ++ [.noField]
      -- A field alone: each key the type lacks, then fine only when it may be calculated.
      | some f, false => unknownKeys defined keys ++ (if number f then [] else [.notANumber f])

-- No fault about keys means every key is known.
theorem no_unknown_key (defined : String → Bool) (keys : List String)
    (h : unknownKeys defined keys = []) : ∀ k ∈ keys, defined k = true := by
  -- An empty report means nothing was filtered out.
  simpa [unknownKeys] using h

-- An accepted `COUNT` selector is an object that holds only known keys.
theorem accepted_count_ignores_nothing
    (defined number : String → Bool) (durationOk : Bool) (host : Host) (given : Selector)
    (h : faults true defined number durationOk host given = []) :
    ∃ keys named dur, given = .object keys named dur ∧ ∀ k ∈ keys, defined k = true := by
  -- Look at what is read, and at what was given.
  rcases host with _ | taken <;> rcases given with _ | ⟨keys, named, dur⟩
  -- Documents, not an object: there is a fault, so the premise is false.
  · simp [faults] at h
  -- Documents, an object: having no fault says no key is unknown.
  · exact ⟨keys, named, dur, rfl, no_unknown_key defined keys (by simpa [faults] using h)⟩
  -- The document's own values, not an object: there is always a fault.
  · cases taken <;> simp [faults] at h
  -- The document's own values, an object.
  · cases taken with
    -- A field it can't read: there is a fault, so the premise is false.
    | false => simp [faults] at h
    -- A field it takes: having no fault says no key is unknown.
    | true => exact ⟨keys, named, dur, rfl, no_unknown_key defined keys (by simpa [faults] using h)⟩

-- An accepted selector of the other aggregates, over documents, is an object
-- with only known keys that gives either a field that may be calculated or a
-- well-formed duration, never both and never neither.
theorem accepted_selector_reads_a_number
    (defined number : String → Bool) (durationOk : Bool) (given : Selector)
    (h : faults false defined number durationOk .documents given = []) :
    ∃ keys named dur, given = .object keys named dur ∧ (∀ k ∈ keys, defined k = true) ∧
      ((dur = false ∧ ∃ f, named = some f ∧ number f = true) ∨
        (dur = true ∧ named = none ∧ "field" ∉ keys ∧ durationOk = true)) := by
  -- Look at what was given.
  rcases given with _ | ⟨keys, named, dur⟩
  -- Not an object: there is a fault, so the premise is false.
  · simp [faults] at h
  -- An object. Look at whether a duration was given.
  · cases dur with
    -- No duration. Look at whether `field` was given.
    | false =>
        cases named with
        -- Left out: there is a fault, so the premise is false.
        | none => simp [faults] at h
        -- Given: look at whether it names a number.
        | some f =>
            cases hn : number f with
            -- Not a number: there is a fault, so the premise is false.
            | false => simp [faults, hn] at h
            -- A number: what is left says no key is unknown.
            | true =>
                exact ⟨keys, _, _, rfl, no_unknown_key defined keys (by simpa [faults, hn] using h),
                  Or.inl ⟨rfl, f, rfl, hn⟩⟩
    -- A duration. Look at whether `field` was given too.
    | true =>
        cases named with
        -- Alone: the duration is well formed and no key is unknown.
        | none =>
            -- Look at whether the `field` key is there with no name, as `null`.
            by_cases hk : "field" ∈ keys
            -- It is: refused, so the premise is false.
            · simp [faults, hk] at h
            -- It is not: look at whether the duration is well formed.
            · cases hd : durationOk with
              -- A bad duration is a fault, so the premise is false.
              | false => simp [faults, hk, hd] at h
              -- Well formed: what is left says no key is unknown.
              | true =>
                  exact ⟨keys, _, _, rfl,
                    no_unknown_key defined keys (by simpa [faults, hk, hd] using h),
                    Or.inr ⟨rfl, rfl, hk, rfl⟩⟩
        -- With a field: refused, so the premise is false.
        | some f => simp [faults] at h

-- A field and a duration together are refused with that one error, also when
-- the field is `null` and so names nothing.
theorem both_given_is_one_error
    (defined number : String → Bool) (durationOk : Bool) (keys : List String)
    (named : Option String) (hf : named.isSome = true ∨ "field" ∈ keys) :
    faults false defined number durationOk .documents (.object keys named true) =
      [.bothGiven] := by
  -- The clash is looked at before anything else.
  simp [faults, hf]

-- An accepted selector over the document's own values reads a field the
-- aggregate takes, and is an object that holds only known keys. It needs no
-- `field`.
theorem accepted_values_are_taken
    (counts : Bool) (defined number : String → Bool) (durationOk : Bool) (taken : Bool)
    (given : Selector)
    (h : faults counts defined number durationOk (.values taken) given = []) :
    taken = true ∧ ∃ keys named dur, given = .object keys named dur ∧
      ∀ k ∈ keys, defined k = true := by
  -- Look at whether the aggregate takes the field.
  cases taken with
  -- It does not: there is a fault, so the premise is false.
  | false => simp [faults] at h
  -- It does. Look at what was given.
  | true =>
      rcases given with _ | ⟨keys, named, dur⟩
      -- Not an object: there is a fault, so the premise is false.
      · simp [faults] at h
      -- An object: having no fault says no key is unknown.
      · exact ⟨rfl, keys, named, dur, rfl, no_unknown_key defined keys (by simpa [faults] using h)⟩

/-!
## Loading only the related collections gives the same answer

A relation's selector and filter are checked against the related collection.
Loading every collection to find it is slow, so `check` in
`crates/engine/query/src/query_parse/filter_shape/mod.rs` asks for the ones the
walk missed by their IDs (`load_related`), and walks again. When an ID is not
found that way, it loads every collection, so the two are the same.

What must never happen: the walk answers differently than it would with every
collection loaded.
-/

-- The walk, reduced to what matters here: it looks up each ID it needs, and
-- its answer is made from what it found.
def lookups (find : String → Option String) (needed : List String) : List (Option String) :=
  -- One lookup per ID, in order.
  needed.map find

-- If the loaded collections answer every needed ID as the whole list does,
-- the walk sees the same thing.
theorem related_only_sees_the_same
    (loaded all : String → Option String) (needed : List String)
    (h : ∀ id ∈ needed, loaded id = all id) :
    lookups loaded needed = lookups all needed := by
  -- Two maps over one list agree when they agree on each element.
  exact List.map_congr_left h

end FilterInputShape
