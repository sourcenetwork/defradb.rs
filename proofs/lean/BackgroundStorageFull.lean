/-!
A flush or compaction fails and the engine refuses a new write. The storage
adapter must never lose the job name or source kind, report an uncertain
commit, retry a conflict that did not happen, or classify by message text.

Rust: crates/engine/storage/src/corekv/errors.rs
`Error::from`, `Error::is_storage_full`
-/
namespace BackgroundStorageFull -- A flush or compaction fails and the engine refuses a new write. The storage

inductive Kind where -- Job labels and source text cannot change the I/O kind.
  | full | other -- Preserve this distinction across error conversion.

def storageFull (source : Kind) (_message : String) : Bool := -- Read the kind, not the wording.
  match source with -- The same rule applies to flush and compaction.
  | .full => true -- A caller may recover by making room.
  | .other => false -- Other causes keep their own classification.

-- A full device is recognized regardless of the system language.
theorem full (msg : String) : storageFull .full msg = true := rfl -- No fixed text is needed.

-- A misleading diagnostic does not become a storage-full code.
theorem other (msg : String) : storageFull .other msg = false := rfl -- Even a message saying disk full is not enough.

-- Adding the job context must not affect classification.
theorem context (k : Kind) (job msg : String) : storageFull k (job ++ msg) = storageFull k msg := rfl -- The kind is unchanged.

end BackgroundStorageFull -- Preserve the refusal and derive the response code from the typed source.
