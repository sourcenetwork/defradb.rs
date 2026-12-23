import OrderEncoding.BytesEnc
import OrderEncoding.JsonPath
import OrderEncoding.PerType

/-!
# OrderEncoding.PrefixFree — which encodings are prefix-free codes, and why

The story, in plain words. An index key is a run of encoded values written back
to back (`IndexDataStoreKey::try_bytes`). A read that names only the first
fields of a composite index is a byte prefix scan, and it lands on the entries
whose leading fields match only if no encoded value is the front of another
one. That property — "prefix-free" — is what this file proves for the encodings
small enough to model byte for byte.

What is proved here:

* `prefixFree_of_length` — a fixed-width encoding is prefix-free as soon as it
  is injective: two codewords of equal width cannot be a proper front of each
  other, and equal ones are the same value. `bool_asc_prefix_free`,
  `null_asc_prefix_free` and `marker_beBytes_prefix_free` are its instances: a
  lone marker (bool, null) and a marker followed by a fixed-width big-endian
  payload (a float's eight payload bytes, a multi-byte integer's limbs).
* `bytes_body_prefix_free` — the **terminated** string/bytes body is prefix-free,
  and this one is a real argument, not a width count. Content `0x00` is written
  `0x00 0xff` and the terminator is `0x00 0x01` (`bytes.rs:14-33`), so a decoder
  that reads one token at a time and stops at the terminator exists
  (`decodeBody`); it inverts the encoder and hands back whatever followed it.
  From that, one body being the front of another forces the two strings equal
  and nothing between them.
* `bytes_desc_body_prefix_free` — the descending string is the ascending body
  with every byte ones-complemented (`bytes.rs:36-42`). That map is a bijection
  of the byte range (`compl_injective`), and a bijection cannot create a front
  where there was none (`prefixFree_map`).
* `encList_prefix_iff` — a run of codewords decodes uniquely: when one run is
  the front of another, the shorter run's values are the front of the longer
  run's. This is the form an index key needs once several field values stand in
  a row.
* `prefixFree_prepend` / `descending_leaf_prefix_free` — a fixed prefix, and so a
  fixed JSON path and separator, keeps a code prefix-free: for one path a leaf's
  front meets its value's own code and never the middle of one (`json.rs:111-116`).
* `pathMax_is_prefix` and `pathMax_not_a_value` — the one encoding that is *not*
  prefix-free, and why it does not matter: `PathMax` is written as its path, its
  separator and nothing else (`json.rs:95-103`), so it is the front of every leaf
  at that path, and it is strictly shorter than every one of them — the codeword
  of no value at all. It is only ever a scan bound, never a stored value, so the
  index's contract is prefix-free on the domain of *stored* values and leaves
  `PathMax` outside it.

What is deliberately *not* proved here, and is named as an assumption where it
is used: the float payload's own bit layout (`OrderEncoding.lean`, "Boundary /
honest reach" — the sign-flip trick is not modeled), `time` (it delegates to two
integer varints, one of which is not the fixed-width shape modeled above), and
the JSON leaf body beyond the composition of the pieces above.

Rust anchors: `crates/engine/storage/src/encoding/` — `bytes.rs:14-42`,
`bool.rs:8-16`, `null.rs:6-15`, `float/mod.rs`, `varint/encode.rs`,
`json.rs:95-116`.
-/

namespace OrderEncoding.PrefixFree

open OrderEncoding

/-- A code is prefix-free when no value's codeword is the front of another's:
    equal fronts force equal values and leave no bytes between them. -/
def PrefixFree {α : Type} (enc : α → Bytes) : Prop :=
  ∀ {a b : α} {t : Bytes}, enc a = enc b ++ t → a = b ∧ t = []

/-- A fixed-width encoding is prefix-free as soon as it is injective: two
    codewords of the same width cannot be a proper front of each other, and
    equal ones are the same value. This is the whole argument for the
    marker-only and marker-plus-fixed-payload encodings. -/
theorem prefixFree_of_length {α : Type} (enc : α → Bytes) {n : Nat}
    (hlen : ∀ v, (enc v).length = n) (hinj : ∀ {a b : α}, enc a = enc b → a = b) :
    PrefixFree enc := by
  intro a b t h
  -- Both codewords are `n` bytes, and the equation adds `t` to one of them.
  have hlen' : (enc a).length = (enc b ++ t).length := by rw [h]
  rw [hlen, List.length_append, hlen] at hlen'
  -- So `t` holds no bytes.
  have ht : t = [] := List.length_eq_zero_iff.mp (by omega)
  refine ⟨hinj ?_, ht⟩
  rw [ht, List.append_nil] at h
  exact h

/-- Splitting a mapped code: when `xs` mapped is `ys` mapped followed by some
    bytes, those bytes are themselves mapped, and `xs` is `ys` plus them. -/
theorem map_prefix_split {f : Nat → Nat} (hf : ∀ a b, f a = f b → a = b) :
    ∀ (ys xs t : Bytes), xs.map f = ys.map f ++ t → ∃ t', t = t'.map f ∧ xs = ys ++ t'
  | [], xs, t, h => by
    -- Nothing follows an empty code: the leftover bytes are `xs`' own image.
    exact ⟨xs, by simpa using h.symm, by simp⟩
  | y :: ys, [], t, h => by
    -- A non-empty code cannot be the empty one, however it is mapped.
    simp only [List.map_nil, List.map_cons, List.nil_append] at h
    exact absurd h.symm (List.cons_ne_nil _ _)
  | y :: ys, x :: xs, t, h => by
    -- The two fronts agree, so the first bytes agree by injectivity, and what
    -- is left is the same question one element shorter.
    simp only [List.map_cons, List.cons_append] at h
    obtain ⟨hxy, htail⟩ := List.cons.inj h
    have hxy' : x = y := hf x y hxy
    subst hxy'
    obtain ⟨t', ht', hsplit⟩ := map_prefix_split hf ys xs t htail
    exact ⟨t', ht', by simp [hsplit]⟩

/-- A byte map that is injective keeps a code prefix-free: the leftover bytes
    are the image of the bytes that stood between the codewords. -/
theorem prefixFree_map {α : Type} {enc : α → Bytes} {f : Nat → Nat}
    (hf : ∀ a b, f a = f b → a = b) (h : PrefixFree enc) :
    PrefixFree (fun v => (enc v).map f) := by
  intro a b t ht
  -- Peel the map off the front: the bytes after `b`'s codeword are `f` of
  -- some bytes, and `a`'s codeword is `b`'s followed by them.
  obtain ⟨t', hteq, hsplit⟩ := map_prefix_split hf (enc b) (enc a) t ht
  obtain ⟨hab, hnil⟩ := h hsplit
  exact ⟨hab, by rw [hteq, hnil, List.map_nil]⟩

/-! ## The marker-only and fixed-payload shapes -/

/-- `encode_bool_ascending` (bool.rs:8-11) is prefix-free: one marker, and the
    two markers differ. -/
theorem bool_asc_prefix_free : PrefixFree encBoolAsc := by
  refine prefixFree_of_length _ (n := 1) (fun v => by cases v <;> simp [encBoolAsc]) ?_
  intro a b h
  -- Equal single-byte codewords: the markers must agree, and they are distinct.
  cases a <;> cases b <;> simp only [encBoolAsc, Bool.false_eq_true, if_true, if_false] at h
  · rfl
  · exact absurd (List.cons.inj h).1 (by decide)
  · exact absurd (List.cons.inj h).1 (by decide)
  · rfl

/-- `encode_null_ascending` (null.rs:6-9) is prefix-free: one value, one
    codeword `[ENCODED_NULL]`. -/
theorem null_asc_prefix_free : PrefixFree (fun _ : Unit => encNullAsc) :=
  prefixFree_of_length (α := Unit) (fun _ => encNullAsc) (n := 1)
    (fun _ => rfl) (fun {a b} _ => by cases a; cases b; rfl)

/-- A big-endian payload is exactly as long as its width. -/
theorem beBytes_len : ∀ (n v : Nat), (beBytes n v).length = n
  | 0, _ => rfl
  | n + 1, v => by simp [beBytes, beBytes_len n]

/-- Reading back `n` big-endian payload bytes gives one value: the payload is
    injective on the values that fit in `n` bytes. -/
theorem beBytes_inj {n v w : Nat} (hv : v < 256 ^ n) (hw : w < 256 ^ n)
    (h : beBytes n v = beBytes n w) : v = w := by
  rcases Nat.lt_trichotomy v w with hlt | heq | hgt
  · -- A smaller value would encode lower, and equal bytes are not lower.
    have := (be_mono n v w hv hw).mp hlt
    rw [h] at this
    exact absurd this Lex.irrefl
  · exact heq
  · -- Symmetrically for the larger value.
    have := (be_mono n w v hw hv).mp hgt
    rw [h] at this
    exact absurd this Lex.irrefl

/-- A marker and a fixed-width big-endian payload are prefix-free: the shape of
    a float's eight payload bytes and of a multi-byte integer's limbs. -/
theorem marker_beBytes_prefix_free (marker n : Nat) :
    PrefixFree (fun v : { v : Nat // v < 256 ^ n } => marker :: beBytes n v.val) :=
  prefixFree_of_length (α := { v : Nat // v < 256 ^ n })
    (fun v => marker :: beBytes n v.val) (n := n + 1) (fun v => by simp [beBytes_len])
    (fun {a b} h => by
    -- Same first byte (the marker), then the payloads are equal, so the values
    -- are: a fixed width leaves no room for one payload to be the other's front.
    have hp : beBytes n a.val = beBytes n b.val := (List.cons.inj h).2
    exact Subtype.ext (beBytes_inj a.2 b.2 hp))

/-! ## The terminated string body -/

/-- One token off a bytes body. `0x00 0xff` is an escaped literal `0x00` content
    byte, `0x00 0x01` is the terminator, and any other byte stands for itself.
    Nothing else can start a token, which is exactly what the escape buys: a
    `0x00` lead is always followed by `0xff` (content) or `0x01` (the end). -/
def decodeBody : Bytes → Option (Bytes × Bytes)
  | [] => none
  | 0 :: 255 :: rest => (decodeBody rest).map (fun p => (0 :: p.1, p.2))
  | 0 :: 1 :: rest => some ([], rest)
  | 0 :: _ => none
  | b :: rest => (decodeBody rest).map (fun p => (b :: p.1, p.2))

/-- One byte of the body: the decoded content byte, then whatever followed the
    rest. This is the step that makes the body self-delimiting. -/
theorem decodeBody_encByte (c : Nat) (rest : Bytes) :
    decodeBody (encByte c ++ rest) = (decodeBody rest).map (fun p => (c :: p.1, p.2)) := by
  by_cases hc : c = 0
  · -- An escaped `0x00`: two bytes of token, one byte back out.
    subst hc
    simp [encByte, decodeBody]
  · -- Any other byte stands for itself and is not the terminator's lead.
    simp [encByte, hc, decodeBody, if_neg hc]

/-- The decoder inverts the body and hands back what followed it. -/
theorem decodeBody_enc : ∀ (s t : Bytes), decodeBody (encBytesBody s ++ t) = some (s, t)
  | [], t => by
    -- The empty string is the terminator and nothing else.
    simp [encBytesBody, decodeBody]
  | c :: cs, t => by
    -- This content byte's token, then the rest of the body.
    show decodeBody ((encByte c ++ encBytesBody cs) ++ t) = some (c :: cs, t)
    rw [List.append_assoc, decodeBody_encByte, decodeBody_enc cs t]
    rfl

/-- The string/bytes body is prefix-free: one body is the front of another only
    when the strings are equal and nothing stands between them. -/
theorem bytes_body_prefix_free : PrefixFree encBytesBody := by
  intro a b t h
  -- Decode both sides: the decoder returns the string and what followed it.
  have h' := congrArg decodeBody h
  have h1 : decodeBody (encBytesBody a) = some (a, []) := by
    simpa using decodeBody_enc a []
  rw [h1, decodeBody_enc b t] at h'
  -- So the two pairs are equal: the strings are, and nothing stood between them.
  have hpair : (a, ([] : Bytes)) = (b, t) := Option.some.inj h'
  have hf := congrArg Prod.fst hpair
  have hs := congrArg Prod.snd hpair
  exact ⟨hf, hs.symm⟩

/-! ## The descending variant -/

/-- The ones-complement of a byte (`bytes.rs:36-42`), and the identity above the
    byte range so the map is injective on all of `Nat`. -/
def compl (b : Nat) : Nat := if b ≤ 255 then 255 - b else b

/-- Complementing a byte is undone by complementing it again: the descending
    encoder is a bijection of the byte range, so it loses no information. -/
theorem compl_injective : ∀ a b : Nat, compl a = compl b → a = b := by
  intro a b h
  by_cases ha : a ≤ 255
  · by_cases hb : b ≤ 255
    · simp only [compl, if_pos ha, if_pos hb] at h; omega
    · simp only [compl, if_pos ha, if_neg hb] at h; omega
  · by_cases hb : b ≤ 255
    · simp only [compl, if_neg ha, if_pos hb] at h; omega
    · simp only [compl, if_neg ha, if_neg hb] at h; omega

/-- The descending string body: the same body, every byte complemented. -/
def encBytesDescBody (v : Bytes) : Bytes := (encBytesBody v).map compl

/-- The descending string body is prefix-free too: complementing is a bijection,
    so it cannot create a front where the ascending body had none. -/
theorem bytes_desc_body_prefix_free : PrefixFree encBytesDescBody :=
  prefixFree_map compl_injective bytes_body_prefix_free

/-! ## Runs of codewords -/

/-- A distinct leading marker keeps a code prefix-free: the marker decides the
    first byte, so two codewords can only front each other when their bodies
    already do. This is the "each kind leads with a marker that fixes its
    layout" step, used once per type in a key. -/
theorem marker_prefix_free {α : Type} {enc : α → Bytes} (marker : Nat)
    (h : PrefixFree enc) : PrefixFree (fun v => marker :: enc v) := by
  intro a b t ht
  cases t with
  | nil =>
    -- Nothing follows: the codewords are equal, so the values are.
    simp only [List.append_nil] at ht
    exact ⟨(h (t := []) (by simpa using ht)).1, rfl⟩
  | cons t0 ts =>
    -- Something follows: it starts with `b`'s first byte, so the codewords
    -- start with the same byte and it is `b`'s body against a longer one.
    simp only [List.cons_append] at ht
    obtain ⟨_, htail⟩ := List.cons.inj ht
    obtain ⟨hab, hnil⟩ := h htail
    exact ⟨hab, by rw [hnil]⟩

/-- The type markers the index writes are all distinct from `/` (47), so no
    encoded value can start a document suffix. The markers are the literal
    constants of `encoding/mod.rs:28-53`; `decide` checks them. -/
theorem markers_ne_sep :
    [mNull, 1, 2, 3, 4, 5, mBytes, 7, mTime, mFalse, mTrue, 11, 12, 13, 14, 15, 16].all
      (fun m => decide (m ≠ 47)) = true := by decide

/-- The integer band `128..253` and the descending null `0xff` miss `/` too:
    every marker from 128 to 255 does. -/
theorem int_markers_ne_sep (m : Nat) (hlow : 128 ≤ m) (hhigh : m ≤ 255) : m ≠ 47 := by
  omega

/-- The bytes of a list of values: each value's codeword, back to back. -/
def encList {α : Type} (enc : α → Bytes) : List α → Bytes
  | [] => []
  | v :: vs => enc v ++ encList enc vs

/-- A run of codewords decodes uniquely: when one run is the front of another,
    the shorter run's values are the front of the longer run's. This is what an
    index key needs once several field values stand in a row — the front of the
    run meets a value boundary, never the middle of a value. -/
theorem encList_prefix_iff {α : Type} {enc : α → Bytes} (hne : ∀ v, enc v ≠ [])
    (hfree : PrefixFree enc) :
    ∀ (p q : List α) (t : Bytes), encList enc p = encList enc q ++ t → ∃ r, p = q ++ r
  | [], q, t, h => by
    -- An empty run in front: the other run must be empty too, or it would be
    -- a codeword followed by bytes and equal to nothing.
    cases q with
    | nil => exact ⟨[], rfl⟩
    | cons b qs =>
      have hb : encList enc (b :: qs) = [] := by
        have := (List.append_eq_nil_iff.mp h.symm).1
        simpa using this
      exact absurd hb (by simp [encList, hne b])
  | p :: ps, q, t, h => by
    cases q with
    | nil => exact ⟨p :: ps, by simp⟩
    | cons b qs =>
      -- Compare the two leading codewords, exactly as two values in a key.
      simp only [encList, List.append_assoc] at h
      rcases List.append_eq_append_iff.mp h with ⟨s, hba, hx⟩ | ⟨s, hab, hy⟩
      · -- The other's first codeword starts with this one's: prefix-freedom
        -- makes the values equal and leaves nothing between them.
        obtain ⟨hb, hs⟩ := hfree hba
        subst hs
        subst hb
        obtain ⟨r, hr⟩ := encList_prefix_iff hne hfree ps qs t (by simpa using hx)
        exact ⟨r, by simp [hr]⟩
      · -- Symmetrically this one's first codeword starts with the other's.
        obtain ⟨hp, hs⟩ := hfree hab
        subst hs
        subst hp
        obtain ⟨r, hr⟩ := encList_prefix_iff hne hfree ps qs t (by simpa using hy.symm)
        exact ⟨r, by simp [hr]⟩

/-! ## A fixed prefix keeps a code prefix-free, and so a fixed path -/

/-- A fixed prefix keeps a code prefix-free: the same bytes in front of both
    codewords are compared and cancelled, leaving the code's own argument. -/
theorem prefixFree_prepend {α : Type} {enc : α → Bytes} (p : Bytes) (h : PrefixFree enc) :
    PrefixFree (fun v => p ++ enc v) := by
  intro a b t ht
  -- The prefix is the same for both, so what follows it is the code's argument.
  rw [List.append_assoc] at ht
  exact h (List.append_cancel_left ht)

/-- A descending JSON leaf at one path is prefix-free as soon as its value's code
    is (`json.rs:111-116`, the normal-value arm): every leaf at that path shares
    the path bytes and the separator, so a front meets a value boundary. -/
theorem descending_leaf_prefix_free {α : Type} {enc : α → Bytes} (path : Bytes)
    (h : PrefixFree enc) : PrefixFree (fun v => JsonPath.entry path (enc v)) := by
  intro a b t ht
  -- The shared path and separator are exactly `pathMax`, which is a prefix.
  have h' : JsonPath.pathMax path ++ enc a = JsonPath.pathMax path ++ enc b ++ t := by
    simpa [JsonPath.entry, JsonPath.pathMax, List.append_assoc] using ht
  exact prefixFree_prepend (JsonPath.pathMax path) h (t := t) h'

/-! ## The sentinel that is not a value -/

/-- `PathMax` is written as its path, its separator and nothing else — the front
    of every leaf at that path (`json.rs:95-103`). -/
theorem pathMax_is_prefix (path value : Bytes) :
    ∃ rest, JsonPath.entry path value = JsonPath.pathMax path ++ rest :=
  ⟨value, by simp [JsonPath.entry, JsonPath.pathMax, List.append_assoc]⟩

/-- `PathMax` is the codeword of no leaf that has a value: a leaf is its path, the
    separator *and* its value bytes, so it is strictly longer. This is the whole
    of why prefix-freedom survives a sentinel that is not prefix-free — the
    sentinel is not in the domain. -/
theorem pathMax_not_a_value (path value : Bytes) (hne : value ≠ []) :
    JsonPath.pathMax path ≠ JsonPath.entry path value := by
  intro h
  -- Cancel the shared path: the sentinel is the separator and the terminator, a
  -- leaf is those two bytes and then its value.
  have h' : [JsonPath.separator, JsonPath.pathEnd] =
      JsonPath.separator :: JsonPath.pathEnd :: value := by
    simpa [JsonPath.pathMax, JsonPath.entry] using List.append_cancel_left h
  -- So the value would have no bytes, and a value has a first one.
  exact hne (List.cons.inj (List.cons.inj h').2).2.symm

end OrderEncoding.PrefixFree
