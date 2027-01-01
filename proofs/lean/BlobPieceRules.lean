/-!
# BlobPieceRules — the `@pieces` size rules, and the version rule that keeps them

The story, in plain words. A `Blob` field's content is cut into pieces, and the
sizes it is cut at are written into the field's definition: a minimum, an
average and a maximum, in KiB. Two people can hand a node those numbers: a
schema author in the SDL, or a peer in a definition block. Neither is trusted,
so the node checks them (`piece_settings_errors`, `ensure_piece_settings`): the
cutter is the one this build runs — `fastcdc`, version 1 — the minimum is at
least four KiB, the maximum at most four MiB, and they come in order,
min <= avg <= max. A first version of a collection must also say which
fields may carry the settings at all: only a `Blob` may, and every `Blob` must.

After that first version, a field's settings are frozen. A later version may
add fields and drop fields, but when it states a field the previous version
stated, that field's settings must be the same bytes — because the pieces
already stored were cut with them, and because the settings are part of the
field's identity, so changing them under the same field ID would leave the
block disagreeing with its own CID. `ensure_piece_settings_kept` is that check.

Who acts: the schema author, who writes versions; the peer, whose definition
block is read as a version; the node, which checks both before storing either.

What must never happen:

* a version stored with sizes that cannot be cut, so a blob write fails after
  the schema was accepted: a cutter this build cannot run, a minimum below
  four KiB, a maximum above four MiB, or an average outside the range its own
  min and max name;
* a version stored that carries the settings on a field that is not a `Blob`,
  or a `Blob` that names no settings at all, so the cutter has nothing to run;
* a later version that changes a field's settings, so pieces stored under the
  old ones are read as if they were cut with the new ones;
* a later version that gives the settings to a field that had none, or takes
  them away, under the same field identity.

Rust anchors: `crates/foundation/schema/src/pieces_rules.rs`
`MIN_PIECE_KIB`, `MAX_PIECE_KIB`, `piece_settings_errors`,
`ensure_piece_settings`, `collection_piece_settings_errors`,
`ensure_piece_settings_kept`, `is_blob_field`, `PieceSettingsError`;
`crates/foundation/schema/src/pieces.rs` `PieceSettings`,
`PieceSettings::fastcdc`, `PieceSettings::with_sizes_kib`, `min_bytes`,
`avg_bytes`, `max_bytes`, `DEFAULT_PIECE_CUTTER`, `DEFAULT_PIECE_CUTTER_VERSION`,
`DEFAULT_PIECE_MIN_KIB`, `DEFAULT_PIECE_AVG_KIB`, `DEFAULT_PIECE_MAX_KIB`.

Correspondence note: the model counts KiB as natural numbers, where the code
counts them in a `u32`. That is faithful for every setting the rules accept —
the largest number the model ever compares is the four-MiB ceiling — and it
drops the code's saturating multiply, which no accepted setting reaches.

Correspondence note: the model's `Kept` is `ensure_piece_settings_kept` read as
 a statement: for every field the previous version states and the next version
 still states, the settings are equal. The code walks `previous.fields` and
 skips a field `next` does not have (`continue`), which `dropped_field_allowed`
 records: dropping a field is allowed, changing or gaining settings is not.

 Its lookup, `statesFor` (section 5), is the code's, and follows the one
 matching rule: two fields are the same when both carry the same non-empty ID,
 and by name only when neither carries an ID. So a stored field with an ID is
 never matched by name, and an ID-less next field under its name is new. -/

namespace BlobPieceRules

/-! ## 1. The sizes a setting states -/

/-- The smallest piece a `Blob` field may cut, in KiB. The crate's
    `crates/foundation/schema/src/pieces_rules.rs` `MIN_PIECE_KIB`. -/
def MIN_PIECE_KIB : Nat := 4

/-- The largest piece a `Blob` field may cut, in KiB. The crate's
    `crates/foundation/schema/src/pieces_rules.rs` `MAX_PIECE_KIB`. -/
def MAX_PIECE_KIB : Nat := 4096

/-- The only cutter this build can run. The crate's
    `crates/foundation/schema/src/pieces.rs` `DEFAULT_PIECE_CUTTER`. -/
def DEFAULT_PIECE_CUTTER : String := "fastcdc"

/-- The cutter's own settings version this build reads. The crate's
    `crates/foundation/schema/src/pieces.rs` `DEFAULT_PIECE_CUTTER_VERSION`. -/
def DEFAULT_PIECE_CUTTER_VERSION : Nat := 1

/-- How a `Blob` field's content is cut into pieces, as a version records it:
    the cutter's name and its own version, then the three sizes in KiB. The
    crate's `crates/foundation/schema/src/pieces.rs` `PieceSettings`. -/
structure Settings where
  /-- The cutter, `fastcdc` today. -/
  cutter : String
  /-- The cutter's own settings version. -/
  version : Nat
  /-- The smallest piece the cutter makes, in KiB. -/
  minKib : Nat
  /-- The size the cutter aims for, in KiB. -/
  avgKib : Nat
  /-- The largest piece the cutter makes, in KiB. -/
  maxKib : Nat
  deriving DecidableEq, Repr

/-- The same cutter at other sizes, in KiB. The crate's `crates/foundation/schema/src/pieces.rs`
    `PieceSettings::with_sizes_kib`. -/
def Settings.withSizes (s : Settings) (min avg max : Nat) : Settings :=
  { s with minKib := min, avgKib := avg, maxKib := max }

/-- The settings a `Blob` field without a `@pieces` directive is given: the
    crate's `crates/foundation/schema/src/pieces.rs` `PieceSettings::fastcdc`, whose constants are 64, 128
    and 512 KiB. -/
def fastcdc : Settings :=
  { cutter := "fastcdc", version := 1, minKib := 64, avgKib := 128, maxKib := 512 }

/-- Whether the rules refuse `settings`, as one yes-or-no answer. This is
    `crates/foundation/schema/src/pieces_rules.rs` `piece_settings_errors` read as a boolean: it tests
    exactly the four things that function pushes an error for, and nothing
    else, and `ensure_piece_settings` refuses exactly when this is true. -/
def refused (s : Settings) : Bool :=
  -- Only one cutter and one of its versions exist here, so settings naming
  -- another one could never cut a value.
  (decide (s.cutter ≠ DEFAULT_PIECE_CUTTER ∨ s.version ≠ DEFAULT_PIECE_CUTTER_VERSION)) ||
  -- The minimum is below the floor the crate names.
  (decide (s.minKib < MIN_PIECE_KIB)) ||
  -- The maximum is above the ceiling the crate names.
  (decide (MAX_PIECE_KIB < s.maxKib)) ||
  -- The average is below the minimum.
  (decide (s.avgKib < s.minKib)) ||
  -- The average is above the maximum.
  (decide (s.maxKib < s.avgKib))

/-- The settings the rules allow: the check answered no, which is
    `ensure_piece_settings` returning `Ok`. -/
def accepted (s : Settings) : Prop := refused s = false

/-- A setting the rules refuse, named the way `PieceSettingsError` names it. -/
inductive PieceError where
  /-- The cutter is not the one this build runs, or its version is not the one
      it reads. -/
  | unknownCutter
  /-- The minimum is below `MIN_PIECE_KIB`. -/
  | minTooSmall
  /-- The maximum is above `MAX_PIECE_KIB`. -/
  | maxTooLarge
  /-- The sizes do not come in order, min <= avg <= max. -/
  | outOfOrder
  /-- The settings are on a field that is not a `Blob`. -/
  | notBlob
  /-- A `Blob` field names no settings. -/
  | missing
  deriving DecidableEq, Repr

/-- The errors the rules report for `s`, in the order
    `crates/foundation/schema/src/pieces_rules.rs` `piece_settings_errors` pushes them: the cutter
    and its version, then the minimum, then the maximum, then the order. -/
def errors (s : Settings) : List PieceError :=
  -- A cutter, or cutter version, this build cannot run is one error.
  (if s.cutter ≠ DEFAULT_PIECE_CUTTER ∨ s.version ≠ DEFAULT_PIECE_CUTTER_VERSION then
      [PieceError.unknownCutter] else []) ++
    -- A minimum below the floor is one error.
    (if s.minKib < MIN_PIECE_KIB then [PieceError.minTooSmall] else []) ++
      -- A maximum above the ceiling is one error.
      (if MAX_PIECE_KIB < s.maxKib then [PieceError.maxTooLarge] else []) ++
        -- An average outside its range is one error, whichever side broke.
        (if s.minKib > s.avgKib ∨ s.avgKib > s.maxKib then [PieceError.outOfOrder] else [])

/-- The check accepts exactly the settings the rules allow: the cutter is the
    one this build runs, at the version it reads, the floor is met, the ceiling
    is not passed, and the three sizes come in order. This is the whole bite of
    `piece_settings_errors`, so a schema the node accepted can always be cut. -/
theorem accepted_iff (s : Settings) :
    accepted s ↔
      s.cutter = DEFAULT_PIECE_CUTTER ∧ s.version = DEFAULT_PIECE_CUTTER_VERSION ∧
        MIN_PIECE_KIB ≤ s.minKib ∧ s.maxKib ≤ MAX_PIECE_KIB ∧
          s.minKib ≤ s.avgKib ∧ s.avgKib ≤ s.maxKib := by
  -- A false check means all five of its tests were false, which is the cutter
  -- and its version and the bounds.
  unfold accepted refused
  constructor
  · -- Each test false is the cutter, its version, or one side of one bound.
    intro h
    simp only [Bool.or_eq_false_iff, decide_eq_false_iff_not] at h
    obtain ⟨⟨⟨⟨hA, _⟩, hC⟩, hD⟩, hE⟩ := h
    have hc : s.cutter = DEFAULT_PIECE_CUTTER :=
      if hs : s.cutter = DEFAULT_PIECE_CUTTER then hs else absurd (Or.inl hs) hA
    have hv : s.version = DEFAULT_PIECE_CUTTER_VERSION :=
      if hs : s.version = DEFAULT_PIECE_CUTTER_VERSION then hs else absurd (Or.inr hs) hA
    exact ⟨hc, hv, by omega, by omega, by omega, by omega⟩
  · -- Each bound holds, so every test is false and the check answers no.
    intro h
    obtain ⟨hc, hv, h1, h2, h3, h4⟩ := h
    have hA : ¬ (s.cutter ≠ DEFAULT_PIECE_CUTTER ∨ s.version ≠ DEFAULT_PIECE_CUTTER_VERSION) :=
      by simp [hc, hv]
    have hn1 : ¬ s.minKib < MIN_PIECE_KIB := by omega
    have hn2 : ¬ MAX_PIECE_KIB < s.maxKib := by omega
    have hn3 : ¬ (s.minKib > s.avgKib ∨ s.avgKib > s.maxKib) := by omega
    simp [accepted, refused, hA, hn1, hn2, hn3]
    omega

/-- The error list is empty exactly when the check accepts: a version can be
    refused by any one of the four rules, and only by one of them. -/
theorem errors_nil_iff (s : Settings) : errors s = [] ↔ accepted s := by
  constructor
  · -- No error was reported, so none of the four rules can be broken.
    intro h
    have h0 : ¬ (s.cutter ≠ DEFAULT_PIECE_CUTTER ∨ s.version ≠ DEFAULT_PIECE_CUTTER_VERSION) :=
      fun hc => by simp [errors, hc] at h
    have h1 : ¬ s.minKib < MIN_PIECE_KIB := fun hlt => by simp [errors, hlt] at h
    have h2 : ¬ MAX_PIECE_KIB < s.maxKib := fun hgt => by simp [errors, hgt] at h
    have h3 : ¬ (s.minKib > s.avgKib ∨ s.avgKib > s.maxKib) :=
      fun hord => by simp [errors, hord] at h
    have hc : s.cutter = DEFAULT_PIECE_CUTTER :=
      if hs : s.cutter = DEFAULT_PIECE_CUTTER then hs else absurd (Or.inl hs) h0
    have hv : s.version = DEFAULT_PIECE_CUTTER_VERSION :=
      if hs : s.version = DEFAULT_PIECE_CUTTER_VERSION then hs else absurd (Or.inr hs) h0
    exact (accepted_iff s).mpr ⟨hc, hv, by omega, by omega, by omega, by omega⟩
  · -- An accepted setting reports nothing, because each rule's test is false.
    intro h
    obtain ⟨hc, hv, h1, h2, h3, h4⟩ := (accepted_iff s).mp h
    have hA : ¬ (s.cutter ≠ DEFAULT_PIECE_CUTTER ∨ s.version ≠ DEFAULT_PIECE_CUTTER_VERSION) :=
      by simp [hc, hv]
    have hn1 : ¬ s.minKib < MIN_PIECE_KIB := by omega
    have hn2 : ¬ MAX_PIECE_KIB < s.maxKib := by omega
    have hn3 : ¬ (s.minKib > s.avgKib ∨ s.avgKib > s.maxKib) := by omega
    simp [errors, hA, hn1, hn2, hn3]

/-- A setting is refused exactly when it reports an error, which is what
    `ensure_piece_settings` acts on: it refuses on the first error, so it
    refuses exactly the settings this says it does. -/
theorem refused_iff_error (s : Settings) : refused s = true ↔ errors s ≠ [] := by
  constructor
  · -- A broken rule names its error, so the list is not empty.
    intro h hnil
    have hok : accepted s := (errors_nil_iff s).mp hnil
    unfold accepted at hok
    rw [h] at hok
    exact Bool.noConfusion hok
  · -- An error means a rule broke, so the check refused.
    intro h
    cases hr : refused s with
    | true => rfl
    | false => exact absurd ((errors_nil_iff s).mpr hr) h

/-- A cutter other than the one this build runs is refused: no code here can
    cut with it. -/
theorem unknown_cutter_refused (s : Settings) (h : s.cutter ≠ DEFAULT_PIECE_CUTTER) :
    ¬ accepted s := by
  -- The acceptance demands the one cutter, and this is another.
  intro ha
  have := (accepted_iff s).mp ha
  exact h this.1

/-- A cutter version other than the one this build reads is refused: the
    sizes it makes are not the sizes this build cuts. -/
theorem unknown_version_refused (s : Settings) (h : s.version ≠ DEFAULT_PIECE_CUTTER_VERSION) :
    ¬ accepted s := by
  -- The acceptance demands the one version, and this is another.
  intro ha
  have := (accepted_iff s).mp ha
  exact h this.2.1

/-- A cutter this build cannot run is reported as its own error, ahead of any
    size error, so the refusal names it. -/
theorem unknown_cutter_error (s : Settings) (h : s.cutter ≠ DEFAULT_PIECE_CUTTER) :
    PieceError.unknownCutter ∈ errors s := by
  -- The cutter test is true, so the list opens with the error.
  simp [errors, h]

/-- A minimum below the crate's floor is refused. -/
theorem min_too_small_refused (s : Settings) (h : s.minKib < MIN_PIECE_KIB) :
    ¬ accepted s := by
  intro ha
  have := (accepted_iff s).mp ha
  omega

/-- A maximum above the crate's ceiling is refused. -/
theorem max_too_large_refused (s : Settings) (h : MAX_PIECE_KIB < s.maxKib) :
    ¬ accepted s := by
  intro ha
  have := (accepted_iff s).mp ha
  omega

/-- Sizes out of order are refused: an average below the minimum or above the
    maximum names no range the cutter can run at. -/
theorem out_of_order_refused (s : Settings)
    (h : s.minKib > s.avgKib ∨ s.avgKib > s.maxKib) : ¬ accepted s := by
  intro ha
  have := (accepted_iff s).mp ha
  omega

/-- The edges of the range pass: the cutter this build runs, at the version it
    reads, with the floor minimum and the ceiling maximum and the average
    between them, are settings the rules accept. -/
theorem the_edges_pass (lo av hi : Nat) (h1 : lo = MIN_PIECE_KIB)
    (h2 : hi = MAX_PIECE_KIB) (h3 : lo ≤ av) (h4 : av ≤ hi) :
    accepted ⟨DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION, lo, av, hi⟩ := by
  -- The cutter and its version are the crate's own, and the two ends are
  -- exactly the crate's floor and ceiling with the middle between them.
  refine (accepted_iff _).mpr ⟨rfl, rfl, ?_, ?_, h3, h4⟩
  · -- The minimum taken is the floor.
    show MIN_PIECE_KIB ≤ lo
    omega
  · -- The maximum taken is the ceiling.
    show hi ≤ MAX_PIECE_KIB
    omega

/-- The defaults pass the rules: a `Blob` field given no `@pieces` directive is
    stored at 64, 128 and 512 KiB under the one cutter, which the check
    accepts. -/
theorem defaults_pass : accepted fastcdc := by
  -- The cutter, its version and the three sizes are literals inside the range.
  simp [accepted, refused, fastcdc, DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION,
    MIN_PIECE_KIB, MAX_PIECE_KIB]

/-! ## 2. The sizes in bytes -/

/-- The smallest piece in bytes, as the cutter reads it: `crates/foundation/schema/src/pieces.rs`
    `PieceSettings::min_bytes`. -/
def minBytes (s : Settings) : Nat := s.minKib * 1024

/-- The piece size the cutter aims for, in bytes: `crates/foundation/schema/src/pieces.rs`
    `PieceSettings::avg_bytes`. -/
def avgBytes (s : Settings) : Nat := s.avgKib * 1024

/-- The largest piece in bytes, as the cutter reads it: `crates/foundation/schema/src/pieces.rs`
    `PieceSettings::max_bytes`. -/
def maxBytes (s : Settings) : Nat := s.maxKib * 1024

/-- Accepted settings stay in order once read as bytes: the cutter's own
    multiplication cannot invert them, so the schema's floor and the cutter's
    differ by a thousand and twenty-four and in no other way. -/
theorem accepted_bytes_ordered (s : Settings) (h : accepted s) :
    minBytes s ≤ avgBytes s ∧ avgBytes s ≤ maxBytes s := by
  have := (accepted_iff s).mp h
  unfold minBytes avgBytes maxBytes
  omega

/-! ## 3. What a first version may declare -/

/-- A field of a collection's first version, as the `@pieces` rules see it:
    whether it holds a `Blob`'s bytes, and the settings it states, if any. The
    crate's `crates/foundation/schema/src/pieces_rules.rs` `collection_piece_settings_errors`. -/
structure FirstField where
  /-- Whether the field's kind holds a `Blob`, as `is_blob_field` answers. -/
  isBlob : Bool
  /-- The settings the field states, or none. -/
  pieces : Option Settings
  deriving DecidableEq, Repr

/-- The errors a first version's field reports: a `Blob` may carry settings and
    must, any other field must not, and the sizes must follow the rules. -/
def firstErrors (f : FirstField) : List PieceError :=
  match f.pieces, f.isBlob with
  -- A blob with settings: only the sizes can be wrong.
  | some s, true => errors s
  -- Settings on a field that is not a blob: refused whatever they say.
  | some _, false => [PieceError.notBlob]
  -- A blob with no settings: nothing for the cutter to run.
  | none, true => [PieceError.missing]
  -- Any other field with no settings: nothing to check.
  | none, false => []

/-- A first version's field is accepted exactly when it carries the settings
    exactly when it is a blob, and those settings follow the rules. -/
theorem first_accepted_iff (f : FirstField) :
    firstErrors f = [] ↔ f.pieces.isSome = f.isBlob ∧ ∀ s, f.pieces = some s → accepted s := by
  obtain ⟨b, p⟩ := f
  cases p with
  | none => cases b <;> simp [firstErrors]
  | some s => cases b <;> simp [firstErrors, errors_nil_iff]

/-- A `Blob` field with the defaults is a valid first declaration, which is why
    the SDL may leave `@pieces` off a blob. -/
theorem a_default_blob_is_a_valid_first_field :
    firstErrors ⟨true, some fastcdc⟩ = [] := by
  -- The blob carries the defaults, which pass the size rules.
  simp [firstErrors, errors_nil_iff, defaults_pass]

/-- A `Blob` that names no settings is refused, so no version is stored whose
    cutter has nothing to run. -/
theorem a_blob_without_settings_refused :
    firstErrors ⟨true, none⟩ = [PieceError.missing] := by
  -- The only error is the missing settings.
  simp [firstErrors]

/-- Settings on a field that is not a `Blob` are refused, so the settings exist
    only where the bytes they cut are. -/
theorem settings_off_a_blob_refused (s : Settings) :
    firstErrors ⟨false, some s⟩ = [PieceError.notBlob] := by
  -- The only error is the field's kind.
  simp [firstErrors]

/-! ## 4. A field's settings across versions -/

/-- A field of one collection version: its name and the settings it states. -/
structure FieldDef where
  /-- The field's name, `Type.field`'s second half. -/
  name : String
  /-- The settings it states, or none. -/
  pieces : Option Settings
  deriving DecidableEq, Repr

/-- One version of a collection: its fields. The crate's
    `crates/foundation/schema/src/collection.rs` `CollectionVersion.fields`. -/
structure Version where
  /-- The version's fields, in declaration order. -/
  fields : List FieldDef
  deriving DecidableEq, Repr

/-- The settings a list of fields states for the field named `n`: none when no
    field has that name, and otherwise that field's own answer — which may
    itself be none, for a field with no settings. The outer `none` and
    `some none` are different answers, and the version rule must not confuse
    them: the first is "no such field", the second is "a field with no
    settings". -/
def settingsIn : List FieldDef → String → Option (Option Settings)
  | [], _ => none
  -- The field matches: answer its settings, even when it states none.
  | f :: fs, n => if f.name = n then some f.pieces else settingsIn fs n

/-- The settings a version states for the field named `n`, looked up by the
    crate's `CollectionVersion::field_by_name`. -/
def Version.settingsOf (v : Version) (n : String) : Option (Option Settings) :=
  settingsIn v.fields n

/-- The version rule: for every field the previous version states and the next
    version still states, both state the same settings. This is
    `crates/foundation/schema/src/pieces_rules.rs` `ensure_piece_settings_kept` read as a statement. -/
def Kept (prev next : Version) : Prop :=
  ∀ (n : String) (old new : Option Settings),
    prev.settingsOf n = some old → next.settingsOf n = some new → new = old

/-- A field that gains settings is refused: the next version states a field the
    previous version stated with no settings, and states settings for it. -/
theorem gaining_settings_refused (prev next : Version) (n : String) (s : Settings)
    (hprev : prev.settingsOf n = some none) (hnext : next.settingsOf n = some (some s)) :
    ¬ Kept prev next := by
  intro hkept
  -- The rule would say the new settings are the old ones, and the old ones are none.
  have hsame := hkept n none (some s) hprev hnext
  simp at hsame

/-- A field whose settings change is refused: the pieces already stored were
    cut with the old settings, so a version that says otherwise would read them
    as cut with settings nothing was cut with. -/
theorem changed_settings_refused (prev next : Version) (n : String) (old new : Settings)
    (hne : old ≠ new)
    (hprev : prev.settingsOf n = some (some old))
    (hnext : next.settingsOf n = some (some new)) : ¬ Kept prev next := by
  intro hkept
  -- The rule forces the two settings to be one setting.
  have hsame := hkept n (some old) (some new) hprev hnext
  exact hne (Option.some.inj hsame).symm

/-- Dropping a field is allowed: a version that no longer states a field has no
    stored pieces of that field to disagree with, so the rule does not look at
    it. This is the code's `continue`. -/
theorem dropped_field_allowed (prev : Version) :
    Kept prev ⟨[]⟩ := by
  intro n old new _ hnext
  -- The empty version states no field at all.
  simp [Version.settingsOf, settingsIn] at hnext

/-- A version that changes nothing keeps everything, so re-stating a version is
    never refused. -/
theorem kept_self (v : Version) : Kept v v := by
  intro n old new hold hnew
  rw [hold] at hnew
  exact (Option.some.inj hnew).symm

/-- One step of a version history: the next version keeps the previous one's
    settings. -/
def Chain : List Version → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => Kept a b ∧ Chain (b :: rest)

/-- A chain that starts at some version hands that version's settings to every
    later version that still states the field, by induction over the chain: each
    step keeps the field's settings, so the answer the last version gives is the
    answer the first one gave. -/
theorem chain_keeps_from (n : String) : ∀ (rest : List Version) (head : Version)
    (s : Option Settings), Chain (head :: rest) → head.settingsOf n = some s →
    (∀ v ∈ rest, ∃ t, v.settingsOf n = some t) →
    ∀ v ∈ rest, ∀ t, v.settingsOf n = some t → t = s
  | [], head, s, _, _, _ => by
    -- The chain ends here: there is no later version to disagree.
    intro v hv
    simp at hv
  | w :: ws, head, s, hchain, hstart, hpres => by
    -- The first step keeps this field's settings, and the rest of the chain
    -- starts from the version that step produced.
    simp only [Chain] at hchain
    obtain ⟨hkept, hchain'⟩ := hchain
    obtain ⟨t0, ht0⟩ := hpres w (by simp)
    have hstep : t0 = s := hkept n s t0 hstart ht0
    intro v hv t ht
    rcases List.mem_cons.mp hv with rfl | hv'
    · -- The field in this version has the settings the step passed on.
      have hsame : some t = some t0 := by rw [← ht, ht0]
      rw [Option.some.inj hsame, hstep]
    · -- A later version: the induction hypothesis walks the rest of the chain,
      -- handing the settings it ends at back to the ones this step passed on.
      have hlater := chain_keeps_from n ws w t0 hchain' ht0
        (fun x hx => hpres x (List.mem_cons_of_mem _ hx)) v hv' t ht
      rw [hlater, hstep]

/-- An accepted chain of versions never changes a field's settings: the pieces
    cut under the first version are the pieces every later version reads, which
    is what the version rule buys. -/
theorem chain_keeps_settings (first : Version) (rest : List Version) (n : String)
    (s : Option Settings) (hchain : Chain (first :: rest))
    (hstart : first.settingsOf n = some s)
    (hpres : ∀ v ∈ rest, ∃ t, v.settingsOf n = some t) :
    ∀ v ∈ rest, ∀ t, v.settingsOf n = some t → t = s :=
  chain_keeps_from n rest first s hchain hstart hpres

/-- A chain that keeps a field in every version hands the field's settings from
    the last version back to the first: the settings a version states are the
    settings the first version stated, which is what makes a re-cut with a later
    version's definition cut the same pieces. -/
theorem chain_end_keeps_start (first last : Version) (rest : List Version) (n : String)
    (s t : Option Settings) (hchain : Chain (first :: rest))
    (hlast : last ∈ rest)
    (hstart : first.settingsOf n = some s)
    (hpres : ∀ v ∈ rest, ∃ u, v.settingsOf n = some u)
    (hend : last.settingsOf n = some t) : t = s :=
  chain_keeps_settings first rest n s hchain hstart hpres last hlast t hend

/-- A two-version chain is exactly one keeping step, which is the shape the
    merge handler checks when a peer's definition block arrives. -/
theorem chain_two_iff (a b : Version) : Chain [a, b] ↔ Kept a b := by
  -- The singleton's chain holds trivially, so only the step is left.
  simp [Chain]

/-- RED: without the version rule, two versions of one field share nothing. A
    field with the defaults and a later version with other sizes are each
    acceptable on their own, so it is the version rule and nothing in the size
    rules that keeps the pieces readable. -/
theorem neg_two_versions_differ :
    ∃ prev next : Version, ∃ n : String, prev.settingsOf n = some (some fastcdc) ∧
      next.settingsOf n = some (some (fastcdc.withSizes 8 16 32)) ∧
        ¬ Kept prev next := by
  refine ⟨⟨[⟨"Blob.data", some fastcdc⟩]⟩, ⟨[⟨"Blob.data", some (fastcdc.withSizes 8 16 32)⟩]⟩,
    "Blob.data", ?_, ?_, ?_⟩
  · -- The first version states the defaults.
    simp [Version.settingsOf, settingsIn]
  · -- The next version states other sizes under the same name.
    simp [Version.settingsOf, settingsIn]
  · -- The rule refuses it, because the sizes differ.
    refine changed_settings_refused ⟨[⟨"Blob.data", some fastcdc⟩]⟩
      ⟨[⟨"Blob.data", some (fastcdc.withSizes 8 16 32)⟩]⟩ "Blob.data" fastcdc
      (fastcdc.withSizes 8 16 32) ?_ ?_ ?_
    · -- Two settings with different sizes are two settings.
      intro h
      have := congrArg Settings.minKib h
      simp [Settings.withSizes, fastcdc] at this
    · simp [Version.settingsOf, settingsIn]
    · simp [Version.settingsOf, settingsIn]

/-! ## 5. The same field under another name -/

/-- A field of one collection version as the version rule sees it: the ID that
    survives a rename, the name it answers to, and the settings it states. The
    crate's `crates/foundation/schema/src/field.rs` `FieldDescription`. -/
structure IdField where
  /-- The field's ID, which a rename leaves alone. -/
  id : String
  /-- The field's name, `Type.field`'s second half. -/
  name : String
  /-- The settings it states, or none. -/
  pieces : Option Settings
  deriving DecidableEq, Repr

/-- One version of a collection, its fields with their IDs, so two versions can
    be compared field by field. -/
structure IdVersion where
  /-- The version's fields, in declaration order. -/
  fields : List IdField
  deriving DecidableEq, Repr

/-- The settings a list of fields states for the field whose ID is `k`: none
    when no field carries that ID, and otherwise that field's own answer. The
    crate's `crates/foundation/schema/src/collection.rs`
    `CollectionVersion::field_by_id`. -/
def idSettingsIn : List IdField → String → Option (Option Settings)
  | [], _ => none
  -- The field carries the ID: answer its settings, even when it states none.
  | f :: fs, k => if f.id = k then some f.pieces else idSettingsIn fs k

/-- The settings a list of fields states for the field named `n`, which is the
    crate's `CollectionVersion::field_by_name`. -/
def nameSettingsIn : List IdField → String → Option (Option Settings)
  | [], _ => none
  -- The field carries the name: answer its settings, even when it states none.
  | f :: fs, n => if f.name = n then some f.pieces else nameSettingsIn fs n

/-- The settings a list of fields states for the field named `n` that carries
    no ID: the name lookup, answered only when the field with that name states
    no ID. The crate's `crates/foundation/schema/src/pieces_rules.rs`
    `field_by_name(..).filter(|f| f.id.is_empty())`: a field with a fresh ID
    under a stored name is new, and its settings are not the stored field's. -/
def idLessNameSettingsIn : List IdField → String → Option (Option Settings)
  | [], _ => none
  -- The first field carrying the name answers: its settings if it has no ID,
  -- and nothing when it has one, since such a field is new.
  | f :: fs, n =>
    if f.name = n then (if f.id = "" then some f.pieces else none) else idLessNameSettingsIn fs n

/-- The settings `next` states for the field `old`: the ones the field with its
    ID states, when the previous version gives it an ID, and otherwise the ones
    a field with no ID under its name states. This is `ensure_piece_settings_kept`:
    two fields are the same when both carry the same non-empty ID, and by name
    only when neither carries an ID. A rename keeps the ID, so the settings are
    still found and compared; an ID-bearing stored field is never matched by name. -/
def statesFor (next : List IdField) (old : IdField) : Option (Option Settings) :=
  if old.id = "" then idLessNameSettingsIn next old.name else idSettingsIn next old.id

/-- The version rule, matching a field by its ID: every field the previous
    version states keeps its settings in the next one. This is
    `crates/foundation/schema/src/pieces_rules.rs` `ensure_piece_settings_kept`
    read as a statement. -/
def KeptBy (prev next : IdVersion) : Prop :=
  ∀ f ∈ prev.fields, ∀ t : Option Settings, statesFor next.fields f = some t → t = f.pieces

/-- The version rule matching a field by its name instead, which is what the
    code would do without the ID lookup. The RED below shows what it misses. -/
def KeptByName (prev next : IdVersion) : Prop :=
  ∀ f ∈ prev.fields, ∀ t : Option Settings,
    nameSettingsIn next.fields f.name = some t → t = f.pieces

/-- A field with an ID is compared only with the field carrying that ID,
    whatever that field is called: the name never enters the answer. -/
theorem statesFor_of_id (next : List IdField) (old : IdField) (hid : old.id ≠ "") :
    statesFor next old = idSettingsIn next old.id := by
  -- Only the ID branch runs when the version states an ID.
  simp [statesFor, hid]

/-- A field the next version states under the previous one's ID is the field
    the rule compares. -/
theorem statesFor_head (rest : List IdField) (old g : IdField)
    (hid : old.id ≠ "") (hsame : g.id = old.id) :
    statesFor (g :: rest) old = some g.pieces := by
  -- The first field the lookup meets is the one carrying the ID.
  simp [statesFor, hid, idSettingsIn, hsame]

/-- A previous version whose field has no ID falls back to the name, which is
    the shape a version built without IDs has. -/
theorem statesFor_no_id (next : List IdField) (old : IdField) (hid : old.id = "") :
    statesFor next old = idLessNameSettingsIn next old.name := by
  -- No ID means no ID branch to take, so the name decides.
  simp [statesFor, hid]

/-- A field that keeps its ID and changes its name is the same field: the
    settings the rule compares are the renamed field's, not the old name's. -/
theorem a_rename_is_the_same_field :
    statesFor [⟨"f1", "voice", none⟩] ⟨"f1", "audio", some fastcdc⟩ = some none := by
  -- The ID survives the rename, so the renamed field's answer is the one read.
  simp [statesFor, idSettingsIn]

/-- A rename cannot carry a size change: the field keeps its ID, so the rule
    finds it under its new name and refuses the other sizes. -/
theorem a_rename_cannot_carry_a_change (next : IdVersion) (s : Settings)
    (hne : s ≠ fastcdc) (hnext : next.fields = [⟨"f1", "voice", some s⟩]) :
    ¬ KeptBy ⟨[⟨"f1", "audio", some fastcdc⟩]⟩ next := by
  intro hkept
  -- The rule compares the renamed field with the field the ID names.
  have hfound : statesFor next.fields ⟨"f1", "audio", some fastcdc⟩ = some (some s) := by
    rw [hnext]
    simp [statesFor, idSettingsIn]
  have hsame := hkept ⟨"f1", "audio", some fastcdc⟩ (by simp) (some s) hfound
  -- Both sides are the same settings, so the sizes cannot differ.
  exact hne (Option.some.inj hsame)

/-- A rename that keeps the sizes passes: the settings are what the rule
    compares, and the name is not part of them. -/
theorem a_rename_that_keeps_the_settings_passes (next : IdVersion)
    (hnext : next.fields = [⟨"f1", "voice", some fastcdc⟩]) :
    KeptBy ⟨[⟨"f1", "audio", some fastcdc⟩]⟩ next := by
  intro f hf t ht
  -- The only field the previous version states is the one being renamed.
  simp at hf
  subst hf
  rw [hnext] at ht
  -- Its settings are the ones the renamed field states.
  have hs : some fastcdc = t := by simpa [statesFor, idSettingsIn] using ht
  exact hs.symm

/-- RED: with the name as the key, a rename and a size change together are
    invisible. The rule looks for the old name, finds nothing, and lets the
    version through, so a field the pieces were cut under is read at other
    sizes. -/
theorem name_matching_lets_a_rename_carry_a_change (s : Settings) (hne : s ≠ fastcdc) :
    ∃ prev next : IdVersion,
      prev = ⟨[⟨"f1", "audio", some fastcdc⟩]⟩ ∧
        next = ⟨[⟨"f1", "voice", some s⟩]⟩ ∧ KeptByName prev next ∧ ¬ KeptBy prev next := by
  refine ⟨⟨[⟨"f1", "audio", some fastcdc⟩]⟩, ⟨[⟨"f1", "voice", some s⟩]⟩, rfl, rfl, ?_, ?_⟩
  · -- The old name is gone, so the name lookup answers nothing to compare.
    intro f hf t ht
    simp only [IdVersion.fields, List.mem_singleton] at hf
    subst hf
    have : nameSettingsIn [⟨"f1", "voice", some s⟩] "audio" = none := by
      simp [nameSettingsIn]
    rw [this] at ht
    simp at ht
  · -- The ID lookup still finds the field, so the change is refused there.
    exact a_rename_cannot_carry_a_change ⟨[⟨"f1", "voice", some s⟩]⟩ s hne rfl

/-- A field the next version no longer states is not compared, so dropping a
    field is allowed. This is the code's `continue`. -/
theorem dropped_keyed_field_allowed (prev : IdVersion) : KeptBy prev ⟨[]⟩ := by
  intro f _ t ht
  -- The empty version states no field at all.
  simp [statesFor, idSettingsIn, idLessNameSettingsIn] at ht

/-- The ID lookup answers something only for an ID some field carries, and that
    field's settings are the answer. -/
theorem mem_of_idSettingsIn : ∀ (fs : List IdField) (k : String) (o : Option Settings),
    idSettingsIn fs k = some o → ∃ f ∈ fs, f.id = k ∧ f.pieces = o
  | [], _, _, h => by simp [idSettingsIn] at h
  | f :: fs, k, o, h => by
    by_cases hk : f.id = k
    · -- The head carries the ID.
      exact ⟨f, List.mem_cons.mpr (Or.inl rfl), hk, by simpa [idSettingsIn, hk] using h⟩
    · -- The ID is further down.
      have h' : idSettingsIn fs k = some o := by simpa [idSettingsIn, hk] using h
      obtain ⟨g, hg, hgk, hgo⟩ := mem_of_idSettingsIn fs k o h'
      exact ⟨g, List.mem_cons.mpr (Or.inr hg), hgk, hgo⟩

/-- A list holds a field's ID's settings when the field is the only one that
    carries that ID. -/
theorem idSettingsIn_self : ∀ (fs : List IdField) (f : IdField), f ∈ fs →
    (∀ g ∈ fs, g.id = f.id → g = f) → idSettingsIn fs f.id = some f.pieces
  | [], f, hmem, _ => by simp at hmem
  | g :: gs, f, hmem, huniq => by
    by_cases hk : g.id = f.id
    · -- The head carries the ID, and no other field may, so the head is this one.
      have hsame : g = f := huniq g (List.mem_cons.mpr (Or.inl rfl)) hk
      subst hsame
      simp [idSettingsIn]
    · -- The field is further down the list.
      rcases List.mem_cons.mp hmem with rfl | hmem'
      · exact absurd hk (by simp)
      · simp only [idSettingsIn, if_neg hk]
        exact idSettingsIn_self gs f hmem' (fun x hx => huniq x (List.mem_cons.mpr (Or.inr hx)))

/-- A list holds a field's name's settings when the field is the only one that
    carries that name. -/
theorem nameSettingsIn_self : ∀ (fs : List IdField) (f : IdField), f ∈ fs →
    (∀ g ∈ fs, g.name = f.name → g = f) → nameSettingsIn fs f.name = some f.pieces
  | [], f, hmem, _ => by simp at hmem
  | g :: gs, f, hmem, huniq => by
    by_cases hk : g.name = f.name
    · -- The head carries the name, and no other field may, so the head is this one.
      have hsame : g = f := huniq g (List.mem_cons.mpr (Or.inl rfl)) hk
      subst hsame
      simp [nameSettingsIn]
    · -- The field is further down the list.
      rcases List.mem_cons.mp hmem with rfl | hmem'
      · exact absurd hk (by simp)
      · simp only [nameSettingsIn, if_neg hk]
        exact nameSettingsIn_self gs f hmem' (fun x hx => huniq x (List.mem_cons.mpr (Or.inr hx)))

/-- A list holds a field's name's settings under the ID-less name lookup when
    the field has no ID and is the only one carrying that name. -/
theorem idLessNameSettingsIn_self : ∀ (fs : List IdField) (f : IdField), f ∈ fs →
    f.id = "" → (∀ g ∈ fs, g.name = f.name → g = f) →
    idLessNameSettingsIn fs f.name = some f.pieces
  | [], f, hmem, _, _ => by simp at hmem
  | g :: gs, f, hmem, hid, huniq => by
    by_cases hk : g.name = f.name
    · -- The head carries the name, and no other field may, so the head is this one,
      -- and it carries no ID because this field does not.
      have hsame : g = f := huniq g (List.mem_cons.mpr (Or.inl rfl)) hk
      subst hsame
      simp [idLessNameSettingsIn, hid]
    · -- The field is further down the list.
      rcases List.mem_cons.mp hmem with rfl | hmem'
      · exact absurd hk (by simp)
      · simp only [idLessNameSettingsIn, if_neg hk]
        exact idLessNameSettingsIn_self gs f hmem' hid
          (fun x hx => huniq x (List.mem_cons.mpr (Or.inr hx)))

/-- A field with a fresh ID under a stored field's name is new: the stored
    field's name does not reach it, so its own sizes are accepted. -/
theorem statesFor_fresh_id_is_new :
    statesFor [⟨"3", "data", some (fastcdc.withSizes 32 64 128)⟩]
      ⟨"2", "data", some fastcdc⟩ = none := by
  -- The ID lookup finds nothing, and no name lookup runs for an ID-bearing field.
  simp [statesFor, idSettingsIn, idLessNameSettingsIn]

/-- A field with a fresh ID under a stored field's name is new: the stored
    field's name does not reach it, so its own sizes are accepted. -/
theorem a_new_field_under_a_stored_name_is_not_compared :
    KeptBy ⟨[⟨"2", "data", some fastcdc⟩]⟩ ⟨[⟨"3", "data", some (fastcdc.withSizes 32 64 128)⟩]⟩ := by
  intro f hf t ht
  -- The only stored field has an ID no next field carries, and no name lookup
  -- runs for it, so the lookup answers nothing.
  simp only [IdVersion.fields, List.mem_singleton] at hf
  subst hf
  simp [statesFor, idSettingsIn, idLessNameSettingsIn] at ht

/-- A stored field with no ID, as the SDL gives a self-referencing relation, is
    replaced by a field with a fresh ID: the name fallback does not reach a
    field with an ID, so the replacement keeps its own sizes. -/
theorem an_id_less_field_replaced_by_a_new_id_field_is_not_compared :
    KeptBy ⟨[⟨"", "friend", none⟩]⟩ ⟨[⟨"2", "friend", some (fastcdc.withSizes 32 64 128)⟩]⟩ := by
  intro f hf t ht
  -- The stored field has no ID and the next field under its name has one, so
  -- neither lookup answers.
  simp only [IdVersion.fields, List.mem_singleton] at hf
  subst hf
  simp [statesFor, idLessNameSettingsIn] at ht

/-- A stored field with no ID keeps its sizes when the next version states it
    with no ID either: the name lookup finds it. -/
theorem an_id_less_field_keeps_its_sizes :
    statesFor [⟨"", "friend", some fastcdc⟩] ⟨"", "friend", some fastcdc⟩ =
      some (some fastcdc) := by
  -- No ID on either side, so the name lookup is the one that answers.
  simp [statesFor, idLessNameSettingsIn]

/-- An ID-less field under a new name is dropped and added: the lookup searches
    the stored field's name in the next version, finds nothing, and answers
    `none`, so the stored field is not compared with the renamed one. -/
theorem an_id_less_field_renamed_is_dropped_and_added :
    statesFor [⟨"", "voice", some (fastcdc.withSizes 32 64 128)⟩]
      ⟨"", "audio", some fastcdc⟩ = none := by
  -- The old name is absent from the next version, so the name lookup answers nothing.
  simp [statesFor, idSettingsIn, idLessNameSettingsIn]

/-- An ID-bearing stored field is not matched to an ID-less next field under its
    name: the ID lookup misses and the name lookup is not consulted, so the next
    field is new. -/
theorem statesFor_id_field_is_not_matched_to_an_id_less_field_under_the_name :
    statesFor [⟨"", "data", some (fastcdc.withSizes 32 64 128)⟩]
      ⟨"2", "data", some fastcdc⟩ = none := by
  -- The ID lookup misses and the next version states no ID for a name lookup.
  simp [statesFor, idSettingsIn, idLessNameSettingsIn]

/-- The previous version's field a field of the next one is held to: the field
    carrying its ID, or, when it states no ID, the previous field of its name
    that also states no ID. This is `crates/foundation/schema/src/pieces_rules.rs`
    `piece_fields_to_check`. -/
def heldIn : List IdField → IdField → Option IdField
  | [], _ => none
  -- A next field with no ID matches by name only a stored field with no ID.
  | g :: gs, f =>
    if f.id = "" then
      if g.name = f.name ∧ g.id = "" then some g else heldIn gs f
    -- A next field with an ID matches the stored field carrying that ID.
    else if g.id = f.id then some g else heldIn gs f

/-- A next field with no ID under a stored field's name is new when the stored
    field states an ID, so it is held to the `@pieces` rules. -/
theorem a_new_id_less_field_under_a_stored_field_with_an_id_is_new :
    heldIn [⟨"2", "data", some fastcdc⟩] ⟨"", "data", none⟩ = none := by
  -- The stored field has an ID, so the ID-less name match skips it.
  simp [heldIn]

/-- RED: with the name lookup alone, a field with a fresh ID under a stored
    name is held to the stored field's sizes. The stored field's name finds the
    replacement, and the sizes disagree, so the version is refused when it is
    in fact a new field. -/
theorem name_lookup_refuses_a_new_field_under_a_stored_name :
    ∃ prev next : IdVersion,
      prev = ⟨[⟨"2", "data", some fastcdc⟩]⟩ ∧
        next = ⟨[⟨"3", "data", some (fastcdc.withSizes 32 64 128)⟩]⟩ ∧
          ¬ (∀ f ∈ prev.fields, ∀ t : Option Settings,
              nameSettingsIn next.fields f.name = some t → t = f.pieces) ∧
            KeptBy prev next := by
  refine ⟨⟨[⟨"2", "data", some fastcdc⟩]⟩,
    ⟨[⟨"3", "data", some (fastcdc.withSizes 32 64 128)⟩]⟩, rfl, rfl, ?_, ?_⟩
  · -- The name lookup finds the replacement's other sizes and calls them a change.
    intro hsame
    have hfound : nameSettingsIn [⟨"3", "data", some (fastcdc.withSizes 32 64 128)⟩]
        "data" = some (some (fastcdc.withSizes 32 64 128)) := by
      simp [nameSettingsIn]
    have heq := hsame ⟨"2", "data", some fastcdc⟩ (by simp) _ hfound
    have hmin := congrArg Settings.minKib (Option.some.inj heq)
    simp [Settings.withSizes, fastcdc] at hmin
  · -- The ID lookup answers nothing, and no name lookup runs for an ID-bearing field.
    exact a_new_field_under_a_stored_name_is_not_compared

/-- Re-stating a version is never refused, provided no two of its fields share
    an ID or a name: each field's settings are the ones the lookup finds. -/
theorem keyed_kept_self (v : IdVersion)
    (ids : ∀ g ∈ v.fields, ∀ h ∈ v.fields, g.id = h.id → g = h)
    (names : ∀ g ∈ v.fields, ∀ h ∈ v.fields, g.name = h.name → g = h) :
    KeptBy v v := by
  intro f hf t ht
  by_cases hid : f.id = ""
  · -- No ID: the ID-less name lookup finds the field itself.
    have hself := idLessNameSettingsIn_self v.fields f hf hid (fun g hg => names g hg f hf)
    rw [statesFor_no_id v.fields f hid] at ht
    rw [hself] at ht
    exact (Option.some.inj ht).symm
  · -- An ID: the ID lookup finds the field itself.
    have hself := idSettingsIn_self v.fields f hf (fun g hg => ids g hg f hf)
    rw [statesFor_of_id v.fields f hid] at ht
    simp only [hself] at ht
    exact (Option.some.inj ht).symm

/-- The settings a version states for one ID alone: the version rule read for a
    single field, which is what a chain of versions passes on. -/
def KeptForId (prev next : IdVersion) (k : String) : Prop :=
  ∀ o t : Option Settings, idSettingsIn prev.fields k = some o →
    idSettingsIn next.fields k = some t → t = o

/-- The field-by-field rule holds the per-ID rule too, for any ID the previous
    version states: the field that carries the ID is compared with the field
    that carries it next. -/
theorem kept_by_keeps_id (prev next : IdVersion) (k : String) (hk : k ≠ "")
    (hkept : KeptBy prev next) : KeptForId prev next k := by
  intro o t hprev hnext
  -- A field of the previous version carries the ID.
  obtain ⟨f, hf, hfk, hfo⟩ := mem_of_idSettingsIn prev.fields k o hprev
  have hfid : f.id ≠ "" := by rw [hfk]; exact hk
  -- The next version finds that field by its ID, under any name.
  have hfound : statesFor next.fields f = some t := by
    rw [statesFor_of_id next.fields f hfid]
    rw [hfk]
    simp only [hnext]
  have hsame := hkept f hf t hfound
  rw [hfo] at hsame
  exact hsame

/-- One step of a version history under the ID rule: every field the earlier
    version states keeps its settings in the next one. -/
def KeyedChain : List IdVersion → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => (∀ k, KeptForId a b k) ∧ KeyedChain (b :: rest)

/-- An accepted chain of versions hands one field's settings, looked up by its
    ID, from the first version to every later one that still states the field:
    the pieces cut under the first version are the pieces every later version
    reads, however the field is renamed along the way. -/
theorem keyed_chain_keeps_settings (first : IdVersion) (rest : List IdVersion)
    (k : String) (o : Option Settings)
    (hchain : KeyedChain (first :: rest))
    (hstart : idSettingsIn first.fields k = some o)
    (hpres : ∀ v ∈ rest, ∃ t, idSettingsIn v.fields k = some t) :
    ∀ v ∈ rest, ∀ t, idSettingsIn v.fields k = some t → t = o := by
  induction rest generalizing first with
  | nil =>
    -- The chain ends here: there is no later version to disagree.
    intro v hv
    simp at hv
  | cons w ws ih =>
    -- The first step keeps this ID's settings, and the rest of the chain starts
    -- from the version that step produced.
    simp only [KeyedChain] at hchain
    obtain ⟨hstep, hchain'⟩ := hchain
    obtain ⟨t0, ht0⟩ := hpres w (List.mem_cons.mpr (Or.inl rfl))
    have hsame : t0 = o := hstep k o t0 hstart ht0
    intro v hv t ht
    rcases List.mem_cons.mp hv with rfl | hv'
    · -- This version states the settings the step passed on.
      have hs : some t = some t0 := by rw [← ht, ht0]
      rw [Option.some.inj hs, hsame]
    · -- A later version: the induction hypothesis walks the rest of the chain.
      have ht0' : idSettingsIn w.fields k = some o := by rw [← hsame]; exact ht0
      exact ih w hchain' ht0' (fun x hx => hpres x (List.mem_cons.mpr (Or.inr hx))) v hv' t ht

/-- The settings a chain's first version states for a field are the settings any
    later version states for the field with the same ID, so a re-cut under a
    later definition cuts the same pieces whatever the field is now called. -/
theorem keyed_chain_end_keeps_start (first last : IdVersion) (rest : List IdVersion)
    (k : String) (o t : Option Settings)
    (hchain : KeyedChain (first :: rest)) (hlast : last ∈ rest)
    (hstart : idSettingsIn first.fields k = some o)
    (hpres : ∀ v ∈ rest, ∃ u, idSettingsIn v.fields k = some u)
    (hend : idSettingsIn last.fields k = some t) : t = o :=
  keyed_chain_keeps_settings first rest k o hchain hstart hpres last hlast t hend

/-- A two-version chain is exactly one keeping step under the ID rule, which is
    the shape the merge handler compares when a peer's definition arrives. -/
theorem keyed_chain_two_iff (a b : IdVersion) :
    KeyedChain [a, b] ↔ ∀ k, KeptForId a b k := by
  -- The singleton's chain holds trivially, so only the step is left.
  simp [KeyedChain]

/-- A keeping step of the field-by-field rule is a keeping step for every ID, so
    the two forms agree on two-version chains. -/
theorem keyed_step_from_kept (a b : IdVersion) (hkept : KeptBy a b)
    (k : String) (hk : k ≠ "") : KeptForId a b k :=
  kept_by_keeps_id a b k hk hkept

end BlobPieceRules

#print axioms BlobPieceRules.accepted_iff
#print axioms BlobPieceRules.unknown_cutter_refused
#print axioms BlobPieceRules.unknown_version_refused
#print axioms BlobPieceRules.unknown_cutter_error
#print axioms BlobPieceRules.errors_nil_iff
#print axioms BlobPieceRules.refused_iff_error
#print axioms BlobPieceRules.min_too_small_refused
#print axioms BlobPieceRules.max_too_large_refused
#print axioms BlobPieceRules.out_of_order_refused
#print axioms BlobPieceRules.the_edges_pass
#print axioms BlobPieceRules.defaults_pass
#print axioms BlobPieceRules.accepted_bytes_ordered
#print axioms BlobPieceRules.first_accepted_iff
#print axioms BlobPieceRules.a_default_blob_is_a_valid_first_field
#print axioms BlobPieceRules.a_blob_without_settings_refused
#print axioms BlobPieceRules.settings_off_a_blob_refused
#print axioms BlobPieceRules.gaining_settings_refused
#print axioms BlobPieceRules.changed_settings_refused
#print axioms BlobPieceRules.dropped_field_allowed
#print axioms BlobPieceRules.kept_self
#print axioms BlobPieceRules.chain_keeps_settings
#print axioms BlobPieceRules.chain_end_keeps_start
#print axioms BlobPieceRules.chain_two_iff
#print axioms BlobPieceRules.neg_two_versions_differ
#print axioms BlobPieceRules.statesFor_of_id
#print axioms BlobPieceRules.statesFor_head
#print axioms BlobPieceRules.statesFor_no_id
#print axioms BlobPieceRules.a_rename_is_the_same_field
#print axioms BlobPieceRules.a_rename_cannot_carry_a_change
#print axioms BlobPieceRules.a_rename_that_keeps_the_settings_passes
#print axioms BlobPieceRules.name_matching_lets_a_rename_carry_a_change
#print axioms BlobPieceRules.statesFor_fresh_id_is_new
#print axioms BlobPieceRules.a_new_field_under_a_stored_name_is_not_compared
#print axioms BlobPieceRules.an_id_less_field_replaced_by_a_new_id_field_is_not_compared
#print axioms BlobPieceRules.an_id_less_field_keeps_its_sizes
#print axioms BlobPieceRules.an_id_less_field_renamed_is_dropped_and_added
#print axioms BlobPieceRules.statesFor_id_field_is_not_matched_to_an_id_less_field_under_the_name
#print axioms BlobPieceRules.a_new_id_less_field_under_a_stored_field_with_an_id_is_new
#print axioms BlobPieceRules.name_lookup_refuses_a_new_field_under_a_stored_name
#print axioms BlobPieceRules.dropped_keyed_field_allowed
#print axioms BlobPieceRules.keyed_kept_self
#print axioms BlobPieceRules.kept_by_keeps_id
#print axioms BlobPieceRules.keyed_chain_keeps_settings
#print axioms BlobPieceRules.keyed_chain_end_keeps_start
#print axioms BlobPieceRules.keyed_chain_two_iff

-- The ID lookup misses for an ID no next field carries, so an ID-bearing stored
-- field has no match: the lookup answers none.
#eval BlobPieceRules.statesFor [⟨"3", "data", some BlobPieceRules.fastcdc⟩] ⟨"2", "data", some BlobPieceRules.fastcdc⟩
-- An ID-bearing stored field is not matched to an ID-less next field under its
-- name: the replaced lemma's statement, now answering none.
#eval BlobPieceRules.statesFor [⟨"", "data", some (BlobPieceRules.fastcdc.withSizes 32 64 128)⟩] ⟨"2", "data", some BlobPieceRules.fastcdc⟩
-- An ID-less stored field still matches an ID-less next field by name, so the
-- name branch is not vacuous.
#eval BlobPieceRules.statesFor [⟨"", "friend", some BlobPieceRules.fastcdc⟩] ⟨"", "friend", some BlobPieceRules.fastcdc⟩
-- An ID-bearing stored field still matches the next field carrying its ID
-- under another name, so the ID branch is not vacuous.
#eval BlobPieceRules.statesFor [⟨"f1", "voice", none⟩] ⟨"f1", "audio", some BlobPieceRules.fastcdc⟩
