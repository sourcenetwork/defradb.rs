#!/usr/bin/env bash
# Feature-graph contracts for defra-node (#1398–#1400). Not a size check.
#
# Check resolved normal dependencies. Presence and absence both require a
# successful Cargo invocation. Never pass --workspace: feature unification
# would pull the CLI's pinc into every tree.
set -euo pipefail

# Always one package: `-p defra-node`, `-p cli`, `-p db`, `-p ffi`,
# `-p defra-http`, `-p vera-delegation`, `-p defra-pinc` or `-p defra-wasm`. Workspace trees are forbidden.
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

assert_present() {
  local crate=$1
  local pkg=$2
  shift 2
  local stdout
  stdout="$(cargo tree -p "$crate" -e normal --locked --prefix none "$@")"
  if grep -q "^${pkg} v" <<<"$stdout"; then
    echo "ok: ${crate}${*:+ $*} contains ^${pkg} v"
    return 0
  fi
  echo "error: expected ^${pkg} v in ${crate}${*:+ $*} tree" >&2
  if [ -n "$stdout" ]; then
    printf '%s\n' "$stdout" >&2
  fi
  exit 1
}

assert_absent() {
  local crate=$1
  local pkg=$2
  shift 2
  local stdout
  stdout="$(cargo tree -p "$crate" -e normal --locked --prefix none "$@")"
  if grep -q "^${pkg} v" <<<"$stdout"; then
    echo "error: unexpected ^${pkg} v in ${crate}${*:+ $*} tree" >&2
    grep "^${pkg} v" <<<"$stdout" >&2
    exit 1
  fi
  echo "ok: ${crate}${*:+ $*} has no ^${pkg} v"
}

assert_feature_absent() {
  local crate=$1
  local pkg=$2
  local feature=$3
  shift 3
  local stdout
  stdout="$(cargo tree -p "$crate" -e normal --locked --prefix none -f '{p} [{f}]' "$@")"
  if ! grep -q "^${pkg} v" <<<"$stdout"; then
    echo "error: expected ^${pkg} v in ${crate}${*:+ $*} tree" >&2
    exit 1
  fi
  if grep -Eq "^${pkg} v.*\[([^]]*,)?${feature}(,[^]]*)?\]" <<<"$stdout"; then
    echo "error: unexpected feature ${feature} on ${pkg} in ${crate}${*:+ $*} tree" >&2
    grep -E "^${pkg} v" <<<"$stdout" >&2
    exit 1
  fi
  echo "ok: ${crate}${*:+ $*} has ${pkg} without feature ${feature}"
}

unique_crate_names() {
  cargo tree -p defra-node -e normal --locked --prefix none "$@" \
    | awk '{print $1}' | grep -v '^(*)' | sort -u | wc -l
}

assert_present defra-node vera
assert_present defra-node wasmtime
assert_present defra-node cranelift-codegen
# The CLI always runs P2P, over pinc.
assert_present cli pinc
assert_feature_absent defra-wasm query introspection --target wasm32-unknown-unknown

# Default defra-node (no p2p feature) and the isolated db native graph carry no
# transport or p2p sync engine.
assert_absent defra-node pinc
assert_absent defra-node p2p
assert_absent db p2p
assert_absent db pinc --no-default-features --features native
assert_absent db p2p --no-default-features --features native
assert_absent defra-p2p-adapter p2p --no-default-features
assert_absent defra-http p2p
assert_absent defra-http p2p --no-default-features
assert_absent defra-node p2p --no-default-features --features native,http
assert_absent defra-node p2p --no-default-features --features native,managed-p2p
assert_absent defra-wasm p2p --target wasm32-unknown-unknown
# The native database and node can retain whole-store backup and merge
# support without linking the portable CAR codec or its native compression.
assert_absent db car --no-default-features --features native
assert_absent db zstd-sys --no-default-features --features native
assert_absent db age --no-default-features --features native
assert_present db car
assert_present db car --no-default-features --features native,car-backup
assert_present db age --no-default-features --features native,car-backup
assert_absent defra-node car --no-default-features --features native
assert_absent defra-node zstd-sys --no-default-features --features native
assert_present defra-node car
assert_present defra-node car --no-default-features --features native,http
assert_absent defra-http car --no-default-features
assert_absent defra-http zstd-sys --no-default-features
assert_present defra-http car
assert_present ffi car --no-default-features --features native
# Both clients verify BLS with blst. Arkworks signers are test-only.
assert_absent defra-node ark-bls12-381
assert_absent defra-node ark-ff
assert_absent defra-node ark-bls12-381 --features embedded-vera
assert_absent defra-node ark-ff --features embedded-vera
# TLS runs on AWS-LC everywhere; rustls never enables its ring provider, and
# default defra-node/cli/ffi graphs stay ring-free (postgres/pgwire still pulls
# ring via x509-certificate).
assert_absent defra-node ring
assert_absent defra-node ring --features embedded-vera
assert_absent defra-node ring --no-default-features --features native
assert_absent defra-node ring --no-default-features --features native,http,p2p
assert_absent cli ring
assert_absent ffi ring
# Native full-text uses build-time stop words without bm25/default_tokenizer -> cached.
assert_absent defra-node cached
assert_absent cli cached
# Native GraphQL introspection replaced async-graphql (#4511).
assert_absent defra-node async-graphql
assert_absent defra-node handlebars
assert_absent defra-node fast_chemail
assert_absent cli async-graphql
assert_absent cli handlebars
assert_absent cli fast_chemail
# default cli uses tracing-subscriber's Targets filter without env-filter -> matchers
# (`release-full` still pulls matchers transitively via vera -> commonware-runtime).
assert_absent cli matchers
# The library never pulls the process allocator (only binaries/benches do).
assert_absent defra-node mimalloc
# sha2 0.11 uses built-in Rust hardware intrinsics; no external sha2-asm crate.
assert_absent defra-node sha2-asm
# YAML parsing uses pure-Rust serde-saphyr; deprecated serde_yaml and C unsafe-libyaml stay out.
assert_absent defra-node serde_yaml
assert_absent defra-node unsafe-libyaml
assert_absent cli serde_yaml
assert_absent cli unsafe-libyaml
assert_absent ffi serde_yaml
assert_absent ffi unsafe-libyaml

# Lean local-ACP + native host. No Vera, no Wasmtime, no transport. Its TLS
# stack runs on AWS-LC, which offers the hybrid key exchange.
assert_absent defra-node vera --no-default-features --features native
assert_absent defra-node acp-light-client --no-default-features --features native
assert_absent defra-node commonware-cryptography --no-default-features --features native
assert_absent defra-node cosmrs --no-default-features --features native
assert_absent defra-node wasmtime --no-default-features --features native
assert_absent defra-node cranelift-codegen --no-default-features --features native
assert_absent defra-node pinc --no-default-features --features native
assert_absent defra-node p2p --no-default-features --features native
assert_absent defra-node async-compat --no-default-features --features native
assert_absent defra-node futures-timer --no-default-features --features native
assert_absent defra-node h2 --no-default-features --features native
assert_absent defra-node tokio-util --no-default-features --features native

# Lean P2P: pinc and p2p present, hub feature absent on embedded node & ffi graphs.
# `p2p` implies native, so listing native is redundant but matches the advertised combo.
assert_present defra-node pinc --no-default-features --features native,p2p
assert_present defra-node p2p --no-default-features --features native,p2p
assert_feature_absent defra-node defra-pinc hub --no-default-features --features native,p2p
assert_absent defra-node h2 --no-default-features --features native,http,p2p
assert_absent defra-node tokio-util --no-default-features --features native,http,p2p
assert_absent defra-pinc tokio
assert_absent defra-pinc hyper

# Lean-embedded ffi (#1345): pinc and p2p in, wasmtime/vera out, hub feature absent.
LEAN_FFI=(--no-default-features --features "native,p2p")
assert_present ffi pinc "${LEAN_FFI[@]}"
assert_present ffi p2p "${LEAN_FFI[@]}"
assert_feature_absent ffi defra-pinc hub "${LEAN_FFI[@]}"
assert_absent  ffi wasmtime "${LEAN_FFI[@]}"
assert_absent  ffi vera "${LEAN_FFI[@]}"
assert_absent  ffi cosmrs "${LEAN_FFI[@]}"

# No-transport ffi (#1653): no pinc or p2p anywhere in the graph.
assert_absent ffi pinc --no-default-features --features native
assert_absent ffi p2p --no-default-features --features native

# Default ffi carries pinc (without hub), Lens migrations and the Vera client the vera_
# options configure (#4122). The lean builds above still leave Vera out.
assert_present ffi pinc
assert_feature_absent ffi defra-pinc hub
assert_present ffi vera
assert_present ffi wasmtime

# Delegation minting (#3038) builds wherever a client runs: no vera.rs client
# or Commonware runtime (which does not build for Windows), no keyring (the
# upstream crate links the OS keyring), no network runtime. `--target all`
# also takes in target-specific dependencies no real target selects.
assert_graph_free_of() {
  local crate=$1 target=$2 graph pkg
  local -a extra_args=()
  shift 2
  while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
    extra_args+=("$1")
    shift
  done
  if [ "$#" -gt 0 ] && [ "$1" = "--" ]; then
    shift
  fi
  if [ "$#" -eq 0 ]; then
    echo "error: assert_graph_free_of requires -- <pkg...>" >&2
    exit 1
  fi
  graph="$(cargo tree -p "$crate" -e normal --locked --target "$target" --prefix none ${extra_args[@]+"${extra_args[@]}"})"
  for pkg in "$@"; do
    if grep -q "^${pkg} v" <<<"$graph"; then
      echo "error: unexpected ^${pkg} v in ${crate}${extra_args[*]:+ ${extra_args[*]}} --target ${target} tree" >&2
      cargo tree -p "$crate" -e normal --locked --target "$target" ${extra_args[@]+"${extra_args[@]}"} -i "$pkg" >&2 || true
      exit 1
    fi
  done
  echo "ok: ${crate}${extra_args[*]:+ ${extra_args[*]}} --target ${target} has none of: $*"
}
VERA_DELEGATION_FORBIDDEN=(
  commonware-runtime commonware-glue commonware-consensus commonware-p2p commonware-storage
  vera-client vera-domain vera-permission acp-light-client keyring edge cosmrs reqwest
  ark-bls12-381 ark-ec ark-ff ark-serialize ark-poly jubjub borsh orbis-reporting imbl prost
  serde_yaml unsafe-libyaml
)
for target in all x86_64-pc-windows-msvc x86_64-unknown-linux-gnu; do
  assert_graph_free_of vera-delegation "$target" -- \
    "${VERA_DELEGATION_FORBIDDEN[@]}" \
    vera-modules vera-identity alloy-sol-types alloy-primitives sourcenetwork-acp
  assert_graph_free_of vera-delegation "$target" --features policy-cmd -- \
    "${VERA_DELEGATION_FORBIDDEN[@]}"
done

# The shipped browser keeps fetch; only the explicit lean build omits it.
assert_present defra-wasm reqwest --target wasm32-unknown-unknown
assert_present defra-wasm reqwest --target wasm32-unknown-unknown --no-default-features --features embedding-http
for pkg in reqwest url idna; do
  assert_absent defra-wasm "$pkg" --target wasm32-unknown-unknown --no-default-features
done

# Default cli uses vera-delegation only for caller_delegation / DelegationSigner;
# the EVM ABI and policy-command stack stays behind vera-delegation/policy-cmd (#4588).
assert_absent cli vera-modules
assert_absent cli vera-identity
assert_absent cli alloy-sol-types
assert_absent cli alloy-primitives
assert_absent cli sourcenetwork-acp
assert_present cli vera-modules --features vera
assert_present cli alloy-sol-types --features vera
assert_present vera-delegation vera-modules --features policy-cmd
assert_present vera-delegation alloy-sol-types --features policy-cmd

# Unique crate names. Log only — not a gate and not binary size. Main may move.
echo "defra-node default unique crate names: $(unique_crate_names)"
echo "defra-node --no-default-features --features native unique crate names: $(unique_crate_names --no-default-features --features native)"
echo "defra-node --no-default-features --features native,p2p unique crate names: $(unique_crate_names --no-default-features --features native,p2p)"
