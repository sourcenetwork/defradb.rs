-- A replacement chunk is built from the stored source, text and hash, gets its
-- source commitment set, and only then has its vector replaced.
namespace ChunkEmbeddingSwitch

-- Represent the unchanged chunk content independently of its vector.
structure Chunk where
  source : String
  text : String
  hash : String
  vector : List Int

-- Build the chunk document before its embedding is attached.
def chunkDocument (source text hash : String) : Chunk :=
  { source := source, text := text, hash := hash, vector := [] }

-- Attach the source commitment the stored chunk names.
def setSource (chunk : Chunk) (source : String) : Chunk :=
  { chunk with source := source }

-- Replace the vector without touching the content fields.
def replaceVector (chunk : Chunk) (vector : List Int) : Chunk :=
  { chunk with vector := vector }

-- The replacement keeps the source, text and hash and stores the supplied vector.
theorem replacement_preserves_content
    (source text hash : String) (vector : List Int) :
    let replacement :=
      replaceVector (setSource (chunkDocument source text hash) source) vector
    replacement.source = source ∧ replacement.text = text ∧
      replacement.hash = hash ∧ replacement.vector = vector := by
  exact ⟨rfl, rfl, rfl, rfl⟩

-- A block carries an optional commitment to the active embedding settings.
def carryCommitment (commitment : Option String) : List String :=
  commitment.toList

-- Reading the optional commitment recovers what the writer supplied.
theorem read_commitment (commitment : Option String) :
    (carryCommitment commitment).head? = commitment := by
  cases commitment <;> rfl

end ChunkEmbeddingSwitch
