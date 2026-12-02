/-!
# EmbeddingDefaults: field settings win, then collection, then node

The story, in plain words. A collection or a node may name embedding settings
once, and every embedding field inherits them. A field's own value is stronger
than its collection's value, and the collection's value is stronger than the
node's value. An empty value means "not set here", so the next level answers.

What must never happen: a field setting is replaced by a shared setting, a
collection setting is replaced by the node's, or resolving an already resolved
description changes it again.

Rust anchors: `crates/foundation/schema/src/embedding.rs`
`VectorEmbeddingDefaults::with_missing_from`, `infer_provider`, `default_url`,
and `VectorEmbeddingDescription::with_defaults`; the same guard and inference
for node settings in `crates/database/db/src/search/embedding.rs`
`resolve_embedding_config` and `query_input`.
-/

namespace EmbeddingDefaults

-- One setting at one level: `none` means the level leaves it unset.
abbrev Setting := Option String

-- The three settings shared by embedding fields.
structure Defaults where
  -- The API provider.
  provider : Setting
  -- The embedding model.
  model : Setting
  -- The provider endpoint.
  url : Setting
  deriving DecidableEq, Repr

-- Pick the first level that set a value.
def choose (field collection node : Setting) : Setting :=
  match field with
  | some value => some value
  | none =>
    match collection with
    | some value => some value
    | none => node

-- Resolve one description by the field, collection, then node precedence.
def resolve (field collection node : Defaults) : Defaults :=
  { provider := choose field.provider collection.provider node.provider
    model := choose field.model collection.model node.model
    url := choose field.url collection.url node.url }

-- The providers with defaults this model recognizes.
inductive Provider where
  -- OpenAI's embeddings API.
  | openai
  -- An Ollama server's embeddings API.
  | ollama
  -- Any provider this model does not infer.
  | other
  deriving DecidableEq, Repr

-- The provider name Rust writes into a description.
def Provider.name : Provider → String
  -- OpenAI is named `openai`.
  | .openai => "openai"
  -- Ollama is named `ollama`.
  | .ollama => "ollama"
  -- Any other provider has no inferred name.
  | .other => ""

-- Infer a provider with URL checks first, then model checks, exactly as Rust does.
def inferProvider (urlIsOpenAI urlIsOllama modelIsOpenAI modelIsOllama : Bool) : Option Provider :=
  -- An OpenAI URL is the strongest signal.
  if urlIsOpenAI then some .openai
  -- Otherwise an Ollama URL is considered.
  else if urlIsOllama then some .ollama
  -- Otherwise an OpenAI model is considered.
  else if modelIsOpenAI then some .openai
  -- Otherwise an Ollama model is considered.
  else if modelIsOllama then some .ollama
  -- No recognized signal means no inferred provider.
  else none

-- The endpoint implied by a provider name.
def defaultUrl (provider : Setting) : Setting :=
  match provider with
  -- OpenAI's embeddings endpoint.
  | some "openai" => some "https://api.openai.com/v1"
  -- Ollama's embeddings endpoint.
  | some "ollama" => some "http://localhost:11434/api"
  -- Other provider names have no known endpoint.
  | _ => none

-- Fill an unset provider from one inference result.
def providerAfterInference (configured : Setting) (inferred : Option Provider) : Setting :=
  match configured with
  -- A configured provider is kept.
  | some value => some value
  -- An unset provider takes the inferred name, if any.
  | none => inferred.map Provider.name

-- Fill an unset URL from the effective provider.
def urlAfterInference (configured : Setting) (provider : Setting) : Setting :=
  match configured with
  -- A configured URL is kept.
  | some value => some value
  -- An unset URL asks the provider for its default.
  | none => defaultUrl provider

-- An empty collection and node leave a resolved description unchanged.
def unset : Defaults := { provider := none, model := none, url := none }

-- The checks inference makes on the chosen URL and model, as Rust's
-- `infer_provider` makes them on strings.
structure Signals where
  -- The URL names OpenAI.
  urlIsOpenAI : String → Bool
  -- The URL names Ollama.
  urlIsOllama : String → Bool
  -- The model is an OpenAI model.
  modelIsOpenAI : String → Bool
  -- The model is an Ollama model.
  modelIsOllama : String → Bool

-- The provider the chosen URL and model name, an unset value naming nothing.
def inferred (signals : Signals) (chosen : Defaults) : Option Provider :=
  -- Each signal is read from the chosen value itself, never given separately.
  inferProvider (chosen.url.any signals.urlIsOpenAI) (chosen.url.any signals.urlIsOllama)
    (chosen.model.any signals.modelIsOpenAI) (chosen.model.any signals.modelIsOllama)

-- Whether a collection or the node sets anything at all (`shared_has_config`).
def sharedHasConfig (collection node : Defaults) : Bool :=
  -- Either shared level differs from one that sets nothing.
  collection != unset || node != unset

-- Compose precedence, provider inference, and URL defaults as the Rust
-- resolver does: inference and the URL default run only when a collection or
-- the node sets something, so a field alone keeps Go's missing-setting errors.
def resolveDescription (field collection node : Defaults) (signals : Signals) : Defaults :=
  -- First choose each configured setting by field, collection, then node.
  let chosen := resolve field collection node
  -- With shared settings, fill an unset provider by inference, then the URL.
  if sharedHasConfig collection node then
    let provider := providerAfterInference chosen.provider (inferred signals chosen)
    { provider := provider
      model := chosen.model
      url := urlAfterInference chosen.url provider }
  -- Without them, the field's own choices stand as they are.
  else chosen

-- What a write asks the provider with (`resolve_embedding_config`): the
-- stored field settings with the node's filling the gaps; a provider is
-- inferred only when the node sets something, but a known provider always
-- supplies its endpoint when no URL is set.
def resolveAtRuntime (field node : Defaults) (signals : Signals) : Defaults :=
  -- Choose by the field, then the node.
  let chosen := resolve field unset node
  -- Infer a missing provider only with node settings.
  let provider :=
    if node != unset then providerAfterInference chosen.provider (inferred signals chosen)
    else chosen.provider
  -- The provider's endpoint fills a missing URL either way.
  { provider := provider
    model := chosen.model
    url := urlAfterInference chosen.url provider }

-- A field value is not replaced by a shared value.
theorem field_wins (value : String) (collection node : Setting) :
    choose (some value) collection node = some value := by
  -- The first branch of the first choice is the field's value.
  simp [choose]

-- A collection value fills a field left unset.
theorem collection_fills (value : String) (node : Setting) :
    choose none (some value) node = some value := by
  -- With no field value, the collection branch answers.
  simp [choose]

-- A node value fills a field and collection left unset.
theorem node_fills (value : String) :
    choose none none (some value) = some value := by
  -- With neither a field nor collection value, the node branch answers.
  simp [choose]

-- No level setting a value leaves it unset.
theorem nothing_stays_unset :
    choose none none none = none := by
  -- Every branch is empty.
  simp [choose]

-- Choosing again from an already chosen value keeps that value.
theorem choose_idempotent (field collection node : Setting) :
    choose (choose field collection node) none none =
      choose field collection node := by
  -- Split the field, then the collection; each branch simplifies directly.
  cases field <;> cases collection <;> cases node <;> simp [choose]

-- Resolving an already resolved description against empty shared levels is
-- stable, so storing the effective description cannot drift on a later read.
theorem resolve_idempotent (field collection node : Defaults) :
    resolve (resolve field collection node) unset unset =
      resolve field collection node := by
  -- Each effective setting is already set, so the second pass keeps it.
  simp [resolve, choose_idempotent, unset]

-- A configured provider is never replaced by inference.
theorem configured_provider_wins (value : String) (inferred : Option Provider) :
    providerAfterInference (some value) inferred = some value := by
  -- The configured branch keeps the value.
  simp [providerAfterInference]

-- A configured URL is never replaced by provider defaults.
theorem configured_url_wins (value : String) (provider : Setting) :
    urlAfterInference (some value) provider = some value := by
  -- The configured branch keeps the URL.
  simp [urlAfterInference]

-- An OpenAI provider supplies OpenAI's embeddings endpoint.
theorem openai_provider_supplies_url :
    urlAfterInference none (some "openai") = some "https://api.openai.com/v1" := by
  -- The OpenAI default is selected directly.
  simp [urlAfterInference, defaultUrl]

-- An Ollama provider supplies Ollama's embeddings endpoint.
theorem ollama_provider_supplies_url :
    urlAfterInference none (some "ollama") = some "http://localhost:11434/api" := by
  -- The Ollama default is selected directly.
  simp [urlAfterInference, defaultUrl]

-- An OpenAI URL signal infers `openai` even before model signals are checked.
theorem openai_url_infers_provider (urlIsOllama modelIsOpenAI modelIsOllama : Bool) :
    inferProvider true urlIsOllama modelIsOpenAI modelIsOllama = some .openai := by
  -- The first branch of inference answers.
  simp [inferProvider]

-- An Ollama URL signal infers `ollama` when no OpenAI URL signal exists.
theorem ollama_url_infers_provider (modelIsOpenAI modelIsOllama : Bool) :
    inferProvider false true modelIsOpenAI modelIsOllama = some .ollama := by
  -- The second branch answers after the OpenAI URL check is false.
  simp [inferProvider]

-- An OpenAI model signal infers `openai` when no URL signal exists.
theorem openai_model_infers_provider (modelIsOllama : Bool) :
    inferProvider false false true modelIsOllama = some .openai := by
  -- The model check is reached after both URL checks are false.
  simp [inferProvider]

-- A shared Ollama model infers `ollama` when no stronger signal exists.
theorem ollama_model_infers_provider :
    inferProvider false false false true = some .ollama := by
  -- The final recognized-model branch answers.
  simp [inferProvider]

-- A field provider survives the composed resolver whatever the signals say.
theorem description_field_provider_wins (value : String) (collection node : Defaults)
    (signals : Signals) :
    (resolveDescription
      { provider := some value, model := none, url := none }
      collection node signals).provider = some value := by
  -- The chosen field provider is set, so neither branch replaces it.
  unfold resolveDescription
  split <;> simp [resolve, choose, providerAfterInference]

-- A field URL survives the composed resolver even though a provider supplies a default.
theorem description_field_url_wins (value : String) (collection node : Defaults)
    (signals : Signals) :
    (resolveDescription
      { provider := none, model := none, url := some value }
      collection node signals).url = some value := by
  -- The chosen field URL is set, so neither branch replaces it.
  unfold resolveDescription
  split <;> simp [resolve, choose, urlAfterInference]

-- With no collection or node setting, nothing is inferred: the field's own
-- settings are the whole answer (Rust's `shared_has_config` guard).
theorem no_shared_defaults_no_inference (field : Defaults) (signals : Signals) :
    resolveDescription field unset unset signals = field := by
  -- The guard is false, and choosing with empty shared levels keeps the field.
  cases field with
  | mk provider model url =>
    cases provider <;> cases model <;> cases url <;>
      simp [resolveDescription, sharedHasConfig, resolve, choose, unset]

-- A collection's Ollama model, with nothing stronger, infers `ollama` and its URL.
theorem description_inferred_ollama_model_supplies_url (signals : Signals)
    (ollama : signals.modelIsOllama "nomic-embed-text" = true)
    (notOpenAI : signals.modelIsOpenAI "nomic-embed-text" = false) :
    (resolveDescription unset { provider := none, model := some "nomic-embed-text", url := none }
      unset signals).url = some "http://localhost:11434/api" := by
  -- The collection sets a model, so inference runs and reads it as Ollama's.
  simp [resolveDescription, sharedHasConfig, resolve, choose, inferred, inferProvider,
    providerAfterInference, urlAfterInference, defaultUrl, Provider.name, unset, ollama,
    notOpenAI]

-- A field naming `openai` with no URL and no node settings asks OpenAI's
-- endpoint at write time.
theorem runtime_named_provider_supplies_url (model : Setting) (signals : Signals) :
    (resolveAtRuntime { provider := some "openai", model := model, url := none }
      unset signals).url = some "https://api.openai.com/v1" := by
  -- No node settings, so the named provider stands and its endpoint fills the URL.
  cases model <;> simp [resolveAtRuntime, resolve, choose, urlAfterInference, defaultUrl, unset]

-- With no node settings, a field naming no provider gets none inferred at
-- write time either.
theorem runtime_no_node_no_inference (field : Defaults) (signals : Signals)
    (unnamed : field.provider = none) :
    (resolveAtRuntime field unset signals).provider = none := by
  -- The guard is false and the field names no provider.
  cases field with
  | mk provider model url =>
    simp only at unnamed
    subst unnamed
    simp [resolveAtRuntime, resolve, choose, unset]

end EmbeddingDefaults
