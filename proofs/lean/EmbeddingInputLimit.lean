/-!
# EmbeddingInputLimit: a model limit is chosen once and respected

The story, in plain words. An embedding model accepts only a bounded amount of
text. A user may state that bound, a supported model may have a known bound,
and otherwise the database uses one conservative default. Whichever bound is
chosen, the text sent to the provider is only a prefix no longer than it.

The model below is deliberately small: strings stand for provider and model
names, a natural number is a token or byte limit, and a list of bytes is text.
The promises are that an explicit non-zero override wins, that known models
derive their published limits, that unknown models fall back to the default,
and that truncation never returns more bytes than the chosen limit.
-/

namespace EmbeddingInputLimit

-- The conservative limit used when no provider or model value is known.
def defaultLimit : Nat := 512

-- The smallest chunk the schema accepts, in characters.
def minChunkWidth : Nat := 64

-- The model limits compiled into the resolver for supported models.
def knownLimit (provider model : String) : Option Nat :=
  -- OpenAI's current text embedding models all accept 8191 input tokens.
  if provider = "openai" ∧
      (model = "text-embedding-3-small" ∨
       model = "text-embedding-3-large" ∨
       model = "text-embedding-ada-002") then
    some 8191
  -- Nomic and BGE-M3 accept 8192 tokens through Ollama.
  else if provider = "ollama" ∧ (model = "nomic-embed-text" ∨ model = "bge-m3") then
    some 8192
  -- All-MiniLM accepts 256 tokens.
  else if provider = "ollama" ∧ model = "all-minilm" then
    some 256
  -- MXBAI Embed Large accepts 512 tokens.
  else if provider = "ollama" ∧ model = "mxbai-embed-large" then
    some 512
  -- Any other model has no compiled limit.
  else
    none

-- A positive explicit override wins; otherwise use the known or default limit.
def resolve (provider model : String) (override : Option Nat) : Nat :=
  -- Look at the explicit override first.
  match override with
  -- A non-zero override is the answer.
  | some n => if n > 0 then n else (knownLimit provider model).getD defaultLimit
  -- Without an override, use the compiled model value or the default.
  | none => (knownLimit provider model).getD defaultLimit

-- Send only the first `limit` bytes of the input.
def truncate (limit : Nat) (text : List UInt8) : List UInt8 :=
  -- Taking a prefix cannot add bytes.
  text.take limit

-- A chunk is no wider than its configured width or the model's limit.
def chunkWidth (configured limit : Nat) : Nat :=
  -- The narrower of the two user-facing bounds wins.
  min configured limit

-- A chunk width is accepted only when it still meets the schema minimum.
def checkedChunkWidth (configured limit : Nat) : Option Nat :=
  -- Derive the effective width first.
  let width := chunkWidth configured limit
  -- Refuse widths the chunk schema would not accept.
  if width < minChunkWidth then none else some width

-- Promise: a positive explicit override is exactly the resolved limit.
theorem override_takes_precedence {provider model : String} {n : Nat} (hn : 0 < n) :
    resolve provider model (some n) = n := by
  -- Open the resolver and use the positive override branch.
  simp [resolve, hn]

-- Promise: a supported OpenAI model derives its published limit without an override.
theorem known_model_is_derived :
    resolve "openai" "text-embedding-3-small" none = 8191 := by
  -- Evaluate the compiled provider/model table.
  simp [resolve, knownLimit]

-- Promise: an unknown model falls back to the conservative default.
theorem unknown_model_uses_default :
    resolve "other" "other" none = defaultLimit := by
  -- The compiled table has no entry, so `getD` takes the default.
  simp [resolve, knownLimit, defaultLimit]

-- Promise: truncation returns no more bytes than the chosen limit.
theorem truncate_bounded (limit : Nat) (text : List UInt8) :
    (truncate limit text).length ≤ limit := by
  -- `List.take` returns at most the requested number of elements.
  simpa [truncate] using Nat.min_le_left limit text.length

-- Promise: truncation returns a prefix of the original text.
theorem truncate_is_prefix (limit : Nat) (text : List UInt8) :
    ∃ suffix, truncate limit text ++ suffix = text := by
  -- `List.take` and `List.drop` split the list at the same point.
  exact ⟨text.drop limit, List.take_append_drop limit text⟩

-- Promise: an accepted chunk width never exceeds the model's limit.
theorem accepted_chunk_width_respects_limit (configured limit width : Nat)
    (h : checkedChunkWidth configured limit = some width) : width ≤ limit := by
  -- The checked width is the minimum of the configured width and the model limit.
  simp only [checkedChunkWidth] at h
  split at h
  · contradiction
  · simp only [Option.some.injEq] at h
    subst h
    simp only [chunkWidth]
    exact Nat.min_le_right configured limit

-- Promise: an accepted chunk width also never exceeds the configured width.
theorem accepted_chunk_width_respects_configured (configured limit width : Nat)
    (h : checkedChunkWidth configured limit = some width) : width ≤ configured := by
  -- The checked width is the minimum of the configured width and the model limit.
  simp only [checkedChunkWidth] at h
  split at h
  · contradiction
  · simp only [Option.some.injEq] at h
    subst h
    simp only [chunkWidth]
    exact Nat.min_le_left configured limit

-- Promise: a derived width below the schema minimum is refused.
theorem below_minimum_is_refused : checkedChunkWidth 200 10 = none := by
  -- The smaller of 200 and 10 is below the chunk schema's minimum.
  decide

-- Promise: a derived width at the schema minimum is accepted.
theorem minimum_width_is_accepted : checkedChunkWidth 200 64 = some 64 := by
  -- At the boundary the minimum is not refused, so the `some` branch applies.
  decide

end EmbeddingInputLimit
