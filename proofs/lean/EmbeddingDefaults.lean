/-!
# EmbeddingDefaults: one bundle per level, the field's, else the collection's, else the node's

The story, in plain words. A collection or a node may name embedding settings
once, and every embedding field inherits them. The settings are a bundle: a
provider, a model and a URL that belong together. A field takes the bundle of
the nearest level that names any setting: its own, else its collection's,
else the node's. A model or provider never comes from another level, so a
collection naming an OpenAI model is never sent to the node's Ollama endpoint.

In the chosen level, a missing provider is the one that level's own model or
URL names (except on the field, which keeps Go's missing-provider error), and
a missing URL is the endpoint of the nearest level below that names one when
that level names no other provider (the node's endpoint for the same
provider), else the provider's default endpoint. A setting still missing is
reported, the URL first, then the model, then the provider.

Nothing inherited is stored. A collection keeps only what its SDL states: each
field's own settings and the collection's own defaults. The settings a write
uses are resolved when it runs, so the same SDL is the same stored collection
on every node, and a node whose defaults change embeds with the new ones. A
collection's defaults are never patched (the patch is refused).

A dense query over a vector field embeds its text with the bundle the field
resolves to, so the query and the stored vectors come from one provider and
model; a query naming another provider or model is refused.

Two rules keep a stored embedding meaning the same on every node. A chunk
embedding switch never clears a provider, model or URL the old embedding
names, since a cleared URL, or a field cleared of every setting, would be
filled from each node's own defaults. And a patch's embedding checks drop,
per version, only the messages that version already carried when the patch
leaves its settings alone, once each.

What must never happen: a level's model or provider is mixed with another
level's, a node's defaults change what is stored, a query vector comes from
another provider or model than its field's, a switched chunk embedding
resolves differently on two nodes, or a patch hides a message it introduced.

Rust anchors:
- `crates/foundation/schema/src/embedding.rs` `resolve_settings`,
  `EmbeddingSettings`, `infer_provider`, `default_url`,
  `VectorEmbeddingDescription::with_defaults` and `with_resolved_embeddings`
  (the settings validation checks);
- `crates/database/db/src/search/embedding.rs` `resolve_embedding_config_checked`
  (the same resolution at write time) and `field_query_input` (a query over a
  vector field);
- `crates/database/db/src/search/config.rs` `EmbeddingClientConfig::with_collection_defaults`
  and `crates/database/db/src/database/mod.rs` `DbOptions::embedding_config_for`
  (the write-time configuration);
- `crates/engine/query/src/sdl_parse/builder.rs` (storing only explicit values);
- `crates/foundation/schema/src/definition_validation/chunk_validators.rs`
  `chunk_embedding_switch_compatible` (the switch rule);
- `crates/foundation/schema/src/definition_validation/mod.rs`
  `validate_patch_changes` (the carried messages).
-/

namespace EmbeddingDefaults

-- One setting at one level: `none` means the level leaves it unset. Rust
-- holds an unset setting as the empty string, so a Rust value maps here
-- through `Setting.ofRust`: `""` is `none` and any other string is `some` it.
-- The laws below speak of Rust through that mapping, so `some ""` stands for
-- no Rust value (`ofRust_never_some_empty`).
abbrev Setting := Option String

-- The setting a Rust value is: its empty string leaves the level unset.
def Setting.ofRust (value : String) : Setting :=
  if value = "" then none else some value

-- No Rust value maps to `some ""`.
theorem ofRust_never_some_empty (value : String) : Setting.ofRust value ≠ some "" := by
  -- The empty string maps to `none`; any other string to itself.
  unfold Setting.ofRust
  split <;> simp_all

-- The three settings of one level (`EmbeddingSettings`).
structure Defaults where
  -- The API provider.
  provider : Setting
  -- The embedding model.
  model : Setting
  -- The provider endpoint.
  url : Setting
  deriving DecidableEq, Repr

-- The defaults a Rust `VectorEmbeddingDefaults` or description's three
-- settings are, each through `Setting.ofRust`.
def Defaults.ofRust (provider model url : String) : Defaults :=
  { provider := Setting.ofRust provider
    model := Setting.ofRust model
    url := Setting.ofRust url }

-- A level that names nothing.
def unset : Defaults := { provider := none, model := none, url := none }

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

-- The endpoint implied by a provider name (`default_url`).
def defaultUrl (provider : Setting) : Setting :=
  match provider with
  -- OpenAI's embeddings endpoint.
  | some "openai" => some "https://api.openai.com/v1"
  -- Ollama's embeddings endpoint.
  | some "ollama" => some "http://localhost:11434/api"
  -- Other provider names have no known endpoint.
  | _ => none

-- The checks inference makes on a URL and model, as Rust's `infer_provider`
-- makes them on strings.
structure Signals where
  -- The URL names OpenAI.
  urlIsOpenAI : String → Bool
  -- The URL names Ollama.
  urlIsOllama : String → Bool
  -- The model is an OpenAI model.
  modelIsOpenAI : String → Bool
  -- The model is an Ollama model.
  modelIsOllama : String → Bool

-- The provider a level's own URL and model name, an unset value naming nothing.
def inferred (signals : Signals) (level : Defaults) : Option Provider :=
  -- Each signal is read from the level's own value, never from another level.
  inferProvider (level.url.any signals.urlIsOpenAI) (level.url.any signals.urlIsOllama)
    (level.model.any signals.modelIsOpenAI) (level.model.any signals.modelIsOllama)

-- Whether a level names any setting (`EmbeddingSettings::names_any`).
def namesAny (level : Defaults) : Bool :=
  level.provider.isSome || level.model.isSome || level.url.isSome

-- The provider a level names, else the one its own model or URL infers
-- (`EmbeddingSettings::provider_named`).
def providerNamed (signals : Signals) (level : Defaults) : Setting :=
  match level.provider with
  -- A named provider answers.
  | some value => some value
  -- Else the level's own signals.
  | none => (inferred signals level).map Provider.name

-- A chosen level's missing URL: the URL of the nearest level below that names
-- one and serves the same provider or none, skipping the levels that name
-- another provider; else, when no level below serves it, the provider's
-- default endpoint.
def lowerUrl (signals : Signals) (provider : Setting) : List Defaults → Setting
  -- No level below names a URL: the provider's endpoint.
  | [] => defaultUrl provider
  | lower :: rest =>
    match lower.url with
    -- This level names no URL: look further down.
    | none => lowerUrl signals provider rest
    -- This level's URL serves the same provider, or one nothing identifies.
    | some value =>
      if providerNamed signals lower == none || providerNamed signals lower == provider then
        some value
      -- Another provider's endpoint hides nothing: look further down.
      else lowerUrl signals provider rest

-- The chosen level completed: its provider (inferred from its own model or
-- URL unless it is the field), its model, and its URL else a lower one.
def complete (signals : Signals) (infers : Bool) (level : Defaults) (lower : List Defaults) :
    Defaults :=
  let provider := if infers then providerNamed signals level else level.provider
  { provider := provider
    model := level.model
    url := match level.url with
      | some value => some value
      | none => lowerUrl signals provider lower }

-- What a field embeds with (`schema::resolve_settings`): the nearest level
-- naming any setting, as one bundle.
def resolveBundle (field collection node : Defaults) (signals : Signals) : Defaults :=
  if namesAny field then complete signals false field [collection, node]
  else if namesAny collection then complete signals true collection [node]
  else if namesAny node then complete signals true node []
  else unset

-- What validation checks (`VectorEmbeddingDescription::with_defaults`).
def resolveDescription (field collection node : Defaults) (signals : Signals) : Defaults :=
  resolveBundle field collection node signals

-- What a write sends (`resolve_embedding_config_checked`).
def resolveAtWrite (field collection node : Defaults) (signals : Signals) : Defaults :=
  resolveBundle field collection node signals

-- A write to a collection that names no defaults.
def resolveAtRuntime (field node : Defaults) (signals : Signals) : Defaults :=
  -- The collection level is empty.
  resolveAtWrite field unset node signals

-- Promise: what validation checks is what a write sends: both call
-- `resolve_settings` on the same levels.
theorem write_and_validation_agree (field collection node : Defaults) (signals : Signals) :
    resolveAtWrite field collection node signals =
      resolveDescription field collection node signals := by
  -- Both are the one bundle resolver.
  rfl

/-! ## One bundle per level -/

-- Promise: a field naming any setting is taken whole: its own provider and
-- model stand, whatever the collection and the node name.
theorem a_field_naming_a_setting_is_taken_whole (field collection node : Defaults)
    (signals : Signals) (names : namesAny field = true) :
    (resolveAtWrite field collection node signals).provider = field.provider ∧
      (resolveAtWrite field collection node signals).model = field.model := by
  -- The field is the chosen level, and it infers nothing.
  simp [resolveAtWrite, resolveBundle, names, complete]

-- Promise: a URL the field names stands.
theorem a_fields_url_stands (field collection node : Defaults) (signals : Signals)
    (value : String) (named : field.url = some value) :
    (resolveAtWrite field collection node signals).url = some value := by
  -- Naming a URL is naming a setting, and a named URL is kept.
  have names : namesAny field = true := by simp [namesAny, named]
  simp [resolveAtWrite, resolveBundle, names, complete, named]

-- Promise: a field naming nothing takes its collection's bundle whole when
-- the collection names any setting: the collection's model, and the provider
-- the collection names or its own model or URL infers.
theorem a_collections_bundle_is_taken_whole (field collection node : Defaults)
    (signals : Signals) (silent : namesAny field = false) (names : namesAny collection = true) :
    (resolveAtWrite field collection node signals).provider = providerNamed signals collection ∧
      (resolveAtWrite field collection node signals).model = collection.model := by
  -- The collection is the chosen level.
  simp [resolveAtWrite, resolveBundle, silent, names, complete]

-- Promise: the node's bundle answers only when neither the field nor the
-- collection names a setting.
theorem the_nodes_bundle_answers_last (field collection node : Defaults) (signals : Signals)
    (silentField : namesAny field = false) (silentCollection : namesAny collection = false) :
    (resolveAtWrite field collection node signals).model = node.model := by
  -- Split on whether the node names anything; either way its model answers.
  by_cases names : namesAny node = true
  · simp [resolveAtWrite, resolveBundle, silentField, silentCollection, names, complete]
  · have none : node.model = none := by
      cases node with
      | mk provider model url => cases model <;> simp_all [namesAny]
    simp [resolveAtWrite, resolveBundle, silentField, silentCollection, names, unset, none]

-- Promise: no level naming a setting resolves nothing.
theorem nothing_named_resolves_nothing (signals : Signals) :
    resolveAtWrite unset unset unset signals = unset := by
  -- No level is chosen.
  simp [resolveAtWrite, resolveBundle, namesAny, unset]

-- A collection whose own model or URL names a provider, with no provider of
-- its own, resolves to that provider for a field naming nothing, whatever the
-- node names.
theorem a_collections_signals_name_the_provider_before_the_nodes (collection node : Defaults)
    (signals : Signals) (provider : Provider) (unnamed : collection.provider = none)
    (names : inferred signals collection = some provider) :
    (resolveAtWrite unset collection node signals).provider = some provider.name := by
  -- The collection names a model or URL, since one of them infers.
  have chosen : namesAny collection = true := by
    cases collection with
    | mk cprovider cmodel curl =>
      cases cmodel <;> cases curl <;>
        simp_all [namesAny, inferred, inferProvider]
  have silent : namesAny unset = false := rfl
  simp [resolveAtWrite, resolveBundle, silent, chosen, complete, providerNamed, unnamed, names]

-- Promise: a field's own model infers nothing, so a field naming a model and
-- no provider resolves to no provider (Go's missing-provider error) whatever
-- the collection and the node name.
theorem a_fields_own_model_is_not_read (field collection node : Defaults) (signals : Signals)
    (value : String) (unnamed : field.provider = none) (model : field.model = some value) :
    (resolveAtWrite field collection node signals).provider = none := by
  -- The field names a setting, so it is the chosen level, and it infers nothing.
  have names : namesAny field = true := by simp [namesAny, model]
  simp [resolveAtWrite, resolveBundle, names, complete, unnamed]

-- Rust's own case: a field whose settings are all empty strings names
-- nothing, so it takes the collection's bundle, here an Ollama model with
-- its endpoint.
theorem an_empty_field_takes_the_collections_bundle (signals : Signals)
    (ollama : signals.modelIsOllama "nomic-embed-text" = true)
    (notOpenAI : signals.modelIsOpenAI "nomic-embed-text" = false) :
    resolveDescription (Defaults.ofRust "" "" "")
      { provider := none, model := some "nomic-embed-text", url := none } unset signals
      = { provider := some "ollama", model := some "nomic-embed-text",
          url := some "http://localhost:11434/api" } := by
  -- The empty field maps to `unset`; the collection's model then infers Ollama.
  simp [Defaults.ofRust, Setting.ofRust, resolveDescription, resolveBundle, namesAny, complete,
    providerNamed, inferred, inferProvider, lowerUrl, defaultUrl, Provider.name, unset, ollama,
    notOpenAI]

-- A field naming `openai` with no URL and no node settings asks OpenAI's
-- endpoint, as Go does.
theorem runtime_named_provider_supplies_url (model : Setting) (signals : Signals) :
    (resolveAtRuntime { provider := some "openai", model := model, url := none }
      unset signals).url = some "https://api.openai.com/v1" := by
  -- The field is chosen, and no level below names a URL.
  simp [resolveAtRuntime, resolveAtWrite, resolveBundle, namesAny, complete, lowerUrl,
    defaultUrl, unset]

-- With no node settings, a field naming no provider gets none inferred at
-- write time either.
theorem runtime_no_node_no_inference (field : Defaults) (signals : Signals)
    (unnamed : field.provider = none) :
    (resolveAtRuntime field unset signals).provider = none := by
  -- Either the field is chosen and infers nothing, or no level is chosen.
  by_cases names : namesAny field = true
  · simp [resolveAtRuntime, resolveAtWrite, resolveBundle, names, complete, unnamed]
  · have silent : namesAny field = false := by simpa using names
    have none : namesAny unset = false := rfl
    unfold resolveAtRuntime resolveAtWrite resolveBundle
    rw [if_neg (by simp [silent]), if_neg (by decide), if_neg (by decide)]
    rfl

-- What a collection stores for a field: its own settings, whatever the
-- collection's and the node's defaults are.
def storedDescription (field _collection _node : Defaults) : Defaults :=
  -- The defaults are not read: only what the SDL states is kept.
  field

-- Promise: the stored description is the same whatever the defaults, so the
-- same SDL is the same collection version on every node.
theorem stored_ignores_defaults (field c₁ n₁ c₂ n₂ : Defaults) :
    storedDescription field c₁ n₁ = storedDescription field c₂ n₂ := by
  -- Both sides are the field itself.
  rfl

-- Promise: a node whose default model changes embeds every field that, with
-- its collection, names nothing, with the new model.
theorem new_node_model_reaches_unset_fields (value : String)
    (field collection node : Defaults) (signals : Signals)
    (silentField : namesAny field = false) (silentCollection : namesAny collection = false) :
    (resolveAtWrite field collection { node with model := some value } signals).model
      = some value := by
  -- Neither the field nor the collection is chosen, so the node is.
  have names : namesAny { node with model := some value } = true := by simp [namesAny]
  simp [resolveAtWrite, resolveBundle, silentField, silentCollection, names, complete]

-- Promise: a field that names its model keeps it whatever the collection's
-- and the node's defaults become.
theorem field_model_survives_default_changes (value : String)
    (field collection node : Defaults) (signals : Signals) (named : field.model = some value) :
    (resolveAtWrite field collection node signals).model = some value := by
  -- The field is chosen.
  have names : namesAny field = true := by simp [namesAny, named]
  simp [resolveAtWrite, resolveBundle, names, complete, named]

/-! ## The reported cases -/

-- Signals that read OpenAI's and Ollama's names as Rust does in these cases.
def caseSignals : Signals :=
  { urlIsOpenAI := fun url => url == "https://api.openai.com/v1"
    urlIsOllama := fun url => url == "http://localhost:11434"
    modelIsOpenAI := fun model => model == "text-embedding-3-small"
    modelIsOllama := fun model => model == "nomic-embed-text" }

-- A node configured for Ollama in every setting.
def ollamaNode : Defaults :=
  { provider := some "ollama", model := some "nomic-embed-text",
    url := some "http://localhost:11434" }

-- A collection naming only OpenAI's model.
def openaiModelCollection : Defaults :=
  { provider := none, model := some "text-embedding-3-small", url := none }

-- Promise: the collection's bundle is taken whole: OpenAI, its model, and
-- OpenAI's endpoint, never the node's Ollama endpoint.
theorem a_collections_openai_model_gets_openais_endpoint :
    resolveAtWrite unset openaiModelCollection ollamaNode caseSignals =
      { provider := some "openai", model := some "text-embedding-3-small",
        url := some "https://api.openai.com/v1" } := by
  -- The collection is chosen; the node's URL names Ollama, another provider.
  simp [resolveAtWrite, resolveBundle, namesAny, unset, openaiModelCollection, ollamaNode,
    caseSignals, complete, providerNamed, inferred, inferProvider, lowerUrl, defaultUrl,
    Provider.name]

-- A collection naming OpenAI's model and endpoint, on a node naming only Ollama.
def openaiCollection : Defaults :=
  { provider := none, model := some "text-embedding-3-small",
    url := some "https://api.openai.com/v1" }

-- A node naming only Ollama as its provider.
def ollamaProviderNode : Defaults := { provider := some "ollama", model := none, url := none }

-- Promise: the first reported case is sent as OpenAI's request, to OpenAI.
theorem the_collections_openai_endpoint_gets_openai :
    resolveAtWrite unset openaiCollection ollamaProviderNode caseSignals =
      { provider := some "openai", model := some "text-embedding-3-small",
        url := some "https://api.openai.com/v1" } := by
  -- The collection is chosen and names its own URL.
  simp [resolveAtWrite, resolveBundle, namesAny, unset, openaiCollection, caseSignals, complete,
    providerNamed, inferred, inferProvider, Provider.name]

-- Pick the first level that set a value: the per-setting rule this model
-- replaces, kept for the RED cases.
def choose (field collection node : Setting) : Setting :=
  match field with
  | some value => some value
  | none =>
    match collection with
    | some value => some value
    | none => node

-- The RED resolver: each setting from the nearest level naming it, the
-- provider level by level with each level's own inference.
def perSetting (field collection node : Defaults) (signals : Signals) : Defaults :=
  let provider := choose field.provider (providerNamed signals collection)
    (providerNamed signals node)
  { provider := provider
    model := choose field.model collection.model node.model
    url := (choose field.url collection.url node.url).orElse fun _ => defaultUrl provider }

-- Promise, the RED case for the bundle: filling each setting on its own sends
-- the collection's OpenAI request to the node's Ollama endpoint.
theorem red_per_setting_sends_openai_to_the_nodes_ollama_url :
    perSetting unset openaiModelCollection ollamaNode caseSignals =
      { provider := some "openai", model := some "text-embedding-3-small",
        url := some "http://localhost:11434" } := by
  -- The URL is the node's, the only level naming one.
  simp [perSetting, choose, unset, openaiModelCollection, ollamaNode, caseSignals, providerNamed,
    inferred, inferProvider, Provider.name, Option.orElse]

-- The RED resolver of the first reported case: the provider of the nearest
-- level naming one, before any level's inference.
def flatProvider (field collection node : Defaults) : Setting :=
  choose field.provider collection.provider node.provider

-- Promise, the RED case for the provider: taking the node's provider before
-- the collection's own signals sends Ollama's request form to OpenAI.
theorem red_the_nodes_provider_first_sends_ollama_to_openai :
    flatProvider unset openaiCollection ollamaProviderNode = some "ollama" := by
  -- Only the node names a provider.
  simp [flatProvider, choose, unset, openaiCollection, ollamaProviderNode]

/-! ## A missing URL takes a lower endpoint only for the same provider -/

-- A field naming OpenAI and a model, and no URL.
def openaiField : Defaults := { provider := some "openai", model := some "m", url := none }

-- Signals that name no provider, so only the levels answer.
def noSignals : Signals :=
  { urlIsOpenAI := fun _ => false, urlIsOllama := fun _ => false,
    modelIsOpenAI := fun _ => false, modelIsOllama := fun _ => false }

-- Promise: a node endpoint naming no provider, or the field's provider,
-- stands in for the field's missing URL; one naming another provider does
-- not, and the field's provider's default endpoint answers.
theorem a_lower_url_fills_only_for_the_same_provider :
    (resolveAtRuntime openaiField { provider := none, model := none, url := some "http://stub" }
      noSignals).url = some "http://stub" ∧
    (resolveAtRuntime openaiField
      { provider := some "openai", model := none, url := some "http://proxy" } noSignals).url =
      some "http://proxy" ∧
    (resolveAtRuntime openaiField
      { provider := some "ollama", model := none, url := some "http://localhost:11434" }
      noSignals).url = some "https://api.openai.com/v1" := by
  -- The field is chosen; each node is the nearest level naming a URL.
  simp [resolveAtRuntime, resolveAtWrite, resolveBundle, namesAny, openaiField, complete,
    lowerUrl, providerNamed, inferred, inferProvider, noSignals, defaultUrl, unset]

-- A collection naming a model and an Ollama endpoint, and no provider.
def ollamaEndpointCollection : Defaults :=
  { provider := none, model := some "nomic-embed-text", url := some "http://localhost:11434" }

-- A node whose endpoint serves OpenAI, as a proxy does, and names nothing else.
def openaiProxyNode : Defaults :=
  { provider := none, model := none, url := some "https://proxy.example/v1" }

-- Promise: another provider's endpoint below the chosen level hides nothing:
-- OpenAI's field under a collection's Ollama endpoint still takes the node's
-- OpenAI proxy, and OpenAI's own endpoint when the node names no proxy.
theorem another_providers_endpoint_hides_nothing :
    (resolveAtWrite openaiField ollamaEndpointCollection openaiProxyNode caseSignals).url =
      some "https://proxy.example/v1" ∧
    (resolveAtWrite openaiField ollamaEndpointCollection unset caseSignals).url =
      some "https://api.openai.com/v1" := by
  -- The collection's endpoint names Ollama, so the search goes on to the node.
  simp [resolveAtWrite, resolveBundle, namesAny, openaiField, ollamaEndpointCollection,
    openaiProxyNode, complete, lowerUrl, providerNamed, inferred, inferProvider, caseSignals,
    defaultUrl, unset, Provider.name]

-- The RED resolver: the nearest level below naming a URL, whether or not it
-- serves the chosen level's provider.
def lowerUrlParksAtAnotherProvider (signals : Signals) (provider : Setting) :
    List Defaults → Setting
  | [] => defaultUrl provider
  | lower :: rest =>
    match lower.url with
    | none => lowerUrlParksAtAnotherProvider signals provider rest
    | some value =>
      if providerNamed signals lower == none || providerNamed signals lower == provider then
        some value
      else defaultUrl provider

-- The chosen level completed by the RED resolver.
def completeParksAtAnotherProvider (signals : Signals) (infers : Bool) (level : Defaults)
    (lower : List Defaults) : Defaults :=
  let provider := if infers then providerNamed signals level else level.provider
  { provider := provider
    model := level.model
    url := match level.url with
      | some value => some value
      | none => lowerUrlParksAtAnotherProvider signals provider lower }

-- A bundle resolved by the RED resolver.
def resolveParksAtAnotherProvider (field collection node : Defaults) (signals : Signals) :
    Defaults :=
  if namesAny field then completeParksAtAnotherProvider signals false field [collection, node]
  else if namesAny collection then completeParksAtAnotherProvider signals true collection [node]
  else if namesAny node then completeParksAtAnotherProvider signals true node []
  else unset

-- Promise, the RED case for the search: stopping at the collection's Ollama
-- endpoint sends OpenAI's field to Ollama's server, not the node's proxy.
theorem red_parking_at_another_providers_endpoint_sends_openai_to_ollama :
    (resolveParksAtAnotherProvider openaiField ollamaEndpointCollection openaiProxyNode
      caseSignals).url = some "https://api.openai.com/v1" ∧
      (resolveParksAtAnotherProvider openaiField ollamaEndpointCollection openaiProxyNode
        caseSignals).url ≠ some "https://proxy.example/v1" := by
  -- The collection's URL is the first one below, and it names Ollama.
  simp [resolveParksAtAnotherProvider, namesAny, openaiField, ollamaEndpointCollection,
    openaiProxyNode, completeParksAtAnotherProvider, lowerUrlParksAtAnotherProvider,
    providerNamed, inferred, inferProvider, caseSignals, defaultUrl, Provider.name]

/-! ## A dense query embeds as its vector field writes -/

-- Whether a setting a query names agrees with its field's: it names none,
-- or the same one.
def agrees (named resolved : Setting) : Bool := named.isNone || named == resolved

-- What a query over a vector field embeds with, or `none` when it is
-- refused (`field_query_input`): the field's bundle, a URL the query names
-- replacing the endpoint. Not modeled: `field_query_input` first refuses a
-- bundle still missing a URL, model or provider, which this accepts.
def queryOver (field collection node named : Defaults) (signals : Signals) : Option Defaults :=
  let resolved := resolveAtWrite field collection node signals
  if agrees named.provider resolved.provider && agrees named.model resolved.model then
    some { resolved with url := named.url.orElse fun _ => resolved.url }
  else none

-- Promise: an accepted query embeds with its field's provider and model,
-- whatever it names.
theorem a_query_embeds_as_its_field_writes (field collection node named : Defaults)
    (signals : Signals) (query : Defaults)
    (accepted : queryOver field collection node named signals = some query) :
    query.provider = (resolveAtWrite field collection node signals).provider ∧
      query.model = (resolveAtWrite field collection node signals).model := by
  -- Only the agreeing branch yields a query, and it keeps the field's settings.
  dsimp only [queryOver] at accepted
  split at accepted
  · cases accepted
    exact ⟨rfl, rfl⟩
  · cases accepted

-- Promise: a query naming another provider than its field's is refused.
theorem a_query_naming_another_provider_is_refused (field collection node named : Defaults)
    (signals : Signals) (value : String) (names : named.provider = some value)
    (other : some value ≠ (resolveAtWrite field collection node signals).provider) :
    queryOver field collection node named signals = none := by
  -- The provider does not agree, so the query is refused.
  have disagrees : agrees named.provider (resolveAtWrite field collection node signals).provider
      = false := by
    simp [agrees, names, other]
  simp [queryOver, disagrees]

-- Promise: a query naming another model than its field's is refused.
theorem a_query_naming_another_model_is_refused (field collection node named : Defaults)
    (signals : Signals) (value : String) (names : named.model = some value)
    (other : some value ≠ (resolveAtWrite field collection node signals).model) :
    queryOver field collection node named signals = none := by
  -- The model does not agree, so the query is refused.
  have disagrees : agrees named.model (resolveAtWrite field collection node signals).model
      = false := by
    simp [agrees, names, other]
  simp [queryOver, disagrees]

-- The RED query rule: the provider the query names, else the node's.
def nodeFirstQueryProvider (named node : Defaults) : Setting :=
  named.provider.orElse fun _ => node.provider

-- Promise, the RED case for the query: the node-first rule queries the
-- collection's OpenAI vectors with Ollama.
theorem red_a_node_first_query_diverges_from_the_write :
    nodeFirstQueryProvider unset ollamaNode = some "ollama" ∧
      (resolveAtWrite unset openaiModelCollection ollamaNode caseSignals).provider =
        some "openai" := by
  -- The write takes the collection's bundle; the node-first query, the node's provider.
  refine ⟨rfl, ?_⟩
  rw [a_collections_openai_model_gets_openais_endpoint]

/-! ## A chunk embedding switch never clears a named setting -/

-- One guard of `chunk_embedding_switch_compatible`: a setting the old chunk
-- embedding names becomes unset.
def clears (before after : Setting) : Bool := before.isSome && after.isNone

-- The switch rule: none of the three guards fires.
def switchKeepsNamed (before after : Defaults) : Bool :=
  !clears before.provider after.provider && !clears before.model after.model &&
    !clears before.url after.url

-- Promise: an allowed switch from an embedding naming its provider leaves one
-- naming a provider, which every node's write sends, whatever the
-- collection's and the node's defaults.
theorem a_switch_keeps_a_named_provider (before after : Defaults) (value : String)
    (allowed : switchKeepsNamed before after = true) (named : before.provider = some value) :
    ∃ kept, after.provider = some kept ∧ ∀ collection node signals,
      (resolveAtWrite after collection node signals).provider = some kept := by
  -- The guard leaves `after.provider` set, and the field is then the chosen level.
  cases after with
  | mk provider model url =>
    cases provider with
    | none => simp [switchKeepsNamed, clears, named] at allowed
    | some kept =>
      exact ⟨kept, rfl, fun _ _ _ => by simp [resolveAtWrite, resolveBundle, namesAny, complete]⟩

-- Promise: the same for the model.
theorem a_switch_keeps_a_named_model (before after : Defaults) (value : String)
    (allowed : switchKeepsNamed before after = true) (named : before.model = some value) :
    ∃ kept, after.model = some kept ∧ ∀ collection node signals,
      (resolveAtWrite after collection node signals).model = some kept := by
  -- The guard leaves `after.model` set, and the field is then the chosen level.
  cases after with
  | mk provider model url =>
    cases model with
    | none => simp [switchKeepsNamed, clears, named] at allowed
    | some kept =>
      exact ⟨kept, rfl, fun _ _ _ => by simp [resolveAtWrite, resolveBundle, namesAny, complete]⟩

-- Promise: the same for the URL.
theorem a_switch_keeps_a_named_url (before after : Defaults) (value : String)
    (allowed : switchKeepsNamed before after = true) (named : before.url = some value) :
    ∃ kept, after.url = some kept ∧ ∀ collection node signals,
      (resolveAtWrite after collection node signals).url = some kept := by
  -- The guard leaves `after.url` set, and a URL the field names stands.
  cases after with
  | mk provider model url =>
    cases url with
    | none => simp [switchKeepsNamed, clears, named] at allowed
    | some kept =>
      exact ⟨kept, rfl, fun _ _ _ => by simp [resolveAtWrite, resolveBundle, namesAny, complete]⟩

-- A chunk embedding that names all three settings.
def namedChunk : Defaults :=
  { provider := some "openai", model := some "m1", url := some "http://model" }

-- Two nodes whose defaults differ in every setting.
def nodeA : Defaults := { provider := some "openai", model := some "a", url := some "http://a" }

-- The second node.
def nodeB : Defaults := { provider := some "ollama", model := some "b", url := some "http://b" }

-- Promise, the RED case for the URL guard: a switch that clears only the URL
-- passes the other two guards, and two nodes then send it to different
-- endpoints (one node's endpoint serves the same provider).
theorem red_clearing_the_url_splits_nodes :
    let cleared := { namedChunk with url := none }
    clears namedChunk.provider cleared.provider = false ∧
      clears namedChunk.model cleared.model = false ∧ clears namedChunk.url cleared.url = true ∧
      (resolveAtWrite cleared unset nodeA noSignals).url ≠
        (resolveAtWrite cleared unset nodeB noSignals).url := by
  -- Node A's endpoint serves OpenAI and fills the URL; node B's does not.
  simp [clears, namedChunk, nodeA, nodeB, noSignals, resolveAtWrite, resolveBundle, namesAny,
    complete, lowerUrl, providerNamed, defaultUrl, unset]

-- Promise, the RED case for clearing every setting: the field then names
-- nothing, and each node's own bundle answers.
theorem red_clearing_every_setting_splits_nodes :
    clears namedChunk.provider unset.provider = true ∧
      clears namedChunk.model unset.model = true ∧ clears namedChunk.url unset.url = true ∧
      (resolveAtWrite unset unset nodeA noSignals).provider ≠
        (resolveAtWrite unset unset nodeB noSignals).provider := by
  -- Each node's provider answers.
  simp [clears, namedChunk, nodeA, nodeB, noSignals, resolveAtWrite, resolveBundle, namesAny,
    complete, providerNamed, unset]

-- Promise: a switch clearing only the provider, or only the model, leaves a
-- field that names other settings, so it is still the chosen level and has
-- no provider, or no model, on any node: the missing-setting check refuses
-- it, as the switch guard does.
theorem clearing_only_the_provider_or_model_leaves_it_missing (collection node : Defaults)
    (signals : Signals) :
    (resolveAtWrite { namedChunk with provider := none } collection node signals).provider =
        none ∧
      (resolveAtWrite { namedChunk with model := none } collection node signals).model = none := by
  -- The field names its other settings, so it is chosen and infers nothing.
  simp [resolveAtWrite, resolveBundle, namesAny, namedChunk, complete]

/-! ## A patch's carried embedding messages -/

-- One version's embedding messages after a patch (`validate_patch_changes`):
-- each new message the version already carried is dropped once, the rest are
-- reported.
def dropCarried : List String → List String → List String
  | _, [] => []
  | carried, message :: rest =>
    if message ∈ carried then dropCarried (carried.erase message) rest
    else message :: dropCarried carried rest

-- What a version carries into a patch (`carried_by`): nothing when the patch
-- writes its embedding settings, else what its stored version held (nothing
-- for a version the patch adds).
def carriedBy (written : Bool) (old : Option (List String)) : List String :=
  if written then [] else old.getD []

-- What a patch reports for `version`: only that version's own state is read.
def reported (written : Nat → Bool) (old : Nat → Option (List String))
    (new : Nat → List String) (version : Nat) : List String :=
  dropCarried (carriedBy (written version) (old version)) (new version)

-- Nothing carried drops nothing.
theorem dropCarried_nothing (messages : List String) : dropCarried [] messages = messages := by
  -- No message is in the empty list.
  induction messages with
  | nil => rfl
  | cons message rest ih => simp [dropCarried, ih]

-- Carrying exactly the new messages drops them all.
theorem dropCarried_self (messages : List String) : dropCarried messages messages = [] := by
  -- Each head is carried, and erasing it leaves the rest.
  induction messages with
  | nil => rfl
  | cons message rest ih => simp [dropCarried, ih]

-- Promise: a version whose embedding settings the patch writes reports every
-- message it has, carried or not.
theorem a_written_version_reports_every_message (written : Nat → Bool)
    (old : Nat → Option (List String)) (new : Nat → List String) (version : Nat)
    (writes : written version = true) :
    reported written old new version = new version := by
  -- It carries nothing.
  simp [reported, carriedBy, writes, dropCarried_nothing]

-- Promise: a version the patch leaves as stored reports none of the messages
-- it already held, so it stays patchable after a restart without the
-- defaults that completed it.
theorem a_version_left_as_stored_reports_nothing_it_held (written : Nat → Bool)
    (old : Nat → Option (List String)) (new : Nat → List String) (version : Nat)
    (untouched : written version = false) (held : old version = some (new version)) :
    reported written old new version = [] := by
  -- It carries exactly what it now reports.
  simp [reported, carriedBy, untouched, held, dropCarried_self]

-- Promise: a message a version did not carry is reported.
theorem a_new_message_is_reported (carried messages : List String) (message : String)
    (fresh : message ∉ carried) (present : message ∈ messages) :
    message ∈ dropCarried carried messages := by
  -- Dropping only erases carried messages, and erasing never adds one.
  induction messages generalizing carried with
  | nil => simp at present
  | cons head rest ih =>
    by_cases same : head = message
    · subst same
      simp [dropCarried, fresh]
    · have later : message ∈ rest := by
        simp at present
        rcases present with here | there
        · exact absurd here.symm same
        · exact there
      by_cases held : head ∈ carried
      · simp only [dropCarried, held, if_true]
        exact ih (carried.erase head) (fun inErased => fresh (List.mem_of_mem_erase inErased))
          later
      · simp only [dropCarried, held, if_false]
        exact List.mem_cons_of_mem head (ih carried fresh later)

-- Promise: a message never cancels across versions: what a version reports
-- reads no other version's stored messages, so a version the patch removes
-- excuses nothing.
theorem a_message_never_cancels_across_versions (written : Nat → Bool)
    (old old' : Nat → Option (List String)) (new : Nat → List String) (version : Nat)
    (same : old version = old' version) :
    reported written old new version = reported written old' new version := by
  -- Only `old version` is read.
  simp [reported, same]

-- The RED resolver for the written guard: a version's stored messages are
-- carried even when the patch writes its settings.
def reportedIgnoringWritten (old : Option (List String)) (new : List String) : List String :=
  dropCarried (old.getD []) new

-- Promise, the RED case for the written guard: a patch that rewrites a
-- version's embedding and leaves it as incomplete as it was is accepted.
theorem red_ignoring_written_hides_a_rewritten_message :
    reportedIgnoringWritten (some ["embedding Provider cannot be empty"])
        ["embedding Provider cannot be empty"] = [] ∧
      reported (fun _ => true) (fun _ => some ["embedding Provider cannot be empty"])
        (fun _ => ["embedding Provider cannot be empty"]) 0 =
        ["embedding Provider cannot be empty"] := by
  -- Without the guard the message is carried; with it, nothing is.
  simp [reportedIgnoringWritten, reported, carriedBy, dropCarried]

-- The RED resolver for the per-version guard: every version's stored
-- messages are pooled, so any of them may excuse any version's.
def reportedPooled (versions : List Nat) (written : Nat → Bool)
    (old : Nat → Option (List String)) (new : Nat → List String) (version : Nat) :
    List String :=
  dropCarried (versions.foldr (fun other pool => carriedBy (written other) (old other) ++ pool) [])
    (new version)

-- Promise, the RED case for the per-version guard: a removed version 1 that
-- held `m` excuses the `m` a patch adds to version 0.
theorem red_pooling_lets_a_removed_version_excuse_another :
    reportedPooled [0, 1] (fun _ => false) (fun version => if version = 1 then some ["m"] else some [])
        (fun version => if version = 0 then ["m"] else []) 0 = [] ∧
      reported (fun _ => false) (fun version => if version = 1 then some ["m"] else some [])
        (fun version => if version = 0 then ["m"] else []) 0 = ["m"] := by
  -- Pooled, version 1's message is carried for version 0; per version, it is not.
  simp [reportedPooled, reported, carriedBy, dropCarried]

-- The RED resolver for the count guard: a carried message drops every copy.
def dropCarriedSet (carried messages : List String) : List String :=
  messages.filter (fun message => message ∉ carried)

-- Promise, the RED case for the count guard: a version that held `m` once and
-- now has it twice reports the second, which dropping by set hides.
theorem red_dropping_by_set_hides_a_second_copy :
    dropCarriedSet ["m"] ["m", "m"] = [] ∧ dropCarried ["m"] ["m", "m"] = ["m"] := by
  -- One carried copy cancels one new copy.
  simp [dropCarriedSet, dropCarried]

end EmbeddingDefaults
