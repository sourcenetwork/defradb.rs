/-!
# Which documents a write reaches, and the check each one passes

The story, in plain words. A caller asks to update or delete documents of a
collection with a policy. The node must choose the documents first and ask the
access-control engine about each one before it writes any.

Three ways this went wrong:

* A DocID can be written in several ways (capitals, no hyphens, braces,
  `urn:uuid:`, another multibase for the version). The engine files a document
  under its canonical text, and a text it has no file for is a public
  document's. So a check of a spelling passed, and the write, which parses the
  text, then changed the real document.
* A request naming no document and no filter chose nothing to check, and the
  write then read the whole collection.
* A migration gives a document a new DocID and keeps the old one as an alias.
  The engine files the document under the new one, so a check of the old one
  passed, and the write followed the alias to the real document.

This file writes all three down and proves what the fixed code promises: every
spelling is decided as the document it names, and so is an old DocID, the
engine never answers a spelling as public, and a write reaches only documents
its caller may read and write, the same ones a filter that matches everything
would reach.

Rust owners:
* crates/foundation/defra-core/src/doc_id.rs `ParsedDocId::canonical_text`
* crates/engine/query/src/mapper/mutation.rs `DocIds`
* crates/engine/acp/src/dac.rs `require_canonical_object`
* crates/engine/query/src/runner/mutation.rs `QueryRunner::authorize_mutation`
  and `AuthorizedMutation::write_targets`
* crates/engine/query/src/runner/mutation_inputs.rs `QueryRunner::all_doc_ids`
* crates/engine/query/src/runner/version.rs
  `QueryRunner::render_historical_relation`
* crates/database/db/src/docid/map.rs `alias_target` and `canonical_doc_ids`

The model leaves out most of the parsing. DocIdText.lean covers the UUID part
of a DocID; its multibase version is not modelled. Except in the last section,
a text here is a spelling of a numbered document, or no DocID at all.
-/

namespace MutationTargets

-- How a DocID may be written.
inductive Spelling where
  -- The one text the node writes: lowercase, hyphenated, base32 version.
  | canonical
  -- The UUID in capitals.
  | capitals
  -- The UUID without its hyphens.
  | unhyphenated
  -- The UUID in braces.
  | braced
  -- The UUID after `urn:uuid:`.
  | urn
  -- The version in another multibase.
  | otherBase
  deriving DecidableEq, Repr

-- What a request wrote where a DocID goes.
inductive Text where
  -- A DocID of document `doc`, written as `spelling`.
  | docId (doc : Nat) (spelling : Spelling)
  -- Text that is no DocID.
  | other (text : String)
  deriving DecidableEq

-- The document the write reaches: it parses any spelling.
def parse : Text → Option Nat
  -- Every spelling parses to its document.
  | .docId doc _ => some doc
  -- Text that is no DocID reaches nothing.
  | .other _ => none

-- What the fix does where a request enters: rewrite a DocID canonically,
-- leave anything else for its own error.
def canonical : Text → Text
  -- Any spelling becomes the canonical text of the same document.
  | .docId doc _ => .docId doc .canonical
  -- Text that is no DocID is left alone.
  | .other text => .other text

-- Promise: rewriting a DocID does not change which document is written.
theorem canonical_writes_the_same_document (t : Text) : parse (canonical t) = parse t := by
  -- Both cases compute to the same thing.
  cases t <;> rfl

-- Promise: rewriting twice is rewriting once.
theorem canonical_once (t : Text) : canonical (canonical t) = canonical t := by
  -- Both cases compute to the same thing.
  cases t <;> rfl

-- Promise: two texts naming one document are rewritten to one text, so the
-- check, the prepared inputs and the write all see the same value.
theorem one_text_per_document (a b : Text) (doc : Nat)
    (ha : parse a = some doc) (hb : parse b = some doc) : canonical a = canonical b := by
  -- Only a DocID parses, and both are of `doc`.
  cases a <;> cases b <;> simp_all [parse, canonical]

-- What the engine knows: for each registered document, whether this caller may.
abbrev Registered := Nat → Option Bool

-- The engine as it is keyed: only canonical text finds a registration, and a
-- text with none is a public document's.
def check (registered : Registered) : Text → Bool
  -- The canonical text finds the document's answer, public if it has none.
  | .docId doc .canonical => (registered doc).getD true
  -- Every other text finds nothing, so it looks public.
  | _ => true

-- The document's own answer, however it was named.
def decision (registered : Registered) (doc : Nat) : Bool := (registered doc).getD true

-- Promise (the fix): a rewritten spelling is decided as its document.
theorem decision_is_the_documents (registered : Registered) (t : Text) (doc : Nat)
    (h : parse t = some doc) : check registered (canonical t) = decision registered doc := by
  -- Only a DocID parses, and its canonical text finds the registration.
  cases t with
  -- A DocID: rewriting keeps its document, so both sides look up the same answer.
  | docId d s => simp_all [parse, canonical, check, decision]
  -- Text that is no DocID parses to nothing, so `h` cannot hold.
  | other text => simp [parse] at h

-- The bug, shown: without the rewrite a caller the document refuses passes the
-- check with a spelling and then writes that document.
theorem a_spelling_skips_the_check :
    ∃ (registered : Registered) (t : Text) (doc : Nat),
      parse t = some doc ∧ decision registered doc = false ∧ check registered t = true := by
  -- Document 0 refuses the caller; its DocID in capitals passes.
  exact ⟨fun _ => some false, .docId 0 .capitals, 0, rfl, rfl, rfl⟩

-- Whether a text is a DocID not written canonically.
def isSpelling : Text → Bool
  -- The canonical text is not.
  | .docId _ .canonical => false
  -- Every other DocID is.
  | .docId _ _ => true
  -- Text that is no DocID is not.
  | .other _ => false

-- The engine that refuses a spelling instead of looking it up: `none` is the
-- refusal.
def strictCheck (registered : Registered) (t : Text) : Option Bool :=
  -- Refuse a spelling; look anything else up.
  if isSpelling t then none else some (check registered t)

-- Promise (defence in depth): an entry point that forgot the rewrite cannot be
-- allowed what its document refuses.
theorem strict_never_allows_a_refused_document (registered : Registered) (t : Text) (doc : Nat)
    (h : parse t = some doc) (refused : decision registered doc = false) :
    strictCheck registered t ≠ some true := by
  -- A spelling is refused; the canonical text finds the refusal.
  cases t with
  -- A DocID: look at how it was written.
  | docId d s =>
    -- Try each way of writing it: refused outright, or the canonical text.
    cases s <;> simp_all [parse, strictCheck, isSpelling, check, decision]
  -- Text that is no DocID parses to nothing, so `h` cannot hold.
  | other text => simp [parse] at h

-- Promise: the refusal never touches a text that was rewritten.
theorem strict_answers_every_rewritten_text (registered : Registered) (t : Text) :
    strictCheck registered (canonical t) = some (check registered (canonical t)) := by
  -- A rewritten text is never a spelling.
  cases t <;> rfl

-- A document, as one caller sees it.
structure Doc where
  -- The caller may read it.
  readable : Bool
  -- The caller may update or delete it.
  writable : Bool
  deriving DecidableEq

-- The check over the chosen documents: those the caller cannot read are left
-- out, and one it can read but not write fails the statement (`none`).
def decide (chosen : List Doc) : Option (List Doc) :=
  -- Keep the readable ones, then require every one of them to be writable.
  if (chosen.filter (·.readable)).all (·.writable) then some (chosen.filter (·.readable)) else none

-- What a request writes: the named documents, or with nothing named, every
-- document of the collection.
def written (collection : List Doc) (named : Option (List Doc)) : Option (List Doc) :=
  -- Nothing named is chosen as all of them, then checked like any choice.
  decide (named.getD collection)

-- Promise: a write reaches only documents its caller may read and write.
theorem only_permitted_written (collection : List Doc) (named : Option (List Doc))
    (w : List Doc) (h : written collection named = some w) :
    ∀ doc ∈ w, doc.readable = true ∧ doc.writable = true := by
  -- The written list is the readable ones, all of them writable.
  -- Spell out what `written` and `decide` compute.
  unfold written decide at h
  -- Two cases: every readable document was writable, or one was not.
  split at h
  -- Case one: name the fact that every readable document is writable.
  · rename_i allWritable
    -- `some` equals `some` only when the lists are equal.
    simp only [Option.some.injEq] at h
    -- So `w` is the list of readable documents.
    subst h
    -- Take any written document.
    intro doc member
    -- It passed the readable filter, and every document that did is writable.
    exact ⟨(List.mem_filter.mp member).2, List.all_eq_true.mp allWritable doc member⟩
  -- Case two: the statement failed, so it wrote no list.
  · simp at h

-- Promise: a statement that succeeds reaches every chosen document its caller
-- can read, so the owner's write reaches them all.
theorem every_readable_written (chosen w : List Doc) (h : decide chosen = some w) :
    ∀ doc ∈ chosen, doc.readable = true → doc ∈ w := by
  -- The written list is the filter of the chosen ones.
  -- Spell out what `decide` computes.
  unfold decide at h
  -- Two cases: the statement succeeded, or it failed.
  split at h
  -- Success: `some` equals `some` only when the lists are equal.
  · simp only [Option.some.injEq] at h
    -- So `w` is the list of readable documents.
    subst h
    -- Take any chosen document the caller can read.
    intro doc member readable
    -- A chosen, readable document is in the filtered list.
    exact List.mem_filter.mpr ⟨member, readable⟩
  -- Failure: there is no written list, so `h` cannot hold.
  · simp at h

-- Promise: a readable document the caller may not write fails the whole
-- statement, so nothing is written.
theorem readable_unwritable_fails (chosen : List Doc) (doc : Doc) (member : doc ∈ chosen)
    (readable : doc.readable = true) (refused : doc.writable = false) : decide chosen = none := by
  -- Were it to succeed, every readable document would be writable.
  -- Spell out what `decide` computes.
  unfold decide
  -- Two cases: it succeeds, or it fails.
  split
  -- Success: name the fact that every readable document is writable.
  · rename_i allWritable
    -- So this one, chosen and readable, would be writable.
    have := List.all_eq_true.mp allWritable doc (List.mem_filter.mpr ⟨member, readable⟩)
    -- But it is not: the case cannot happen.
    simp [refused] at this
  -- It fails, which is what is promised.
  · rfl

-- Promise: a relation value stored as a spelling is followed only to a
-- document the caller may read, once the node has rewritten it.
theorem followed_only_if_readable (registered : Registered) (stored : Text) (doc : Nat)
    (h : parse stored = some doc)
    (shown : strictCheck registered (canonical stored) = some true) :
    decision registered doc = true := by
  -- The rewritten text is answered, and its answer is the document's.
  rw [strict_answers_every_rewritten_text, decision_is_the_documents registered stored doc h] at shown
  -- `some true` equals `some` of the answer, so the answer is "may".
  exact Option.some.inj shown

-- The documents a request chooses: the named ones, or the ones its filter
-- matches, or with neither, the whole collection.
def choose (collection : List Doc) (named : Option (List Doc)) (filter : Option (Doc → Bool)) :
    List Doc :=
  -- A name wins; then a filter; then everything.
  match named, filter with
  -- Named documents.
  | some docs, _ => docs
  -- No names, but a filter: what it matches.
  | none, some matching => collection.filter matching
  -- Neither: every document.
  | none, none => collection

-- Promise: naming nothing chooses what a filter matching everything chooses.
theorem untargeted_chooses_what_match_all_chooses (collection : List Doc) :
    choose collection none none = choose collection none (some fun _ => true) := by
  -- Filtering by "always yes" keeps every document.
  exact (List.filter_eq_self.mpr fun _ _ => rfl).symm

-- The four kinds of write that reach `write_targets`.
inductive Kind where
  -- Creates a document.
  | add
  -- Changes documents.
  | update
  -- Removes documents.
  | delete
  -- Changes a document, or creates it.
  | upsert
  deriving DecidableEq

-- What a write holds when it is about to run.
structure Write where
  -- Which kind of write it is.
  kind : Kind
  -- Whether the collection has an access policy.
  underPolicy : Bool
  -- The documents the request names.
  named : Option (List Nat)
  -- The documents its filter, or the choice of everything, resolved to.
  resolved : Option (List Nat)
  -- The documents the access check passed.
  checked : Option (List Nat)

-- What the node hands its plan: `none` is a refusal, `some none` lets the plan
-- read the collection, `some (some ids)` writes exactly `ids`. Rust takes the
-- write by value, so its sets are read once.
def writeTargets (w : Write) : Option (Option (List Nat)) :=
  -- With no policy, and for a create, the resolved or named documents.
  if w.underPolicy = false ∨ w.kind = .add then some (w.resolved.or w.named)
  else
    -- Under a policy, the checked set and nothing else.
    match w.checked with
    -- The checked set, as it is.
    | some ids => some (some ids)
    -- With none: only an upsert that names and matches nothing goes on, to create.
    | none =>
      if w.kind = .upsert ∧ w.resolved = none ∧ w.named = none then some none else none

-- Promise (fail closed): under a policy, an update or delete writes exactly the
-- checked set, and never reads the collection to find more.
theorem policy_writes_only_the_checked_set (w : Write) (targets : Option (List Nat))
    (policy : w.underPolicy = true) (writes : w.kind = .update ∨ w.kind = .delete)
    (h : writeTargets w = some targets) : ∃ ids, w.checked = some ids ∧ targets = some ids := by
  -- Neither "no policy", "add" nor "upsert" applies, so only a checked set passes.
  -- Spell out what the node hands the plan.
  unfold writeTargets at h
  -- The first branch, "no policy or a create", is not this one.
  have gate : ¬(w.underPolicy = false ∨ w.kind = .add) := by
    -- An update or a delete is no create, and there is a policy.
    rcases writes with kind | kind <;> simp [policy, kind]
  -- So the second branch is what ran.
  rw [if_neg gate] at h
  -- Two cases: there is a checked set, or there is none.
  cases checked : w.checked with
  -- There is one.
  | some ids =>
    -- The plan was handed exactly it.
    simp [checked] at h
    -- So it is the set to name, and `targets` is it.
    exact ⟨ids, rfl, h.symm⟩
  -- There is none: an update or delete is refused, so `h` cannot hold.
  | none => rcases writes with kind | kind <;> simp [checked, kind] at h

-- Promise: an upsert under a policy that runs with no checked set named and
-- matched nothing, so it only creates.
theorem unchecked_upsert_only_creates (w : Write) (policy : w.underPolicy = true)
    (kind : w.kind = .upsert) (unchecked : w.checked = none) (targets : Option (List Nat))
    (h : writeTargets w = some targets) : w.named = none ∧ w.resolved = none ∧ targets = none := by
  -- The one branch that succeeds asks for both to be empty.
  unfold writeTargets at h
  -- With a policy, an upsert and no checked set, only that branch is left.
  simp [policy, kind, unchecked] at h
  -- It asked for no names and no resolved set, and handed the plan nothing.
  exact ⟨h.1.2, h.1.1, h.2.symm⟩

/-!
## Old DocIDs

A document's DocIDs are numbers here: the engine files each document under one
of them, and the node keeps, for some others, which document they now name.
-/

-- What the node keeps: for an old DocID, the DocID its document has now.
abbrev Aliases := Nat → Option Nat

-- The DocID of the document a named DocID finds: its alias's, or itself.
def current (aliases : Aliases) (named : Nat) : Nat := (aliases named).getD named

-- Promise (the fix): deciding over the current DocID gives the answer of the
-- document the request reaches, whether it named it by an old DocID or not.
theorem an_old_doc_id_is_decided_as_its_document (registered : Registered) (aliases : Aliases)
    (old now : Nat) (kept : aliases old = some now) :
    decision registered (current aliases old) = decision registered now := by
  -- The alias is what `current` reads.
  simp [current, kept]

-- Promise: a DocID that is not an old one is decided as it was before.
theorem a_current_doc_id_is_unchanged (aliases : Aliases) (named : Nat)
    (kept : aliases named = none) : current aliases named = named := by
  -- With no alias, `current` keeps the name.
  simp [current, kept]

-- The bug, shown: without the lookup a caller the document refuses passes the
-- check with the old DocID, which the engine has no file for.
theorem an_old_doc_id_skips_the_check :
    ∃ (registered : Registered) (aliases : Aliases) (old now : Nat),
      aliases old = some now ∧ decision registered now = false ∧
        decision registered old = true := by
  -- Document 1 refuses the caller; its old DocID 0 has no file.
  exact ⟨fun doc => if doc = 1 then some false else none,
    fun named => if named = 0 then some 1 else none, 0, 1, rfl, rfl, rfl⟩

/-!
## The canonical text, and the shortcut that recognizes it

`ParsedDocId::canonical_text` first asks `is_canonical`, a shortcut that reads
the text without parsing it. Only when it says no is the text parsed and
printed again. The two promises below: the shortcut says yes to exactly the
texts the node prints, and rewriting a rewritten text changes nothing.
-/

-- A hex digit in the case the node prints.
def isLowerHex (c : Char) : Bool := ('0' ≤ c ∧ c ≤ '9') ∨ ('a' ≤ c ∧ c ≤ 'f')

-- How the node prints a DocID of version 1 whose UUID has hex digits `h`:
-- `bae-`, then the digits in groups of 8, 4, 4, 4 and 12.
def display (h : List Char) : List Char :=
  'b' :: 'a' :: 'e' :: '-' ::
    (h.take 8 ++ '-' :: (h.drop 8).take 4 ++ '-' :: (h.drop 12).take 4 ++
      '-' :: (h.drop 16).take 4 ++ '-' :: h.drop 20)

-- The shortcut: `bae-`, 36 characters, hyphens at their four places and
-- lowercase hex everywhere else.
def isCanonical (s : List Char) : Bool :=
  -- Read the four characters before the UUID, then check the UUID.
  match s with
  -- `bae-` and then the UUID: 36 characters, each the kind its place asks for.
  | 'b' :: 'a' :: 'e' :: '-' :: uuid =>
    uuid.length == 36 &&
      (List.range 36).all fun at_ =>
        if at_ = 8 ∨ at_ = 13 ∨ at_ = 18 ∨ at_ = 23 then uuid[at_]? == some '-'
        else (uuid[at_]?).any isLowerHex
  -- Anything else is not canonical.
  | _ => false

-- Promise: the shortcut accepts everything the node prints.
theorem printed_is_canonical (h : List Char) (length : h.length = 32)
    (hex : h.all isLowerHex = true) : isCanonical (display h) = true := by
  -- Name the 32 digits; then every position computes.
  match h, length with
  | [a0, a1, a2, a3, a4, a5, a6, a7, b0, b1, b2, b3, c0, c1, c2, c3,
     d0, d1, d2, d3, e0, e1, e2, e3, e4, e5, e6, e7, e8, e9, f0, f1], _ =>
    -- Every one of the 32 digits is a lowercase hex digit.
    simp only [List.all_cons, List.all_nil, Bool.and_true, Bool.and_eq_true] at hex
    -- So each of the 36 places holds what the shortcut asks for.
    simp [display, isCanonical, List.range_succ, hex]

-- Promise: the shortcut accepts nothing else.
theorem canonical_is_printed (s : List Char) (accepted : isCanonical s = true) :
    ∃ h : List Char, h.length = 32 ∧ h.all isLowerHex = true ∧ s = display h := by
  -- Only a text starting `bae-` is accepted; name its 36 characters.
  -- Spell out what the shortcut checks.
  unfold isCanonical at accepted
  -- Two cases: the text starts `bae-`, or it does not.
  split at accepted
  -- It does: name what follows.
  · rename_i uuid
    -- The shortcut asked for the length and for every place.
    simp only [Bool.and_eq_true, beq_iff_eq] at accepted
    -- Take the two facts apart.
    obtain ⟨length, places⟩ := accepted
    -- Name the characters.
    match uuid, length with
    -- A list of exactly 36 characters.
    | a0 :: a1 :: a2 :: a3 :: a4 :: a5 :: a6 :: a7 :: p :: b0 :: b1 :: b2 :: b3 :: q :: c0 :: c1 :: c2 :: c3 ::
       r :: d0 :: d1 :: d2 :: d3 :: u :: e0 :: e1 :: e2 :: e3 :: e4 :: e5 :: e6 :: e7 :: e8 :: e9 :: f0 :: f1 :: [], _ =>
      -- The four hyphen places hold hyphens and the rest are digits.
      simp [List.range_succ] at places
      -- The digits are the characters at all the other places.
      refine ⟨[a0, a1, a2, a3, a4, a5, a6, a7, b0, b1, b2, b3, c0, c1, c2, c3,
        d0, d1, d2, d3, e0, e1, e2, e3, e4, e5, e6, e7, e8, e9, f0, f1], rfl, ?_, ?_⟩
      -- They are all lowercase hex.
      · simp [places]
      -- And printing them gives back the text.
      · simp [display, places]
  -- It does not: the shortcut said no, so `accepted` cannot hold.
  · simp at accepted

-- Promise: the shortcut says yes to exactly the printed form.
theorem fast_path_is_the_display_form (s : List Char) :
    isCanonical s = true ↔ ∃ h : List Char, h.length = 32 ∧ h.all isLowerHex = true ∧ s = display h :=
  -- The two directions above.
  ⟨canonical_is_printed s, fun ⟨h, length, hex, printed⟩ => printed ▸ printed_is_canonical h length hex⟩

-- The slow path's parser, left abstract: the digits of the UUID a DocID holds,
-- 32 of them (`DocIdText.parse_accepts`), printed in lowercase.
structure Parser where
  -- The digits of a DocID's text, or nothing when it is no DocID.
  digits : List Char → Option (List Char)
  -- What it finds is 32 digits in the printed case.
  sound : ∀ s h, digits s = some h → h.length = 32 ∧ h.all isLowerHex = true

-- `canonical_text`: keep what the shortcut accepts, print any other DocID
-- again, and leave text that is no DocID.
def canonicalText (p : Parser) (s : List Char) : List Char :=
  if isCanonical s then s else ((p.digits s).map display).getD s

-- Promise: rewriting a rewritten text changes nothing.
theorem canonical_text_once (p : Parser) (s : List Char) :
    canonicalText p (canonicalText p s) = canonicalText p s := by
  -- A printed result is accepted; an unchanged one is rewritten the same way.
  -- Spell out what rewriting does.
  unfold canonicalText
  -- Two cases: the shortcut accepts the text, or it does not.
  by_cases accepted : isCanonical s = true
  -- Accepted: both rewrites leave it.
  · simp [accepted]
  -- Not accepted: does the parser find digits?
  · cases found : p.digits s with
    -- No DocID: both rewrites leave it.
    | none => simp [accepted, found]
    -- A DocID with digits `h`.
    | some h =>
      -- The digits are 32, in lowercase.
      have ⟨length, hex⟩ := p.sound s h found
      -- So the printed text is accepted and the second rewrite leaves it.
      simp [accepted, found, printed_is_canonical h length hex]

end MutationTargets
