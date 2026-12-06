# `defra.cutter`: One cutter interface, with text as its default provider

- **Parents:** ["defra"]
- **Status:** "proposed"

Cutting is an interface of its own: a cutter maps a value's bytes to a list of cuts, and it has a name and a version. A `@chunk` field records which cutter and version cut it, and every chunk records the cutter that made it, so a peer can tell whether it cuts the same way. The built-in text splitter runs through this interface and is its default provider.

# `defra.cutter.interface`: A cutter maps a value to a list of cuts

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

A cutter takes a value's bytes and returns the list of cuts that cover it, and the interface is public and stable so a provider outside the node can implement it.

# `defra.cutter.name`: A cutter has a name and a required version

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

A cutter is named and carries a version, and a cutter declared without a version is refused rather than given a default.

# `defra.cutter.declare`: The field definition records the cutter and its version

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

A chunked field's definition names the cutter and version that cut it, beside the splitting rules the field already carries.

# `defra.cutter.chunk`: Every chunk records the cutter that made it

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

Each chunk document names the cutter and version that made it, so a peer holding a chunk knows how it was cut.

# `defra.cutter.change`: Changing the cutter or its version re-cuts the field

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

Changing a field's cutter or its version re-cuts the field rather than leaving it cut the old way without a word, and until the re-cut lands the field's old chunks stay readable under the version they record.

# `defra.cutter.one_version`: One field never holds chunks of two cutter versions

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

After a field's cutter version changes, its chunk collection holds only chunks of the new version, and no query over it returns a mix of two versions.

# `defra.cutter.default`: The text splitter is the default provider

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

The built-in text splitter runs through the cutter interface and gives the cuts it gave before the interface existed: the same `start`, `end`, `text`, `hash`, chunk IDs and chunk counts for the same text and settings.

# `defra.cutter.migrate`: An existing chunked collection needs no migration

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

A collection that was chunked before the cutter interface existed still queries and replicates with the same chunks, and reading it needs no migration.

# `defra.cutter.missing`: A node without the named cutter leaves the field uncut

- **Parents:** ["defra.cutter"]
- **Scenarios:** []

A node that lacks the cutter a write names accepts the write and leaves the field uncut for a peer that has the cutter, and never cuts it with the default cutter instead.
