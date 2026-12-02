# `defra.embedding.defaults`: Shared embedding configuration

- **Parents:** []

Embedding settings may be declared once for a collection or node and inherited by embedding fields. The directive arguments and configuration keys use Go's names: `provider`, `model`, and `url`.

# `defra.embedding.defaults.collection`: Collection defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_field_inherits_its_collections_settings", "embedding::defaults::a_field_overrides_its_collections_settings"]

`type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") { title: String title_v: [Float32!] @embedding(fields: ["title"]) }` stores `title_v` with the type-level provider, model, and URL. A non-empty value on the field's `@embedding` replaces the collection value only for that setting, while the other settings continue to inherit.

# `defra.embedding.defaults.node`: Node defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_field_inherits_its_nodes_settings", "embedding::defaults::a_field_overrides_its_nodes_settings"]

A node started with `embedding.provider`, `embedding.model`, and `embedding.url` (or `--embedding-provider`, `--embedding-model`, and `--embedding-url`) supplies those settings to embedding fields that do not name them. A collection default replaces the node default, and a field value replaces both.

# `defra.embedding.defaults.inference`: Inferred defaults

- **Parents:** ["defra.embedding.defaults"]
- **Scenarios:** ["embedding::defaults::a_provider_supplies_its_url", "embedding::defaults::a_shared_model_supplies_its_provider"]

When a shared default supplies a model but no provider, a known OpenAI model name or `nomic-embed-text` infers `openai` or `ollama`. Once the provider is known, an omitted URL becomes `https://api.openai.com/v1` for `openai` or `http://localhost:11434/api` for `ollama`. An endpoint whose path ends in `/v1` is OpenAI-compatible whatever its host, so `http://localhost:11434/v1` infers `openai`; otherwise a URL naming `ollama` or port `11434` infers `ollama`. A field with no shared default keeps the existing validation errors for a missing provider or model. A query embedding with a node provider or a known model and no URL takes the same provider endpoint as a write. On a type, `@embedding` reads only `provider`, `model` and `url`; `fields` and `template` there are ignored with an unknown-argument warning.
