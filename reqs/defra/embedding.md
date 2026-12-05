# `defra.embedding.defaults`: Shared embedding configuration

- **Parents:** []

Embedding settings may be declared once for a collection or node and inherited by embedding fields. The directive arguments and configuration keys use Go's names: `provider`, `model`, and `url`. Inherited settings are resolved when a document is written, in the order field, then collection, then node; they are never stored in a field's description. A query embedding has no field or collection: it uses the provider, model and URL it names, else the node's, through `Node::embed_text` and dense search alike; with neither naming a provider, the one its model or endpoint infers, else the OpenAI-compatible form.

# `defra.embedding.defaults.collection`: Collection defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_field_inherits_its_collections_settings", "embedding::defaults::a_field_overrides_its_collections_settings", "embedding::defaults::a_patch_of_the_collections_defaults_is_refused", "embedding::defaults::a_patch_replacing_the_collection_with_other_defaults_is_refused", "embedding::defaults::a_test_of_the_collections_defaults_is_a_precondition"]

`type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") { title: String title_v: [Float32!] @embedding(fields: ["title"]) }` embeds `title_v` with the type-level provider, model, and URL. A non-empty value on the field's `@embedding` replaces the collection value only for that setting, while the other settings continue to inherit. A patch of the collection's `VectorEmbeddingDefaults` (for example `/Article/VectorEmbeddingDefaults/Model`), or one that replaces the collection with other defaults, fails with `invalid patch: a collection's VectorEmbeddingDefaults can't be patched`, and later writes embed with the settings as they were. A JSON Patch `test` operation on the defaults writes nothing and stays a precondition: the patch applies when it matches and fails with `test failed` when it does not.

# `defra.embedding.defaults.node`: Node defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_field_inherits_its_nodes_settings", "embedding::defaults::a_field_overrides_its_nodes_settings", "embedding::defaults::two_nodes_with_different_defaults_hold_one_version_and_embed_with_their_own", "embedding::defaults::a_collections_settings_override_its_nodes"]

A node started with `embedding.provider`, `embedding.model`, and `embedding.url` (or `--embedding-provider`, `--embedding-model`, and `--embedding-url`) supplies those settings to embedding fields that neither they nor their collection name. A collection default replaces the node default, and a field value replaces both. The node's settings in force when a document is written apply: the same SDL added on nodes with different defaults is the same collection version, with the same version ID, and each node embeds with its own defaults; after a restart with other defaults, new documents embed with the new ones. Documents replicated between nodes whose defaults differ keep the vector their writer made, so one field can hold vectors of different models; a field that must embed with one model names it. A collection is accepted when its fields, completed by its own and this node's defaults, name a provider and a model.

# `defra.embedding.defaults.inference`: Inferred defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_shared_model_supplies_its_provider"]

When a shared default supplies a model but no provider, a known OpenAI model name or `nomic-embed-text` infers `openai` or `ollama`. Once the provider is known, an omitted URL becomes `https://api.openai.com/v1` for `openai` or `http://localhost:11434/api` for `ollama`. An endpoint whose host is `openai.com` or one of its subdomains infers `openai` (a host that only contains those letters, such as `ollama-openai.com`, does not). An endpoint whose path ends in `/v1` is OpenAI-compatible whatever its host, so `http://localhost:11434/v1` infers `openai`; otherwise a URL naming `ollama` or port `11434` infers `ollama`. These inferences are made when the settings are resolved, not stored. A field with no shared default keeps the existing validation errors for a missing provider or model. A query embedding with a node provider or a known model and no URL takes the same provider endpoint as a write. On a type, `@embedding` reads only `provider`, `model` and `url`; `fields` and `template` there are ignored with an unknown-argument warning.

# `defra.embedding.defaults.stored`: A collection stores only what its SDL states

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_collection_stores_only_the_values_its_sdl_states"]

A collection's `VectorEmbeddings` hold only the provider, model and URL each field's `@embedding` names, and its `VectorEmbeddingDefaults` hold only what the type-level `@embedding` names; neither holds a node default or an inferred value. Collection reads (`defradb client collection describe`, `GET /api/v0/collections`) show these stored values. The introspected `@embedding` declaration keeps Go's `on FIELD_DEFINITION`: the node's introspection declares only GraphQL's built-in directives (`@deprecated`, `@include`, `@skip`, `@oneOf`, `@specifiedBy`) and none of DefraDB's, so the type-level form contradicts nothing a client reads.
