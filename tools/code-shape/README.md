# Code-shape lints

The Dylint library enforces the repository's Rust code-shape rules in
[`AGENTS.md`](../../AGENTS.md). It uses a pinned nightly compiler independently
of the application toolchain in `rust-toolchain.toml`.

Install the tools from the repository root:

```sh
.github/scripts/code-shape.sh setup
```

Run `just lint-code-shape preview` for the fixture check. The required `Merge
gate` uses these modes to enforce the rules across the supported targets and
features:

```sh
.github/scripts/code-shape.sh native
.github/scripts/code-shape.sh wasm
.github/scripts/code-shape.sh tools
```

`native` checks the root workspace and its release, embedded Vera, generator,
CLI profiling, and lean Pinc feature combinations. `wasm` checks the browser
crate with and without its defaults. `tools` checks the standalone lint, vector
benchmark, and integration-fixture workspaces and checks the lens modules on
wasm32.

| Diagnostic | Requirement |
| --- | --- |
| `inline_generic_bounds` | Put trait bounds on type parameters in a `where` clause. |
| `anonymous_callback` | Name callback shapes with traits or aliases, retaining their constraints. |
| `callback_lifetime_name` | Give callback lifetimes meaningful names. |
| `manual_error_impl` | Derive error implementations with `thiserror`. |
| `untyped_error` | Remove direct `anyhow`, `eyre`, and `color-eyre` dependencies and uses. |
| `erased_error_signature` | Keep typed errors in signatures and error source fields. |
| `crate_result` | Use the crate's `Result` and its owned error at fallible public boundaries. |
| `test_result` | Return unit or the crate's `Result` from tests. |

## Result and error boundaries

The check follows results returned through standard containers, tuples,
references, and the success branch of another result. It does not traverse the
error payload or fields of named domain types. A phantom type parameter or
sender input alone does not make a returned value fallible.

Direct results, async returns, and explicit `Future::Output` bindings spell the
owning alias. Other future carriers are checked for the owner of the error they
deliver. Written alias spelling is checked where the written type is known to
deliver that result, not where changing the type argument could select a
different `Future` implementation.

Generic extension contracts can forward errors supplied by callers or
implementors. A generic error must be backed by an input, callback, future,
associated type, or a value the receiver actually stores. A return-only error
parameter, a `PhantomData` field, or a `std::sync::mpsc` send-only handle does
not qualify. Trait methods are checked at the definition; an implementation
follows that signature. A method may return its owned receiver as the rejected
value.

Internal helpers may retain narrower errors. A facade wraps dependency errors
at its own boundary, rather than making lower crates return the facade's error.
External trait implementations keep the required signatures. Tests and binary
helpers are not public library APIs merely because they are marked `pub`.

`Into<Box<dyn Error>>` is a conversion bound, not an erased input or result.
When an external ABI or unexported upstream error requires an exception, use an
item-level `expect` with a concrete reason. The dyn-compatible retry contracts
use these expectations to forward caller-owned abort payloads that the cloneable
storage error cannot own. WASM compatibility adapters also use expectations to
retain the typed nuclei result and status contracts they mirror. CI denies
unfulfilled expectations.

Named outcome fields, streams, iterators, receivers, and callback outputs are
outside the public result rule unless the returned type delivers a result as a
`Future`. Hiding a fallible result in a domain type to avoid the rule remains a
review issue.

## Compiler fixtures

A named callback can accept capturing closures through a blanket implementation;
it does not require boxing. A discarded `let _: fn(...) = ...` is a signature
check, not a stored callback. Lifetime outlives bounds and `PhantomData` function
variance markers do not declare callbacks.

Lifetime outlives bounds, const parameter types, supertraits, and bounds inside
`dyn` or `impl` types are not inline generic type-parameter bounds. Local
`macro_rules!` bodies and authored macro arguments are checked. External macro
expansions and included build-script output under `OUT_DIR` are excluded.

From this directory, `DYLINT_RUSTFLAGS=-Znext-solver=globally cargo test --locked`
(the trait solver the lint passes use) builds the lint library and runs
compiler UI fixtures. The accepted cases and checked-in diagnostics verify
where the compiler lint does and does not report a violation.
