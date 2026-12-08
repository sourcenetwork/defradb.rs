/-!
# EmbeddingInputLimit: a text goes whole, and is cut only when it is refused

The story, in plain words. An embedding model accepts only a bounded amount of
text, but the database cannot count a provider's tokens. So it sends every
text whole. If a field states `maxTokens`, the text is first cut to that many
characters, the same unit `@chunk` widths count, so a chunk within its width
is never cut. Only when the provider refuses a text as too long is the text
cut, to the model's limit in bytes (a tokenizer never makes more tokens than
bytes), and sent again; a second refusal halves that cut, and a third refusal
is the answer. A refused request of several texts does not say which one was
too long, so each of its texts is sent again on its own first, and so is a
retry of several cut texts that is refused again. When no limit is known for
the model, the limit the refusal itself names (OpenAI's "maximum context
length is 8192 tokens") is the cut; with neither, nothing is cut and the
refusal is the answer.

The model below is deliberately small: strings stand for provider and model
names, a natural number is a token, byte or character limit, and text is a list
of characters, each taking some number of bytes. A provider is a predicate on
the text it is sent: it accepts or refuses.

The promises: a known limit comes from the override, else the provider, else
the published table, else the refusal's own words, and an unknown model whose
refusal names nothing has none; a text that fits goes
whole; a model with no known limit is never cut; a refused text is sent at
most three times in all; a cut keeps whole characters from the start, never
more bytes than its limit; an explicit `maxTokens` bounds the characters sent;
and a chunk width capped by `maxTokens` never needs a cut.

Rust anchors:
  crates/building-blocks/inputs/src/embeddings/fit.rs call_embeddings_fitting,
  send_each, limit_in_refusal, named_refusal_limit, allowed_retry_bytes,
  cut_to_chars, MAX_TRUNCATED_RETRIES;
  crates/building-blocks/inputs/src/embeddings/limit.rs
  known_embedding_input_tokens, truncate_embedding_input;
  crates/database/db/src/remote_inputs/embeddings.rs Embeddings::fetch,
  ProbedLimit;
  crates/engine/query/src/sdl_parse/chunk.rs synthesize_chunk_types.
-/

namespace EmbeddingInputLimit

-- The smallest chunk the schema accepts, in characters.
def minChunkWidth : Nat := 64

-- The name an Ollama model is matched by: the part before its `:tag`, so
-- `nomic-embed-text:latest` is `nomic-embed-text`. Other providers' names
-- are matched whole.
def baseName (provider model : String) : String :=
  -- Only Ollama names carry a tag.
  if provider = "ollama" then model.takeWhile (· ≠ ':') else model

-- The model limits compiled into the resolver for supported models, looked
-- up by the model's base name.
def knownLimit (provider name : String) : Option Nat :=
  -- Match on the name before any Ollama tag.
  let model := baseName provider name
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

-- The limit a refused text is cut to: a positive override, else what the
-- provider reports, else the published table, else the limit the refusal
-- names (`named`), else none at all.
def refusalLimit (provider model : String) (override reported named : Option Nat) :
    Option Nat :=
  -- Look at the explicit override first.
  match override with
  -- A non-zero override is the answer.
  | some n => if n > 0 then some n else (reported.or (knownLimit provider model)).or named
  -- Without an override, the provider's word, then the table, then the refusal's.
  | none => (reported.or (knownLimit provider model)).or named

-- The bytes a list of characters takes, each character `size` bytes.
def bytes {α : Type} (size : α → Nat) : List α → Nat
  -- No characters take no bytes.
  | [] => 0
  -- A character's bytes plus the rest's.
  | c :: cs => size c + bytes size cs

-- Send the longest run of whole characters, from the start, whose bytes fit
-- in `limit`: a character that would cross the limit, and all after it, stay
-- behind, so a multibyte character is never split.
def truncate {α : Type} (size : α → Nat) (limit : Nat) : List α → List α
  -- Nothing left to send.
  | [] => []
  -- Keep the next character if it fits, with the budget it leaves.
  | c :: cs => if size c ≤ limit then c :: truncate size (limit - size c) cs else []

-- The first `n` characters of a text: the cut an explicit `maxTokens` makes.
def cutChars {α : Type} (n : Nat) (text : List α) : List α :=
  -- Characters are whole elements, so taking n keeps n of them.
  text.take n

-- How many times a refused text is cut and sent again.
def maxRetries : Nat := 2

-- The bytes a retry cuts to: the limit halved once per earlier retry, but
-- never below one byte, so a retry cannot send an empty text.
def retryLimit (limit retry : Nat) : Nat :=
  -- Keep at least one byte even when halving a limit of one.
  max (limit / 2 ^ retry) 1

-- One send and its retries. `accepts` is the provider's answer to a text, and
-- the first argument is the number of retries left. The text is sent; if it
-- is refused, a limit is known and a retry remains, it is cut to the limit
-- halved once per earlier retry and sent again. The result is the text the
-- provider accepted, or none, with the number of sends made.
def send {α : Type} (size : α → Nat) (accepts : List α → Bool) (limit : Option Nat) :
    Nat → List α → Option (List α) × Nat
  -- No retry left: the provider's answer to this text is the answer.
  | 0, text => (if accepts text then some text else none, 1)
  -- A retry left: send, and on a refusal cut and send again.
  | k + 1, text =>
    if accepts text then (some text, 1)
    else match limit with
      -- No limit to cut to: the refusal is the answer.
      | none => (none, 1)
      -- Cut to the limit, halved once per retry already made, and send again.
      | some l =>
        let again := send size accepts limit k (truncate size (retryLimit l (maxRetries - (k + 1))) text)
        (again.1, again.2 + 1)

-- The whole procedure: an explicit `maxTokens` cuts characters first, then the
-- text is sent with up to `maxRetries` retries.
def embed {α : Type} (size : α → Nat) (accepts : List α → Bool) (override : Option Nat)
    (limit : Option Nat) (text : List α) : Option (List α) × Nat :=
  -- The user's bound, in characters, before anything is sent.
  let first := match override with
    | some n => cutChars n text
    | none => text
  send size accepts limit maxRetries first

-- A request of several texts that the provider refuses as too long does not
-- say which text was: each text is sent again on its own, with its retries.
-- The result for one text is its own answer, with the batch send counted.
def embedAfterBatchRefusal {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (limit : Option Nat) (text : List α) : Option (List α) × Nat :=
  -- The text alone, as `send` sends it, after the one refused batch.
  let alone := send size accepts limit maxRetries text
  (alone.1, alone.2 + 1)

-- A chunk is no wider than its configured width or the field's `maxTokens`.
def chunkWidth (configured : Nat) (override : Option Nat) : Nat :=
  -- Without an override the configured width stands.
  match override with
  | some n => min configured n
  | none => configured

-- A chunk width is accepted only when it still meets the schema minimum.
def checkedChunkWidth (configured : Nat) (override : Option Nat) : Option Nat :=
  -- Derive the effective width first.
  let width := chunkWidth configured override
  -- Refuse widths the chunk schema would not accept.
  if width < minChunkWidth then none else some width

-- Promise: a positive explicit override is the limit a refused text is cut to.
theorem override_takes_precedence {provider model : String} {n : Nat} (reported named : Option Nat)
    (hn : 0 < n) : refusalLimit provider model (some n) reported named = some n := by
  -- Open the resolver and use the positive override branch.
  simp [refusalLimit, hn]

-- Promise: without an override, a limit the provider reports wins over the table.
theorem reported_limit_comes_next {provider model : String} {n : Nat} (named : Option Nat) :
    refusalLimit provider model none (some n) named = some n := by
  -- `Option.or` keeps the reported value.
  simp [refusalLimit]

-- Promise: a supported OpenAI model derives its published limit.
theorem known_model_is_derived :
    refusalLimit "openai" "text-embedding-3-small" none none none = some 8191 := by
  -- Evaluate the compiled provider/model table.
  simp [refusalLimit, knownLimit, baseName]

-- Promise: an Ollama name whose part before the tag is a known model takes
-- that model's limit (`nomic-embed-text:latest` cuts to `nomic-embed-text`;
-- string cutting is stated as the hypothesis, the kernel does not run it).
theorem tagged_ollama_model_is_derived (name : String)
    (cut : name.takeWhile (· ≠ ':') = "nomic-embed-text") :
    refusalLimit "ollama" name none none none = some 8192 := by
  -- The base name is the known model, so the table answers.
  have base : baseName "ollama" name = "nomic-embed-text" := by
    simp only [baseName, if_pos rfl]
    exact cut
  simp only [refusalLimit, knownLimit, base]
  decide

-- Promise: an unknown model that reports nothing, refused with no limit
-- named, has no limit at all.
theorem unknown_model_has_no_limit :
    refusalLimit "other" "other" none none none = none := by
  -- The compiled table has no entry and nothing was reported or named.
  simp [refusalLimit, knownLimit, baseName]

-- Promise: an unknown model that reports nothing is cut to the limit its
-- refusal names.
theorem unknown_model_takes_the_named_limit (n : Nat) :
    refusalLimit "other" "other" none none (some n) = some n := by
  -- The table and the provider are silent, so the refusal's limit stands.
  simp [refusalLimit, knownLimit, baseName]

-- Promise: a text the provider accepts is sent once, whole.
theorem fitting_text_is_sent_whole {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (limit : Option Nat) (fuel : Nat) (text : List α) (h : accepts text = true) :
    send size accepts limit fuel text = (some text, 1) := by
  -- Both branches answer at once.
  cases fuel <;> simp [send, h]

-- Promise: with no limit known, the only text ever sent is the text itself,
-- and a refusal is the answer.
theorem no_limit_is_never_cut {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (fuel : Nat) (text : List α) :
    send size accepts none fuel text = (if accepts text then some text else none, 1) := by
  -- Either the provider accepts it, or there is nothing to cut to.
  cases fuel <;> by_cases h : accepts text <;> simp [send, h]

-- Promise: a text is sent at most once plus once per retry.
theorem sends_are_bounded {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (bound : Option Nat) (fuel : Nat) :
    ∀ (text : List α), (send size accepts bound fuel text).2 ≤ fuel + 1 := by
  -- By the number of retries left.
  induction fuel with
  -- No retries: one send.
  | zero => intro text; simp [send]
  -- One more retry adds at most one send.
  | succ k ih =>
    intro text
    by_cases h : accepts text
    · simp [send, h]
    · cases bound with
      | none => simp [send, h]
      | some l =>
        have step := ih (truncate size (retryLimit l (maxRetries - (k + 1))) text)
        simp only [send, h]
        simp only [Bool.false_eq_true, if_false]
        omega

-- Promise: the whole procedure sends a text at most three times.
theorem embed_sends_at_most_three {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (override bound : Option Nat) (text : List α) :
    (embed size accepts override bound text).2 ≤ 3 := by
  -- Two retries after the first send.
  unfold embed
  exact sends_are_bounded size accepts bound maxRetries _

-- Promise: a text the provider takes, sent in a batch it refused because of
-- another text, is embedded whole: the batch send and its own.
theorem fitting_text_in_refused_batch_is_sent_whole {α : Type} (size : α → Nat)
    (accepts : List α → Bool) (limit : Option Nat) (text : List α) (h : accepts text = true) :
    embedAfterBatchRefusal size accepts limit text = (some text, 2) := by
  -- Sent alone it is accepted at once.
  simp [embedAfterBatchRefusal, fitting_text_is_sent_whole size accepts limit maxRetries text h]

-- Promise: a text first sent in a refused batch is sent at most four times.
theorem refused_batch_sends_at_most_four {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (limit : Option Nat) (text : List α) :
    (embedAfterBatchRefusal size accepts limit text).2 ≤ 4 := by
  -- The batch send, then at most three sends alone.
  have alone := sends_are_bounded size accepts limit maxRetries text
  simp only [embedAfterBatchRefusal, maxRetries] at alone ⊢
  omega

-- Promise: an explicit `maxTokens` bounds the characters of the first send.
theorem override_bounds_characters {α : Type} (n : Nat) (text : List α) :
    (cutChars n text).length ≤ n := by
  -- Taking n elements yields at most n.
  simp only [cutChars, List.length_take]
  exact Nat.min_le_left _ _

-- Promise: one refusal, then a cut that the provider accepts, succeeds with
-- the cut text: the provider sees the text whole first, then the cut.
theorem one_refusal_then_cut {α : Type} (size : α → Nat) (accepts : List α → Bool)
    (l : Nat) (text : List α) (refused : accepts text = false)
    (fits : accepts (truncate size (retryLimit l 0) text) = true) :
    send size accepts (some l) maxRetries text =
      (some (truncate size (retryLimit l 0) text), 2) := by
  -- The first retry divides by 2 ^ 0 = 1, so it cuts to the limit itself,
  -- clamped to one byte.
  have fits' : accepts (truncate size (max l 1) text) = true := by
    simpa [retryLimit] using fits
  simp [send, refused, maxRetries, retryLimit, fits']

-- Promise: every retry cut keeps at least one byte.
theorem retry_limit_is_positive (limit retry : Nat) : 0 < retryLimit limit retry := by
  -- The clamp's lower bound is one.
  simp [retryLimit]
  omega

-- Promise: truncation returns no more bytes than the chosen limit.
theorem truncate_bounded {α : Type} (size : α → Nat) :
    ∀ (limit : Nat) (text : List α), bytes size (truncate size limit text) ≤ limit
  -- Nothing sent takes no bytes.
  | limit, [] => by simp [truncate, bytes]
  -- A kept character spends its bytes; the rest fit in what is left.
  | limit, c :: cs => by
    unfold truncate
    split
    · have rest := truncate_bounded size (limit - size c) cs
      simp only [bytes]
      omega
    · simp [bytes]

-- Promise: truncation returns a prefix of the original text, in whole characters.
theorem truncate_is_prefix {α : Type} (size : α → Nat) :
    ∀ (limit : Nat) (text : List α), ∃ suffix, truncate size limit text ++ suffix = text
  -- The empty text is its own prefix.
  | limit, [] => ⟨[], by simp [truncate]⟩
  -- Either the character is kept and the rest is a prefix, or nothing is kept.
  | limit, c :: cs => by
    unfold truncate
    split
    · obtain ⟨suffix, h⟩ := truncate_is_prefix size (limit - size c) cs
      exact ⟨suffix, by simp [h]⟩
    · exact ⟨c :: cs, by simp⟩

-- Promise: a text that fits is sent whole.
theorem fitting_text_is_whole {α : Type} (size : α → Nat) :
    ∀ (limit : Nat) (text : List α), bytes size text ≤ limit → truncate size limit text = text
  -- The empty text is sent as it is.
  | limit, [], _ => by simp [truncate]
  -- Each character fits in what the ones before it left.
  | limit, c :: cs, h => by
    simp only [bytes] at h
    unfold truncate
    rw [if_pos (by omega)]
    rw [fitting_text_is_whole size (limit - size c) cs (by omega)]

-- Promise: an accepted chunk width never exceeds the field's `maxTokens`.
theorem accepted_chunk_width_respects_override (configured n width : Nat)
    (h : checkedChunkWidth configured (some n) = some width) : width ≤ n := by
  -- The checked width is the minimum of the configured width and the override.
  simp only [checkedChunkWidth, chunkWidth] at h
  split at h
  · contradiction
  · simp only [Option.some.injEq] at h
    subst h
    exact Nat.min_le_right configured n

-- Promise: without `maxTokens` the configured width stands: no model limit
-- narrows a chunk.
theorem no_override_keeps_the_width (configured : Nat) :
    chunkWidth configured none = configured := by
  -- The none branch returns the configured width.
  rfl

-- Promise: a chunk no wider than `maxTokens` characters is sent whole: the
-- character cut keeps it as it is.
theorem a_chunk_within_its_width_is_not_cut {α : Type} (n : Nat) (chunk : List α)
    (h : chunk.length ≤ n) : cutChars n chunk = chunk := by
  -- Taking at least as many elements as there are keeps them all.
  simp [cutChars, List.take_of_length_le h]

-- Promise: a derived width below the schema minimum is refused.
theorem below_minimum_is_refused : checkedChunkWidth 200 (some 10) = none := by
  -- The smaller of 200 and 10 is below the chunk schema's minimum.
  decide

-- Promise: a derived width at the schema minimum is accepted.
theorem minimum_width_is_accepted : checkedChunkWidth 200 (some 64) = some 64 := by
  -- At the boundary the minimum is not refused, so the `some` branch applies.
  decide

end EmbeddingInputLimit
