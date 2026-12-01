# DefraDB Playground

The playground has two modes:

- **Remote** connects to a running node's GraphQL and schema HTTP endpoints.
- **WASM** opens a database in the browser through `defra-wasm` and persists it to OPFS.

Building the browser package needs `wasm-pack`, the `wasm32-unknown-unknown`
Rust target (`rustup target add wasm32-unknown-unknown`) and Node.js, which
`just doctor` reports but setup does not install. On macOS, Apple clang cannot
build `ring` for wasm32; install LLVM (`brew install llvm`) and point the build
at it:

```bash
export CC_wasm32_unknown_unknown=/opt/homebrew/opt/llvm/bin/clang
export AR_wasm32_unknown_unknown=/opt/homebrew/opt/llvm/bin/llvm-ar
```

Build the browser package and serve the playground:

```bash
just playground
```

`just playground` runs `just build-wasm`, then `node tools/playground/serve.mjs`.
The server listens on `127.0.0.1` and serves only `tools/playground/` and
`pkg/wasm/`. Open `http://127.0.0.1:4173/tools/playground/`.

For remote mode, start a node that accepts requests from the playground's
origin:

```bash
defradb start --allowed-origins=http://127.0.0.1:4173
```

Do not use `--allowed-origins="*"`: it lets every website open in the browser
send GraphQL and schema requests to the node and read the replies.

The remote endpoint defaults to `http://localhost:9181/api/v0/graphql`.
