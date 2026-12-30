/-!
A native opener checks CURRENT and the numbered manifest it names before
initializing a directory, with or without a worker pool. It must never write
into such a store or reject an empty lock, unrelated name or missing target.

Rust: crates/engine/storage/src/backends/regolith/foreign.rs
`refuse_foreign`, `numbered_manifest`
-/
namespace NumberedManifest -- A native opener checks CURRENT and the numbered manifest it names before

def numbered (starts digits target : Bool) := starts && digits && target -- A local numeric manifest and its file must agree.

def mayOpen (badger starts digits target : Bool) := -- Each foreign format has independent evidence.
  !badger && !numbered starts digits target -- A lock alone never enters the decision.

-- A coherent foreign pointer is refused regardless of other marker files.
theorem coherent (b : Bool) : mayOpen b true true true = false := by -- Both engines are foreign.
  cases b <;> rfl -- Check each possible prior verdict.

-- Missing targets cannot identify a numbered store on their own.
theorem missing (starts digits : Bool) : mayOpen false starts digits false = true := by -- No complete pointer exists.
  cases starts <;> cases digits <;> rfl -- An absent file breaks every candidate.

-- An unrelated pointer cannot override a genuine Badger marker.
theorem badger (p d f : Bool) : mayOpen true p d f = false := rfl -- Preserve the original detection.

end NumberedManifest -- A matching pointer and file stop initialization before any write.
