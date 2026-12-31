import OrderEncoding.PrefixFree

/-!
# IndexPrefixScan: a read that names a composite index's leading fields finds
every match

The story, in plain words. A secondary index stores one entry per document. An
entry's key is a fixed head (`/index/`, the collection's short ID, the index's
ID), then each indexed field's value encoded in order, then a suffix naming the
document: `/` and the document's short ID. A filter, a relation join or a count
sometimes names only the leading fields of a composite index — a join looks a
parent's children up by the foreign key alone, while the index is on the foreign
key and the title. The old read built the key of exactly the values it was
given and looked it up. On a composite index that key is no entry's key: an
entry's key carries the remaining fields after those values, where the lookup
read a document's short ID, so the read found nothing and the query failed with
`index iteration error: index key missing doc short ID suffix`.

What the code does now (`IndexRead::get_matching` in
`crates/database/db/src/index/manager/read.rs`): when the value list is shorter
than the index's fields, the read is a prefix scan over the encoded values
(`IndexRead::scan_prefix` → `RangeIterator::new_prefix`), so it returns every
entry whose key starts with those bytes. When the value list names every field,
the read is the exact lookup it always was (`IndexRead::get`, which for a
non-unique index is a prefix scan of the same bytes and for a unique index a
direct key read).

Why the prefix scan is exactly right, which is what this file proves. Two
things must hold of the value encoding (`encode_field_value`, which writes each
field with `crates/engine/storage/src/encoding/`):

* an encoded *stored* value is a prefix-free word: no stored value's encoding
  is the front of a different stored value's encoding, so two encodings that
  agree at a key's front agree on the whole word and on everything after it.
  This is what makes a byte prefix land on a value boundary, and it is why the
  values encoded before the scan are the entry's leading fields rather than part
  of a longer value. Lengths are not fixed and are not read from the first byte:
  a string's encoding is the marker `BYTES_MARKER` 6, then its bytes with `0x00`
  written `0x00 0xff`, then the terminator `0x00 0x01` (`bytes.rs:14-33`), so
  `""` is `[6,0,1]` and `"a"` is `[6,97,0,1]` — different lengths, yet neither
  is the front of the other.

  Which part of that is proved and which is assumed, since the difference is the
  point of this paragraph. Proved, in `OrderEncoding/PrefixFree.lean` and applied
  below: `bool` (`[9]`, `[10]`), `null` (`[0]`), a marker with a fixed-width
  big-endian payload (one limb shape of the integer encoding), the terminated
  string body and its descending complement, and any run of such codewords.
  Proved for its bounded integer model, in `IndexPrefix.enc_split`. Assumed, and
  this is the file's one named hypothesis, `Code.prefix_free`: the float
  payload's own bit layout (`OrderEncoding.lean:94-97` excludes the float
  encoder from what that slice proves), the `time` pair of varints, and the JSON
  leaf body beyond composing a path, its separator and a value. Every theorem
  below that splits a key rests on `Code.prefix_free` and is therefore
  *conditional* on it; each says so, and each is stated over an abstract `Code`,
  so it holds for any encoder whose prefix-freedom is established by proof, by
  another model, or by a test.
* the domain is the values an index key *stores*, not every value the encoder can
  write. `PathMax` is encoded as its path and its separator and stops
  (`json.rs:95-103`), so it is a strict front of every leaf at that path
  (`PrefixFree.pathMax_is_prefix`, `PrefixFree.pathMax_not_a_value`) and no
  prefix-free code can contain it. It is a scan *bound* only: the planner's range
  code builds it (`path_bounds.rs:38-45`, `json_empty_array.rs:78-86`), while a
  stored leaf comes from `json_index_leaves` (`json_leaf.rs:86-120`) and is always
  a real scalar. So `Code.stored` names the domain, and every theorem that
  compares two values carries it.
* no encoded value starts with the separator byte `/`, and the key writes no
  separator between one field's value and the next: `IndexDataStoreKey::try_bytes`
  encodes the fields back to back, so the separators stand only in the fixed head
  (`/`, the short ID, `/`, the index ID, `/`) and at the front of the document
  suffix. The suffix's `/` can then never be confused with the start of a value,
  and the values are delimited by prefix-freedom alone rather than by a separator
  that could also fall inside a value.

From those, the file proves:

* `Code.injective` — one encoding per stored value, so equal bytes are equal
  values (conditional on `Code.prefix_free`);
* `Code.split` — an encoded stored value splits off the front of a key uniquely:
  two keys that both start with their leading value at the same value agree on
  that value and on everything after it (conditional on `Code.prefix_free`);
* `encFields_append` — joining two field lists joins their encodings;
* `IndexPrefixScan.partial_read_finds_every_match` — a key starts with the
  encoded leading values exactly when the entry's fields start with those
  values. So a partial read finds every entry whose leading fields match and no
  other entry (conditional on `Code.prefix_free`);
* `IndexPrefixScan.full_read_is_the_exact_entry` — when the values name every
  field, the only entries the read can return are those whose fields are exactly
  those values (conditional on `Code.prefix_free`);
* `IndexPrefixScan.every_document_of_the_values_is_one_entry` — documents
  sharing the values are separate keys: equal keys carry the same fields *and*
  name the same document, so a full read returns one entry per document that
  shares the values, never one document's values as another's (conditional on
  `Code.prefix_free`).
* `IndexPrefixScan.dispatch_splits` — the dispatch takes the prefix-scan branch
  exactly when the value list is shorter than the index's fields, and the exact
  branch when it names them all; a longer list is refused. This one rests on
  nothing.
* `bytes_code_prefix_free`, `bytes_desc_code_prefix_free` and
  `marker_fixed_code_prefix_free` — the part of `Code.prefix_free` that is
  proved rather than assumed, in the shape `Code` needs: a distinct marker in
  front of the terminated string body (both directions) or of a fixed-width
  big-endian payload.

The red side, so the hypotheses are not vacuous: `negative_sep_head_collides`
shows what a raw encoder that writes the separator byte would cost — a pattern
naming one field would match an entry with no fields at all, exactly the
confusion the separator rules out — and `sentinel_breaks_prefix_free` shows the
same for the domain: a code that admits `PathMax` as a stored value has two
codewords with one the front of the other, so prefix-freedom would fail and the
contract could not be stated without `Code.stored`.

Rust owners:
  crates/database/db/src/index/manager/read.rs
  `IndexRead::get_matching`, `IndexRead::scan_prefix`, `IndexRead::get`
  crates/engine/storage/src/index/range_iterator.rs
  `RangeIterator::new_prefix`
  crates/engine/storage/src/index/eq_iterator.rs
  `ExactMatchIterator::new_simple`
  crates/engine/storage/src/keys/datastore/index_key.rs
  `IndexDataStoreKey::try_bytes`
  crates/engine/storage/src/field_value.rs
  `encode_field_value`
-/

namespace IndexPrefixScan

open OrderEncoding
open OrderEncoding.PrefixFree

-- A byte of a key, as a natural number below 256.
abbrev Byte := Nat

-- The separator byte `/`, which every document suffix starts with.
def sep : Nat := 47

-- One encoded field value: a prefix-free, injective code of a value, on the domain
-- of the values an index key stores. The fields fix what the concrete encoders
-- (`encode_field_value` over `crates/engine/storage/src/encoding/`) are relied on
-- for, and nothing else.
structure Code where
  -- The bytes of one indexed field's value: `encode_field_value` of that value.
  enc : Nat → List Byte
  -- An encoded value is never empty, so it has a first byte.
  ne_nil : ∀ v, enc v ≠ []
  -- A first byte below the separator: no encoded value can start a document
  -- suffix, whatever type and sort direction it is (`ENCODED_NULL` 0 through the
  -- integers at 128 and up, never 47).
  head_ne_sep : ∀ v h t, enc v = h :: t → h ≠ sep
  -- Which values a key stores. `PathMax` is outside it: it is a scan bound that is
  -- the path and separator alone (`json.rs:95-103`), a strict front of every leaf
  -- at its path, so no prefix-free code could hold it as a value.
  stored : Nat → Prop
  -- Prefix-free *on the stored values*: when one stored value's bytes are the
  -- front of another's, they are the same value and nothing follows. What buys
  -- this is not a width read from the first byte — `""` is `[6,0,1]` and `"a"`
  -- is `[6,97,0,1]` — but the encoders' own framing: the string encoder escapes
  -- `0x00` as `0x00 0xff` and writes its terminator `0x00 0x01` only at the end,
  -- and each other kind leads with a marker that fixes its layout.
  prefix_free : ∀ {a b : Nat}, stored a → stored b → ∀ {t : List Byte},
    enc a = enc b ++ t → a = b ∧ t = []

-- An encoded value has a first byte and a rest.
theorem Code.cons (c : Code) (v : Nat) : ∃ h0 t0, c.enc v = h0 :: t0 :=
  -- The encoding is not empty, so it starts with a byte.
  List.exists_cons_of_ne_nil (c.ne_nil v)

-- One encoding per stored value: two stored values whose bytes agree are the
-- same value. Conditional on `Code.prefix_free`.
theorem Code.injective (c : Code) {a b : Nat} (ha : c.stored a) (hb : c.stored b)
    (h : c.enc a = c.enc b) : a = b :=
  -- Prefix-freedom with nothing after the second encoding leaves the values
  -- equal and no bytes between them.
  (c.prefix_free ha hb (t := []) (by simpa using h)).1

-- Two keys that both start with a stored encoded value start with the same value,
-- and what follows that value is the same in both. Conditional on
-- `Code.prefix_free`.
theorem Code.split (c : Code) (a b : Nat) (x y : List Byte)
    (ha : c.stored a) (hb : c.stored b)
    (h : c.enc a ++ x = c.enc b ++ y) : a = b ∧ x = y := by
  -- Equal keys starting with the two encodings make one encoding the front of
  -- the other's key, so one is a prefix of the other's encoding.
  rcases List.append_eq_append_iff.mp h with ⟨s, hba, hx⟩ | ⟨s, hab, hy⟩
  · -- The second value's encoding starts with the first's: prefix-freedom makes
    -- the values equal and leaves nothing between the encodings.
    obtain ⟨hval, hs⟩ := c.prefix_free hb ha hba
    -- Nothing between the encodings means the first rest is the second.
    subst hs
    exact ⟨hval.symm, by simpa using hx⟩
  · -- Symmetrically, the first value's encoding starts with the second's.
    obtain ⟨hval, hs⟩ := c.prefix_free ha hb hab
    -- Nothing between the encodings means the second rest is the first.
    subst hs
    exact ⟨hval, by simpa using hy.symm⟩

-- The bytes of a list of indexed values, in field order: `encode_field_value`
-- run down the list.
def encFields (enc : Nat → List Byte) : List Nat → List Byte
  | [] => []
  | v :: vs => enc v ++ encFields enc vs

-- Encoding two field lists one after the other gives one after the other.
theorem encFields_append (enc : Nat → List Byte) : ∀ (p q : List Nat),
    encFields enc (p ++ q) = encFields enc p ++ encFields enc q
  | [], q => by
    -- An empty field list contributes no bytes.
    simp [encFields]
  | v :: vs, q => by
    -- The head value's bytes, then the two rests' bytes.
    simp [encFields, encFields_append enc vs q, List.append_assoc]

-- A document suffix is `/` and the document's short ID, or nothing at all for a
-- key that holds a unique index's values in their place.
def docSuffix (doc : List Byte) : List Byte := sep :: doc

-- A read that names the leading values of a composite index finds exactly the
-- entries whose leading fields are those values.
theorem partial_read_finds_every_match (c : Code) :
    ∀ (values fields suffix : List Nat),
      (suffix = [] ∨ ∃ more, suffix = docSuffix more) →
        (∀ v, v ∈ values → c.stored v) →
          (∀ f, f ∈ fields → c.stored f) →
            ((∃ t, encFields c.enc values ++ t = encFields c.enc fields ++ suffix) ↔
              ∃ rest, fields = values ++ rest)
  | [], fields, suffix, _, _, _ => by
    -- No values: every key starts with no bytes, and every field list starts
    -- with the empty list, so every entry matches and none is left out.
    exact ⟨fun _ => ⟨fields, rfl⟩, fun _ => ⟨encFields c.enc fields ++ suffix, rfl⟩⟩
  | v :: vs, fields, suffix, hsuffix, hvals, hfields => by
    constructor
    · -- An entry the scan returned: its key starts with this value's bytes.
      rintro ⟨t, h⟩
      cases fields with
      | nil =>
        -- The entry has no fields, so its key is the document suffix alone: no
        -- bytes at all, or the separator. An encoded value is neither empty nor
        -- starts with the separator, so the key cannot start with this value.
        exfalso
        obtain ⟨h0, t0, he⟩ := c.cons v
        simp only [encFields, List.nil_append] at h
        rw [he] at h
        simp only [List.cons_append, List.append_assoc] at h
        rcases hsuffix with rfl | ⟨more, rfl⟩
        · -- No suffix at all: the key would be a byte and a rest, so it exists.
          exact absurd h (List.cons_ne_nil h0 _)
        · -- The key's head is the separator, which no encoded value starts with.
          exact c.head_ne_sep v h0 t0 he (List.cons.inj h).1
      | cons f fs =>
        -- Both keys start with a stored encoded value: they agree on the value
        -- and on everything after it, so the rest of the pattern meets the rest
        -- of the entry's fields.
        obtain ⟨hev, hrest⟩ := c.split v f (encFields c.enc vs ++ t)
          (encFields c.enc fs ++ suffix) (hvals v (by simp)) (hfields f (by simp))
          (by simpa [encFields, List.append_assoc] using h)
        subst hev
        -- The rest of the pattern matches the rest of the entry's fields.
        obtain ⟨rest, hfs⟩ :=
          (partial_read_finds_every_match c vs fs suffix hsuffix
            (fun x hx => hvals x (by simp [hx]))
            (fun x hx => hfields x (by simp [hx]))).1 ⟨t, hrest⟩
        exact ⟨rest, by simp [hfs]⟩
    · -- An entry whose leading fields are these values: its key starts with them.
      rintro ⟨rest, rfl⟩
      exact ⟨encFields c.enc rest ++ suffix, by
        rw [encFields_append]
        simp [List.append_assoc]⟩

-- A read naming every field of the index returns only the entries whose fields
-- are exactly those values.
theorem full_read_is_the_exact_entry (c : Code) (values fields suffix : List Nat)
    (hsuffix : suffix = [] ∨ ∃ more, suffix = docSuffix more)
    (hvals : ∀ v, v ∈ values → c.stored v)
    (hfields : ∀ f, f ∈ fields → c.stored f)
    (hlen : values.length = fields.length)
    (h : ∃ t, encFields c.enc values ++ t = encFields c.enc fields ++ suffix) :
    fields = values := by
  -- The values are the front of the entry's fields, and there are as many of
  -- them as there are fields, so nothing follows them.
  obtain ⟨rest, hrest⟩ :=
    (partial_read_finds_every_match c values fields suffix hsuffix hvals hfields).1 h
  cases rest with
  | nil => simpa using hrest
  | cons r rs =>
    -- A field left over would make the entry's key longer than the values.
    exfalso
    have hsame : values.length = values.length + (rs.length + 1) := by
      rw [hrest, List.length_append] at hlen
      exact hlen
    omega

-- Several documents that share every indexed value are separate entries: equal
-- keys carry the same fields and name the same document, so a full match
-- returns one entry per document — one document for a unique index, whose values
-- carry the document's identity in place of a suffix — and never reads one
-- document's key as another's.
theorem every_document_of_the_values_is_one_entry (c : Code) (fields1 fields2 : List Nat)
    (doc1 doc2 : List Byte)
    (hstored1 : ∀ v, v ∈ fields1 → c.stored v)
    (hstored2 : ∀ v, v ∈ fields2 → c.stored v)
    (h : encFields c.enc fields1 ++ docSuffix doc1 = encFields c.enc fields2 ++ docSuffix doc2)
    (hlen : fields1.length = fields2.length) : fields1 = fields2 ∧ doc1 = doc2 := by
  -- A full read of the second entry's values returns the first entry's fields,
  -- since the two value lists are as long as each other.
  have hfields : fields1 = fields2 :=
    (full_read_is_the_exact_entry c fields1 fields2 (docSuffix doc2)
      (Or.inr ⟨doc2, rfl⟩) hstored1 hstored2 hlen ⟨docSuffix doc1, h⟩).symm
  -- Equal fields leave the two document suffixes, so a key names one document.
  have hsuffix : docSuffix doc1 = docSuffix doc2 := by
    rw [hfields] at h
    exact List.append_cancel_left h
  -- Both suffixes start with the separator, so what follows it is the document.
  exact ⟨hfields, (List.cons.inj hsuffix).2⟩

-- `IndexRead::get_matching`: the read is a prefix scan when its value list is
-- shorter than the index's fields, an exact lookup when it names them all, and
-- refuses a longer list.
def isPrefixRead (values total : Nat) : Bool := values < total
def isExactRead (values total : Nat) : Bool := decide (values = total)
def isRefusedRead (values total : Nat) : Bool := decide (total < values)

-- The dispatch takes the prefix branch exactly when the value list is shorter
-- than the index's fields, the exact branch exactly when it names them all,
-- and refuses a longer list (`values.len() < fields.len()`, the exact branch
-- at equality, and the refusal above in `get_matching`).
theorem dispatch_splits (values total : Nat) :
    (isPrefixRead values total = true ↔ values < total) ∧
      (isPrefixRead values total = false ↔ total ≤ values) ∧
      (isExactRead values total = true ↔ values = total) ∧
      (isRefusedRead values total = true ↔ total < values) := by
  simp [isPrefixRead, isExactRead, isRefusedRead, Nat.not_lt]

------------------------------------------------------------------ what is proved

-- The string/bytes body behind its marker is prefix-free. This is part of
-- `Code.prefix_free` that is proved rather than assumed: the marker decides the
-- first byte, and the body is self-delimiting by its escape and its terminator
-- (`PrefixFree.bytes_body_prefix_free`, `bytes.rs:14-33`).
theorem bytes_code_prefix_free (marker : Nat) :
    PrefixFree (fun (v : List Byte) => marker :: encBytesBody v) :=
  marker_prefix_free marker bytes_body_prefix_free

-- The descending string/bytes body behind its marker too: the descending
-- encoder complements each byte of the same body (`bytes.rs:36-42`), and
-- complementing is a bijection of the byte range (`PrefixFree.compl_injective`).
theorem bytes_desc_code_prefix_free (marker : Nat) :
    PrefixFree (fun (v : List Byte) => marker :: encBytesDescBody v) :=
  marker_prefix_free marker bytes_desc_body_prefix_free

-- A marker and a fixed-width big-endian payload are prefix-free: the shape of
-- `bool`, of `null` (a marker and no payload) and of one limb of an integer.
-- An encoder of this shape feeds `Code.prefix_free` with a proof, not a promise.
theorem marker_fixed_code_prefix_free (marker n : Nat) :
    PrefixFree (fun (v : { v : Nat // v < 256 ^ n }) => marker :: beBytes n v.val) :=
  marker_beBytes_prefix_free marker n

---------------------------------------------------------------- the red side

-- What the separator in front of a document suffix buys, by showing its loss:
-- with a raw encoder — no `Code`, since the point is an encoder that writes the
-- separator where a `Code` may not — whose encoding of some value starts with
-- the separator byte, a read naming that one field matches an entry that has no
-- fields at all, whose key is the document suffix alone. That is precisely the
-- mismatch between a filter's values and a whole entry's key which
-- `head_ne_sep` rules out of every `Code`, and without which the case of
-- `partial_read_finds_every_match` for a field-less entry cannot be discharged.
theorem negative_sep_head_collides (enc : Nat → List Byte) (v : Nat) (t : List Byte)
    (h : enc v = sep :: t) :
    ∃ u, encFields enc [v] ++ u = encFields enc [] ++ docSuffix t :=
  -- The pattern's bytes are the suffix's own bytes, so the entry matches.
  ⟨[], by simp [encFields, h, docSuffix]⟩

-- What the `stored` domain buys, by showing its loss: an encoder that writes
-- `PathMax` for one value and a leaf at the same path for another has the first
-- codeword as the front of the second (`json.rs:95-103`), so the two values
-- would have to be equal — and they cannot be, since the sentinel is strictly
-- shorter than the leaf. That is exactly the failure `Code.prefix_free` avoids
-- by holding `PathMax` outside its domain.
theorem sentinel_breaks_prefix_free (path value : List Byte) (hne : value ≠ [])
    (enc : Nat → List Byte) (a b : Nat)
    (ha : enc a = JsonPath.pathMax path) (hb : enc b = JsonPath.entry path value) :
    ¬ (∀ {x y : Nat} {t : List Byte}, enc x = enc y ++ t → x = y ∧ t = []) := by
  intro hfree
  -- The sentinel's codeword is a front of the leaf's: the leaf is the sentinel
  -- and then the value's own bytes.
  obtain ⟨rest, hrest⟩ := pathMax_is_prefix path value
  have hfront : enc b = enc a ++ rest := by rw [ha, hb]; exact hrest
  -- So prefix-freedom would make the leaf *be* the sentinel, with nothing after
  -- it — and the sentinel is strictly shorter than the leaf.
  have hnil : rest = [] := (hfree hfront).2
  have heq : JsonPath.entry path value = JsonPath.pathMax path := by
    rw [hrest, hnil, List.append_nil]
  exact pathMax_not_a_value path value hne heq.symm

end IndexPrefixScan
