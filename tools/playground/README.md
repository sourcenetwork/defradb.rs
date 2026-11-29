# DefraDB Playground

The playground has two modes:

- **Remote** connects to a running node's GraphQL and schema HTTP endpoints.
- **WASM** opens a database in the browser through `defra-wasm` and persists it to OPFS.

Build the browser package, then serve the repository root:

```bash
just build-wasm
node tools/playground/serve.mjs
```

Open `http://127.0.0.1:4173/tools/playground/`.

For remote mode, start a node with browser access:

```bash
defradb start --allowed-origins="*"
```

The remote endpoint defaults to `http://localhost:9181/api/v0/graphql`.
