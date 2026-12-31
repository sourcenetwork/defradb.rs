/-!
# BackupViewSettings: a restored view is held as it was

The story, in plain words. A view can store its output or run each query live,
and each node chooses that for itself: the choice is written in no block that
nodes share. A backup file is made of such blocks and small records, so the
record of a view's version has to say how the view was held, or the node that
restores the file cannot know.

Who acts: the exporter writes the settings by name into the view's record; the
importer reads them and holds the view that way.

What can happen: a record with settings, one without (a file written before the
key existed), one with a name nobody knows (damage), and a node that already
serves the view with settings of its own.

What must never happen: a view that ran live, hiding from each reader what they
may not see, restored as one whose output is stored for everyone; and an import
that changes how a view the node already serves is held.

Rust anchors: `ViewState` in `crates/building-blocks/car/src/record/state.rs`;
`versions` in `crates/database/db/src/backup/car_export/state.rs` (`export`
here); `hold_views` and `view_settings` in
`crates/database/db/src/backup/car_import/state.rs` (`held` and `read` here);
`ViewSetting::name` and `ViewSetting::parse` in
`crates/foundation/schema/src/view_settings.rs` (`Storage.name` and
`Storage.parse`). Head merge and source retention are read by the same two
functions, so one setting stands for the three.
-/

namespace BackupViewSettings

/-- How a view's output is held. -/
inductive Storage where
  /-- Nothing is stored: each query runs live. -/
  | onDemand
  /-- The output is stored, and the sync tree is built at each pull. -/
  | perPull
  /-- The output is stored, and so is the sync tree. -/
  | stored
deriving DecidableEq, Repr

/-- The name a record gives a storage. -/
def Storage.name : Storage → String
  -- Each value has the name a collection version shows.
  | .onDemand => "OnDemand"
  | .perPull => "MaterializedPerPull"
  | .stored => "Materialized"

/-- The storage a name names, if any. -/
def Storage.parse (name : String) : Option Storage :=
  -- Compare with each name in turn; a name of none of them is refused.
  if name = "OnDemand" then some .onDemand
  else if name = "MaterializedPerPull" then some .perPull
  else if name = "Materialized" then some .stored
  else none

/-- The settings an exporter writes into a view's record. -/
def exported (storage : Storage) : Option String := some storage.name

/-- What an importer reads from a record: no key is `OnDemand`, and a name must
be known. The outer `none` is damage. -/
def read : Option String → Option Storage
  -- A file from before the key: such views were served live.
  | none => some .onDemand
  -- A name: the storage it names, or damage.
  | some name => Storage.parse name

/-- How the node holds the view after the import: its own way when it already
serves the view, else as the record says. -/
def held (serving : Option Storage) (record : Option String) : Option Storage :=
  match serving with
  -- The node serves the view: the import leaves it alone.
  | some own => some own
  -- It does not: the record decides.
  | none => read record

/-- Promise: a view restored on a node that does not serve it is held as it was
on the node that exported it. -/
theorem settings_round_trip (storage : Storage) :
    held none (exported storage) = some storage := by
  -- Check each of the three values.
  cases storage <;> decide

/-- Promise: a view of a file without settings runs live, as it did when such a
file was restored before the key existed. -/
theorem old_record_is_on_demand : held none none = some .onDemand := rfl

/-- Promise: an import never changes how a view the node serves is held,
whatever the record says. -/
theorem served_view_keeps_its_own (own : Storage) (record : Option String) :
    held (some own) record = some own := rfl

/-- Promise: a name nobody knows is refused, not read as some default. -/
theorem unknown_name_is_refused (name : String)
    (unknown : ∀ storage : Storage, storage.name ≠ name) :
    held none (some name) = none := by
  -- The name differs from each of the three known ones.
  have live := unknown .onDemand
  have perPull := unknown .perPull
  have stored := unknown .stored
  -- So every comparison in the reader fails.
  simp only [Storage.name] at live perPull stored
  simp [held, read, Storage.parse, Ne.symm live, Ne.symm perPull, Ne.symm stored]

end BackupViewSettings
