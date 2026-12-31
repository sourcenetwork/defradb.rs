/-!
A browser normally has a provider client. An app can explicitly leave it out,
but that choice must not change native builds or caller-supplied vectors.
Rust: wasm/Cargo.toml embedding-http forwards to db/embedding-http, and
inputs/src/embeddings.rs call_embeddings selects browser fetch or refusal.
-/
namespace BrowserEmbeddingFeatures
-- These witnesses name the build choices users can actually make.
inductive Build where
  -- Native nodes retain their existing provider transport.
  | native
  -- The shipped browser client includes provider requests.
  | browserDefault
  -- Explicitly disabling defaults opts out of provider requests.
  | browserLean
  -- An explicit feature can turn requests back on without other defaults.
  | browserExplicit
  deriving DecidableEq
-- Only an explicit lean browser build leaves out the HTTP client.
def enabled : Build → Bool
  -- Lean browser artifacts keep the typed refusal instead.
  | .browserLean => false
  -- Every other supported build retains provider-backed embeddings.
  | _ => true
-- A vector supplied by the caller needs no provider request in any build.
def requestsProvider (build : Build) (supplied : Bool) : Bool := enabled build && !supplied
-- The shipped browser still sends an embedding request for generated vectors.
theorem default_requests : requestsProvider .browserDefault false = true := by rfl
-- The lean opt-out cannot accidentally make a provider request.
theorem lean_never_requests (supplied : Bool) : requestsProvider .browserLean supplied = false := by rfl
-- Turning on the forwarding feature restores the same provider operation.
theorem explicit_restores : requestsProvider .browserExplicit false = requestsProvider .browserDefault false := by rfl
-- Native generation does not depend on browser feature defaults.
theorem native_preserved : requestsProvider .native false = true := by rfl
-- Supplying the vector bypasses remote generation for every build.
theorem supplied_bypasses (build : Build) : requestsProvider build true = false := by
  -- Checking each build covers both the enabled and omitted client.
  cases build <;> rfl
end BrowserEmbeddingFeatures
