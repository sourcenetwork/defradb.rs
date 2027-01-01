/-!
# Which documents a write reaches, and the check each one passes

The story, in plain words. A caller asks to update or delete documents of a
collection with a policy. The node must choose the documents first and ask the
access-control engine about each one before it writes any.

Two ways this went wrong:

* A DocID can be written in several ways (capitals, no hyphens, braces,
  `urn:uuid:`, another multibase for the version). The engine files a document
  under its canonical text, and a text it has no file for is a public
  document's. So a check of a spelling passed, and the write, which parses the
  text, then changed the real document.
* A request naming no document and no filter chose nothing to check, and the
  write then read the whole collection.

This file writes both down and proves what the fixed code promises: every
spelling is decided as the document it names, the engine never answers a
spelling as public, and a write reaches only documents its caller may read and
write, the same ones a filter that matches everything would reach.

Rust owners:
* crates/foundation/defra-core/src/doc_id.rs `ParsedDocId::canonical_text`
* crates/engine/query/src/mapper/mutation.rs `DocIds`
* crates/engine/acp/src/dac.rs `require_canonical_object`
* crates/engine/query/src/runner/mutation.rs `QueryRunner::authorize_mutation`
  and `AuthorizedMutation::write_targets`
* crates/engine/query/src/runner/mutation_inputs.rs `QueryRunner::all_doc_ids`

The model leaves out the parsing itself, which DocIdText.lean covers: here a
text is a spelling of a numbered document, or no DocID at all.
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

-- Promise: naming nothing is a filter that matches everything.
theorem untargeted_is_match_all (collection : List Doc) :
  -- Both sides compute to the check of the whole collection.
  written collection none = written collection (some collection) := rfl

-- The bug, shown: a request that chose nothing checked nothing, and the plan
-- read and wrote the whole collection.
def unresolved (collection : List Doc) : Option (List Doc) := some collection

-- A document the caller cannot read was written.
theorem unresolved_targets_write_the_unreadable :
    ∃ (collection w : List Doc) (doc : Doc),
      unresolved collection = some w ∧ doc ∈ w ∧ doc.readable = false := by
  -- One private document, deleted by a stranger.
  exact ⟨[⟨false, false⟩], [⟨false, false⟩], ⟨false, false⟩, rfl, List.mem_singleton.mpr rfl, rfl⟩

-- What the plan does with the checked set: under a policy it writes that set
-- and nothing else; a missing set is an error (`none`).
def execute (checked : Option (List Doc)) : Option (List Doc) := checked

-- Promise (fail closed): with no checked set nothing is written.
-- The plan writes the checked set, so with none it has nothing to write.
theorem no_checked_set_writes_nothing : execute none = none := rfl

end MutationTargets
