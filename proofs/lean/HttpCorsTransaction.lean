/-!
A browser asks the HTTP node which headers it can send with a GraphQL POST.
The node must never omit the transaction, content type or authorization headers for a configured site.
It must never reflect an unrelated header, drop POST or grant an unconfigured site.

Rust: crates/surfaces/http/src/server.rs
`build_cors_layer`
-/
namespace HttpCorsTransaction -- A browser asks the HTTP node which headers it can send with a GraphQL POST.

inductive Header where -- Distinguish each supported header from every unrelated one.
  | content | auth | txn | other -- These are the four observable classes in a preflight.

def advertised : Header → Bool -- Name matching is independent of the requested list.
  | .other => false -- A client's additional request cannot enlarge the fixed set.
  | _ => true -- Each of the three supported names remains available.

def allowed (site : Bool) (h : Header) : Bool := site && advertised h -- Both checks have to succeed.

-- An approved site can submit all three headers together.
theorem supported : allowed true .txn && allowed true .auth && allowed true .content = true := by -- Evaluate the supported set.
  decide -- All three names are accepted.

-- An unrelated name never gains a grant.
theorem unrelated (site : Bool) : allowed site .other = false := by -- Check both origin decisions.
  cases site <;> rfl -- Neither permits a fourth name.

-- Header support cannot override an origin refusal.
theorem refused (h : Header) : allowed false h = false := rfl -- A denied origin has no effective permission.

end HttpCorsTransaction -- Configured sites can request the fixed three headers.
