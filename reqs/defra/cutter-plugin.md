# `defra.cutter.plugin`: Letting users plug in their own cutters

- **Parents:** ["defra.cutter"]
- **Status:** "proposed"

DefraDB ships the cutter interface and the text cutter. A user supplies another as a WASM module, an external process over stdin and stdout, or an HTTP endpoint with a URL and a key, and registers it on the node by name and version. The same input and the same version give the same cuts byte for byte, so peers converge on the same chunk IDs, and a node without that version leaves the field for a peer that has it.

# `defra.cutter.plugin.wasm`: A cutter is a WASM module linked once at registration

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A cutter supplied as a WASM module is compiled and linked once when it is registered, and every cut after that runs the linked module.

# `defra.cutter.plugin.process`: A cutter is an external process per cut

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A cutter supplied as an external process answers one cut over its stdin and stdout.

# `defra.cutter.plugin.http`: A cutter is an HTTP endpoint with a URL and a key

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A cutter supplied as an HTTP endpoint is asked at its registered URL with its registered key, and its answer is the list of cuts.

# `defra.cutter.plugin.register`: A cutter is registered by name, version and module or endpoint

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

Registering a cutter on a node takes a name, a required version and the module or endpoint, and a field that names that cutter and version is cut by it.

# `defra.cutter.plugin.match`: A field's cutter and version must match a registered one

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A field naming a cutter and version that no registration matches is left uncut, rather than cut by another cutter or another version.

# `defra.cutter.plugin.same_cuts`: Same module and version give the same cuts on every node

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

Two nodes that hold the same module and version and the same input produce the same cuts, so the chunks they make have the same IDs.

# `defra.cutter.plugin.repeat`: Repeated work is a no-op

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

Cutting the same input again with the same cutter and version leaves the chunks as they were, since it makes the same cuts.

# `defra.cutter.plugin.sandbox`: A user cutter runs in the restrictive sandbox

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A user cutter runs with a 64 MiB memory limit, a fuel and an epoch deadline per input, and a bound on its calls, as a lens module does.

# `defra.cutter.plugin.stopped`: A module that loops or overruns memory is stopped and named

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A module that loops past its epoch deadline, or asks for more memory than the sandbox gives it, is stopped, and its cut is reported as a `trap`.

# `defra.cutter.plugin.http_limits`: An HTTP cutter has a timeout and a byte cap

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

An HTTP cutter is given a timeout and a byte cap, and an answer past either of them is refused as a `provider failure`.

# `defra.cutter.plugin.errors`: A failed cut is named per cut

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A cut that fails reports which failure it was: `unknown cutter` for a cutter the node does not hold, `version mismatch` for a version the node does not hold, `trap` for a module that was stopped, and `provider failure` for a process or endpoint that did not answer.

# `defra.cutter.plugin.trap`: A trap loses a cut, not the commit

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A write whose chunking hits a trap still commits the document, and only the cut that trapped is lost.

# `defra.cutter.plugin.unchanged`: A collection without a registered cutter is unaffected

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

An existing chunked collection with no user cutter registered queries and replicates exactly as it did, with the same chunks.

# `defra.cutter.plugin.cut_shape`: A cut is a byte range, a time range, text and hints

- **Parents:** ["defra.cutter.plugin"]
- **Scenarios:** []

A cut carries a byte range, an optional time range, optional text and optional hints, so a text chunk carries its text and a scene chunk carries its ranges.
