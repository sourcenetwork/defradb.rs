/-!
# BackupRecordKind: a block's `$dbk` names its record kind, once, and classifies back

The story, in plain words. A backup file is a CAR stream of blocks. Most blocks
are a document's or a collection's payload, which the importer stores without
looking inside. A few are records: DAG-CBOR maps whose `$dbk` key names what the
record is — the header, a document entry, a collection entry, a state record or
the trailer. The reader must tell those two apart before it decides what to do
with a block: a record is decoded by its kind, and a payload is handed on as
bytes.

The classification rule is small. Read the block's first byte: a value that is
not a map, or a map with no `$dbk` key, is a plain block. A map whose `$dbk` is
one of this version's five names is that record kind; a state record is only a
record once its `kind` field names a sub-kind as text, because the sub-kind is
what says how to read the rest of the record. A `$dbk` this version does not
know is a decision the format version makes: at this minor version or older the
file is damaged (the minor that could have defined the kind cannot have written
the file this reader is reading), so the block is refused with an error; at a
newer minor version the kind may be legitimate, so the block is reported as
unknown and the rest of the file can still be read. That is why a newer minor
stays readable: a kind it adds never turns into a plain block that an importer
would store as a document's bytes.

A map that holds two `$dbk` keys, or two `kind` keys, names no single kind, so
it is refused: the duplicate `kind` refusal holds for every record, the state
record's own sub-kind or a field of a newer minor's record alike. After the file's first section, a block
whose `$dbk` is the header's is refused too: a backup has one header. The first
section must be the header, or the file is not a backup at all; a first section
that names two kinds is the damaged record it is anywhere else. Module
`BackupRecordKind` models the classification after the first section, which is
where every block but the header goes.

Who acts: the reader, which classifies every block after checking its bytes
against its CID. What can happen: a block is or is not a map, a map holds no
`$dbk`, one `$dbk` or two, and the `$dbk` is known or unknown; a state record's
`kind` is text, missing, not text, or repeated; the header names this minor
version or a newer one; a block is the file's first section or a later one.
What must never happen: a record read as a plain block, a plain block read as a
record, a kind this version writes read back as anything but itself, an unknown
kind at this minor version swallowed instead of refused, a record with two kind
keys read as either, or a second header read as the first.

What is promised:
- a block that is not a map is a plain block (`classify_not_a_map`);
- a map without `$dbk` is a plain block, whatever its own `kind` field holds
  (`classify_without_dbk`);
- a map whose `$dbk` is a name this version writes, with the fields that kind
  requires, is that record kind, at every minor version
  (`encode_classifies_as_written`), and a state record's text `kind` is what
  makes it one (`classify_state_text_kind`), a sub-kind this version writes;
- a state record with no `kind`, a `kind` that is not text, or two `kind` keys,
  is refused (`classify_state_without_kind`, `classify_state_kind_not_text`,
  `classify_two_state_kinds`);
- an unknown `$dbk` at this minor version or older is an error naming the kind
  (`classify_unknown_old`), and it is never a block or a record
  (`unknown_old_is_not_a_block`); an unknown state sub-kind is decided the same
  way (`classify_unknown_state_kind_old`, `classify_unknown_state_kind_new`);
- an unknown `$dbk` at a newer minor version is reported as unknown
  (`classify_unknown_new`);
- a map with two `$dbk` keys is refused (`classify_two_dbks`), and a map with
  two `kind` keys is refused whatever its `$dbk` is (`classify_two_kinds_any_dbk`,
  `classify_two_state_kinds`), the decoder's key-order check refusing the second
  key before the walk reads it;
- the first section must be the header (`first_section_is_the_header`,
  `first_section_must_be_the_header`), a first section naming the header with two
  `kind` keys is refused (`first_section_header_two_kinds_is_refused`), a first
  section with two `$dbk` keys is refused
  (`first_section_with_two_dbks_is_refused`), a first section that is a
  state record whose `kind` does not read is refused as the damaged record it is
  (`first_section_state_kind_not_text_is_refused`,
  `first_section_state_two_kinds_is_refused`), and a header after it is refused
  (`second_header_is_refused`);
- writing a kind's tag and classifying it gives that kind back
  (`encode_classifies_as_written`): the round trip the writer and the reader
  rely on.

Assumed, not modelled: reading the bytes. The model starts once the bytes are
known to be a DAG-CBOR map (or not) and the fields are known to be text or not;
`read_fields` in the Rust code does the reading and refuses a map that names a
kind and then fails to read, which this model takes as "no classification
happens, the block is an error" and does not restate. A record's bytes after its
one DAG-CBOR value, and the CID check that runs before classification, are not
modelled either: classification only sees blocks whose bytes already hash to
their CID.

Rust anchors: `read_fields` in `crates/building-blocks/car/src/record/kind.rs`
settles the kind in one walk and the state sub-kind in a second, answering a
default `Fields` for a non-map or a map without `$dbk`; `KIND_KEY`, `record_kind`
and `RecordKind::of` in `crates/building-blocks/car/src/record/mod.rs` are the
record layer's view of it; `Kind::Known` and `Kind::Unknown` in
`crates/building-blocks/car/src/record/kind.rs` are the two answers a `$dbk` has;
the five tag strings are in `crates/building-blocks/car/src/record/tag.rs`;
`parse_first` and `parse_section` in `crates/building-blocks/car/src/reader.rs`
are where the first section must be the header and a later header is refused;
and `parse_section` and `push_unknown` in the same file are where an unknown kind
at a minor version at or below `FORMAT_MINOR` becomes `Error::UnknownRecord`
while a newer minor makes an `Event::Unknown`.
-/

namespace BackupRecordKind

/-- The five record kinds this version of the format writes. -/
inductive Kind where
  -- The file's first record: the version and what the backup holds.
  | header
  -- A document's genesis CID, collection and heads.
  | doc
  -- A `@branchable` collection's heads.
  | coll
  -- A collection version, policy, relationship, lens configuration or carried lock.
  | state
  -- The file's last record: its counts and digest.
  | trailer
  deriving DecidableEq, Repr

/-- The `$dbk` string each kind is written with: one exact name per kind, the
same strings `record/tag.rs` holds and `RecordKind::as_str` returns. -/
def Kind.tag : Kind → String
  -- The header record's name.
  | .header => "header"
  -- A document entry's name.
  | .doc => "doc"
  -- A collection entry's name.
  | .coll => "coll"
  -- A state record's name.
  | .state => "state"
  -- The trailer's name.
  | .trailer => "trailer"

/-- The kind a `$dbk` string names, if this version writes it: `none` is a kind
only a newer minor version may define, which the reader then decides about. -/
def Kind.ofTag (name : String) : Option Kind :=
  -- The first matching name, or none when no name matches.
  if name = Kind.tag .header then some .header
  else if name = Kind.tag .doc then some .doc
  else if name = Kind.tag .coll then some .coll
  else if name = Kind.tag .state then some .state
  else if name = Kind.tag .trailer then some .trailer
  else none

/-- A state record's `kind` value, as the walk settles it: missing, text, or a
value that is not text. -/
inductive Subkind where
  -- The map holds no `kind`.
  | absent
  -- The map's `kind` is this text.
  | text (name : String)
  -- The map's `kind` is a value that is not text, which names no sub-kind.
  | notText
  -- The map holds two `kind` keys.
  | twoTexts
  deriving DecidableEq, Repr

/-- What a block's bytes are, as far as classification looks: a map carrying a
`$dbk` with a state sub-kind, a map holding two `$dbk` keys, a map without one,
or bytes that are not a map at all. A `$dbk` that is not text is not modelled:
the walk that reads the key as a string fails, and the block is refused as a
record whose kind does not read (`read_fields`), so no classification happens.
The state sub-kind is modelled only where it decides something: a state record,
or a record of a newer minor whose `kind` may hold anything. -/
inductive Wire where
  -- Bytes that are not a DAG-CBOR map, so a payload this crate never reads.
  | notAMap
  -- A map whose keys hold no `$dbk`.
  | mapWithoutDbk
  -- A map whose `$dbk` is this string and whose `kind` is this value.
  | mapWithDbk (name : String) (sub : Subkind)
  -- A map holding two `$dbk` keys.
  | twoDbks
  deriving DecidableEq, Repr

/-- What the reader settles for one block. -/
inductive Verdict where
  -- A block's payload: handed on as bytes, never decoded.
  | plainBlock
  -- A record of this kind: decoded by its shape.
  | record (kind : Kind)
  -- A kind a newer minor version may define: reported, not decoded.
  | unknown (name : String)
  -- A kind this version cannot accept: the file is damaged.
  | error (name : String)
  -- The file's first section is not the header, so the file is not a backup.
  | notABackup
  deriving DecidableEq, Repr

/-- The state sub-kinds this version writes, as `record/tag.rs` names them;
`awaited` only in a major 2 file, which `BackupAwaitedState.admitted` proves. -/
def subkindKnown (name : String) : Bool :=
  name = "version" || name = "policy" || name = "relationship" || name = "lens"
    || name = "awaited"

/-- The classification of one block after the file's first section: its kind by
its `$dbk`, then the version's decision on an unknown one, then the state
sub-kind where the kind needs one. The first section is `firstSection`'s, so a
header here is a second header. -/
def classifyRecords (minor formatMinor : Nat) (wire : Wire) : Verdict :=
  match wire with
  -- Not a map: a payload, stored as bytes.
  | .notAMap => .plainBlock
  -- A map without a `$dbk`: a payload too.
  | .mapWithoutDbk => .plainBlock
  -- Two `$dbk` keys name no one kind: refused.
  | .twoDbks => .error "$dbk×2"
  -- A map with a `$dbk`: the name decides.
  | .mapWithDbk name sub =>
    -- Two `kind` keys name no one sub-kind, whatever the `$dbk` is: the walk that
    -- reads the map refuses the duplicate key before the kind is weighed.
    if sub = .twoTexts then .error "kind×2" else
    match Kind.ofTag name with
    -- A header past the first section is a second header.
    | some .header => .error "second header"
    -- A state record needs a `kind` this version writes: the minor version
    -- decides an unknown one, as it does an unknown `$dbk`.
    | some .state =>
      match sub with
      | .text sub => 
        if subkindKnown sub then .record .state
        else if minor ≤ formatMinor then .error s!"state/{sub}" else .unknown s!"state/{sub}"
      | .absent => .error "state"
      | .notText => .error "state/kind"
      -- Taken by the duplicate-key branch above; listed so the match is whole.
      | .twoTexts => .error "kind×2"
    -- Any other name this version writes: that kind, whatever its `kind` says.
    | some kind => .record kind
    -- A name it does not: refused at this minor, reported above it. A newer
    -- minor may hold a `kind` of any type, so only the `$dbk` decides.
    | none => if minor ≤ formatMinor then .error name else .unknown name

/-- The file's first section: a backup's is the header, and anything else means
the file is not a backup at all, except a record the kind walk refuses: two
`$dbk` keys, two `kind` keys, or a state record whose `kind` does not read. The
walk reads the state sub-kind with the kind, so those are the damaged records
they are anywhere else rather than another file's blocks. -/
def firstSection (wire : Wire) : Verdict :=
  match wire with
  -- Two `kind` keys are refused wherever they are, the header included.
  | .mapWithDbk _ .twoTexts => .error "kind×2"
  -- A map naming the header is the header; any other name is another file's.
  | .mapWithDbk name sub =>
    match Kind.ofTag name with
    | some .header => .record .header
    -- The state sub-kind is read with the kind, so a `kind` that is not text
    -- fails the walk before the section is weighed.
    | some .state =>
      match sub with
      | .notText => .error "state/kind"
      | _ => .notABackup
    -- Any other name is another file's first block.
    | _ => .notABackup
  -- Two kinds are a damaged record, which the walk refuses wherever it is.
  | .twoDbks => .error "$dbk×2"
  -- A block that names no kind is no backup's header either.
  | _ => .notABackup

/-- The bytes a writer produces for a record of this kind, as classification
sees them: a map carrying the kind's own `$dbk`. -/
def encode (kind : Kind) : Wire :=
  -- The one field classification reads; a state record's text `kind` is the
  -- shape its writer gives it.
  match kind with
  | .state => .mapWithDbk (Kind.tag kind) (.text "version")
  | _ => .mapWithDbk (Kind.tag kind) .absent

/-! ## 1. A block that is not a record is a plain block -/

/-- Promise: bytes that are not a map are a plain block, whatever the version. -/
theorem classify_not_a_map (minor formatMinor : Nat) :
    classifyRecords minor formatMinor .notAMap = .plainBlock := by
  -- The first branch of the classification, for every version.
  rfl

/-- Promise: a map without `$dbk` is a plain block, whatever the version, and
whatever its own `kind` field holds: an importer stores the bytes. -/
theorem classify_without_dbk (minor formatMinor : Nat) :
    classifyRecords minor formatMinor .mapWithoutDbk = .plainBlock := by
  -- The second branch of the classification, for every version.
  rfl

/-! ## 2. A known `$dbk` is that record kind -/

/-- Promise: classifying a kind's own tag gives that kind back. -/
theorem ofTag_tag (kind : Kind) : Kind.ofTag (Kind.tag kind) = some kind := by
  -- One branch per kind: each name matches its own kind first.
  cases kind <;> simp [Kind.ofTag, Kind.tag]

/-- Promise: writing a kind's tag and reading it back gives the kind that was
written, for every kind a later section may hold and every version: the writer
and the reader agree on the tag. The header belongs to the first section, so it
is `first_section_is_the_header`'s. -/
theorem encode_classifies_as_written (minor formatMinor : Nat) (kind : Kind)
    (notHeader : kind ≠ .header) :
    classifyRecords minor formatMinor (encode kind) = .record kind := by
  -- Every kind but the header writes a `$dbk` this version reads; a state
  -- record's own `kind` is the sub-kind its writer gives it.
  cases kind <;> simp_all [classifyRecords, encode, Kind.ofTag, Kind.tag, subkindKnown]

/-- Promise: a state record whose `kind` is a sub-kind this version writes is a
state record, so the sub-kind the record's shape needs is there to read. -/
theorem classify_state_text_kind (minor formatMinor : Nat) (sub : String)
    (known : subkindKnown sub = true) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) (.text sub)) =
      .record .state := by
  -- The state branch takes its known-sub-kind arm.
  simp [classifyRecords, Kind.ofTag, Kind.tag, known]

/-- Promise: a state record with no `kind` is refused: a state record's shape is
its sub-kind's, so one without is not a record and must not be stored as a
payload either. -/
theorem classify_state_without_kind (minor formatMinor : Nat) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) .absent) =
      .error "state" := by
  -- The state branch takes its absent arm.
  simp [classifyRecords, Kind.ofTag, Kind.tag]

/-- Promise: a state record whose `kind` is not text is refused, so a value that
names no sub-kind is damage rather than a record read with none. -/
theorem classify_state_kind_not_text (minor formatMinor : Nat) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) .notText) =
      .error "state/kind" := by
  -- The state branch takes its not-text arm.
  simp [classifyRecords, Kind.ofTag, Kind.tag]

/-! ## 3. An unknown name is decided by the minor version -/

/-- Promise: a state record whose `kind` names a sub-kind this version does not
write is refused at this minor version or older, naming the sub-kind. -/
theorem classify_unknown_state_kind_old (minor formatMinor : Nat) (sub : String)
    (unknown : subkindKnown sub = false) (old : minor ≤ formatMinor) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) (.text sub)) =
      .error s!"state/{sub}" := by
  -- The state branch's unknown-sub-kind arm, at this minor or older.
  simp [classifyRecords, Kind.ofTag, Kind.tag, unknown, old]

/-- Promise: the same sub-kind in a newer minor's file is reported, so a sub-kind
a newer version adds does not stop the file from reading. -/
theorem classify_unknown_state_kind_new (minor formatMinor : Nat) (sub : String)
    (unknown : subkindKnown sub = false) (new : formatMinor < minor) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) (.text sub)) =
      .unknown s!"state/{sub}" := by
  -- The state branch's unknown-sub-kind arm, above this minor.
  have notOld : ¬ minor ≤ formatMinor := Nat.not_le_of_lt new
  simp [classifyRecords, Kind.ofTag, Kind.tag, unknown, notOld]

/-- Promise: an unknown `$dbk` in a file of this minor version or older is an
error naming the kind, so a damaged file is refused rather than half-read. -/
theorem classify_unknown_old (minor formatMinor : Nat) (name : String)
    (sub : Subkind) (notTwo : sub ≠ .twoTexts)
    (unknown : Kind.ofTag name = none) (old : minor ≤ formatMinor) :
    classifyRecords minor formatMinor (.mapWithDbk name sub) = .error name := by
  -- No name matches, and the version is not newer: the refusal branch, unless
  -- the map holds two `kind` keys, which is refused for a name of its own.
  cases sub <;> simp_all [classifyRecords, unknown, old]

/-- Promise: such a block is never mistaken for a payload or for a record, so an
importer cannot store an unknown record's bytes as a document's. -/
theorem unknown_old_is_not_a_block (minor formatMinor : Nat) (name : String)
    (sub : Subkind) (unknown : Kind.ofTag name = none) (old : minor ≤ formatMinor) :
    classifyRecords minor formatMinor (.mapWithDbk name sub) ≠ .plainBlock ∧
      ∀ kind : Kind,
        classifyRecords minor formatMinor (.mapWithDbk name sub) ≠ .record kind := by
  -- The verdict is an `.error` for every sub-kind, which is neither
  -- `.plainBlock` nor `.record`: `.error name` for a name no kind matches, and
  -- the duplicate-key refusal for a map holding two `kind` keys.
  cases sub <;> simp [classifyRecords, unknown, old]

/-- Promise: an unknown `$dbk` in a file of a newer minor version is reported as
unknown, so a kind a newer version added does not stop the file from reading. -/
theorem classify_unknown_new (minor formatMinor : Nat) (name : String)
    (sub : Subkind) (notTwo : sub ≠ .twoTexts)
    (unknown : Kind.ofTag name = none) (new : formatMinor < minor) :
    classifyRecords minor formatMinor (.mapWithDbk name sub) = .unknown name := by
  -- No name matches, and the version is newer: the report branch, unless the map
  -- holds two `kind` keys, which is refused whatever the minor is.
  have notOld : ¬ minor ≤ formatMinor := Nat.not_le_of_lt new
  cases sub <;> simp_all [classifyRecords, unknown, notOld]

/-! ## 4. Two kind keys, and the one header -/

/-- Promise: a map with two `$dbk` keys is refused, so no record is read by a
kind it only half names. -/
theorem classify_two_dbks (minor formatMinor : Nat) :
    classifyRecords minor formatMinor .twoDbks = .error "$dbk×2" := by
  -- The two-`$dbk` branch.
  rfl

/-- Promise: a map with two `kind` keys is refused whatever its `$dbk` is, so no
record is read from a map that names two sub-kinds: the walk reads the keys
before the kind is weighed, so the refusal is the map's, not the state
record's. -/
theorem classify_two_kinds_any_dbk (minor formatMinor : Nat) (name : String) :
    classifyRecords minor formatMinor (.mapWithDbk name .twoTexts) =
      .error "kind×2" := by
  -- The duplicate-key branch, before the name is looked up.
  simp [classifyRecords]

/-- Promise: a state record with two `kind` keys is refused, so no sub-kind is
read from a record that names two. -/
theorem classify_two_state_kinds (minor formatMinor : Nat) :
    classifyRecords minor formatMinor (.mapWithDbk (Kind.tag .state) .twoTexts) =
      .error "kind×2" := by
  -- The duplicate-key branch, whatever the `$dbk` is.
  simp [classifyRecords]

/-- Promise: the file's first section must be the header, or the file is not a
backup: a first section of another kind is refused. -/
theorem first_section_must_be_the_header (kind : Kind) (notHeader : kind ≠ .header) :
    firstSection (encode kind) = .notABackup := by
  -- The first section's name is not the header's, so the file is not a backup.
  cases kind <;> simp_all [firstSection, encode, Kind.ofTag, Kind.tag]

/-- Promise: a map naming the header, as the file's first section, is the header
record: the one shape a backup starts with. Its `kind` is the header's to read,
but two `kind` keys are refused wherever they stand, the header included. -/
theorem first_section_is_the_header (sub : Subkind) (notTwo : sub ≠ .twoTexts) :
    firstSection (.mapWithDbk (Kind.tag .header) sub) = .record .header := by
  -- The header's own name, at the one place it may be; a duplicate `kind` is the
  -- one sub-kind that changes the answer.
  cases sub <;> simp_all [firstSection, Kind.ofTag, Kind.tag]

/-- Promise: a first section naming the header but holding two `kind` keys is
refused rather than read as the header: the duplicate key is a damaged record
wherever it stands, the file's first section included. -/
theorem first_section_header_two_kinds_is_refused :
    firstSection (.mapWithDbk (Kind.tag .header) .twoTexts) = .error "kind×2" := by
  -- The duplicate-key arm, whatever the `$dbk` is.
  simp [firstSection]

/-- Promise: a first section that is a state record whose `kind` is not text is
refused by the kind walk rather than called another file: the walk reads the
sub-kind with the kind, so the damaged record fails before the section is
weighed. -/
theorem first_section_state_kind_not_text_is_refused :
    firstSection (.mapWithDbk (Kind.tag .state) .notText) = .error "state/kind" := by
  -- The state branch's not-text arm.
  simp [firstSection, Kind.ofTag, Kind.tag]

/-- Promise: the same for a first section that is a state record holding two
`kind` keys. -/
theorem first_section_state_two_kinds_is_refused :
    firstSection (.mapWithDbk (Kind.tag .state) .twoTexts) =
      .error "kind×2" := by
  -- The duplicate-key arm, whatever the `$dbk` is.
  simp [firstSection]

/-- Promise: a first section holding two `$dbk` keys is refused by the kind walk
rather than called another file: it is a damaged record wherever it stands. -/
theorem first_section_with_two_dbks_is_refused :
    firstSection .twoDbks = .error "$dbk×2" := by
  -- The two-`$dbk` branch of the first section.
  rfl

/-- Promise: a header after the file's first section is refused, so a backup
names its format version once. -/
theorem second_header_is_refused (minor formatMinor : Nat) :
    classifyRecords minor formatMinor (encode .header) = .error "second header" := by
  -- The header's branch, past the first section.
  simp [classifyRecords, encode, Kind.ofTag, Kind.tag]

end BackupRecordKind
