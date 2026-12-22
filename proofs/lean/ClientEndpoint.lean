/- Client endpoints must be HTTP or HTTPS with a host before a request can
   carry credentials. Models client::http_client::validate_endpoint in
   crates/entry-points/cli/src/commands/client/http_client/mod.rs.
   URL parsing supplies the host observation; this proof does not parse URLs. -/
namespace ClientEndpoint

-- Schemes other than HTTP and HTTPS cannot reach the connector.
inductive Scheme where
  | http | https | other

-- Scheme validation and host validation both precede authentication.
def accepts (scheme : Scheme) (hasHost : Bool) : Bool :=
  match scheme with
  -- Both supported schemes still require a host.
  | .http | .https => hasHost
  -- An unsupported scheme never sends credentials.
  | .other => false

-- Unsupported schemes cannot be accepted, even if they have a host.
theorem other_is_refused (hasHost : Bool) : accepts .other hasHost = false := by
  -- The unsupported branch does not consult the host.
  rfl

-- No supported or unsupported scheme can omit its host.
theorem missing_host_is_refused (scheme : Scheme) : accepts scheme false = false := by
  -- Every scheme branch refuses an absent host.
  cases scheme <;> rfl

-- Valid HTTP and HTTPS endpoints remain supported.
theorem supported_hosts_are_accepted :
    accepts .http true = true ∧ accepts .https true = true := by
  -- Each supported branch returns the present-host observation.
  exact ⟨rfl, rfl⟩

end ClientEndpoint

namespace ClientEndpoint

-- A query or fragment changes where a raw appended API path goes.
def acceptsBase (scheme : Scheme) (hasHost hasSuffix : Bool) : Bool :=
  -- Authentication requires both a valid authority and an unambiguous base path.
  accepts scheme hasHost && !hasSuffix

-- A query or fragment can never reach authentication.
theorem suffix_is_refused (scheme : Scheme) (hasHost : Bool) :
    acceptsBase scheme hasHost true = false := by
  -- Either authority result is refused once the suffix is present.
  simp [acceptsBase]

-- A remote client can authenticate only over HTTPS, never with URL credentials.
def permitted (scheme : Scheme) (host suffix credentials localHost signed : Bool) : Bool :=
  -- Apply the transport decision only after validating the base URL.
  acceptsBase scheme host suffix && !credentials &&
    (!signed || localHost || match scheme with | .https => true | _ => false)

-- A remote signed request that passes all guards must have a clean HTTPS authority.
theorem remote_signed (scheme : Scheme) (host suffix credentials : Bool)
    (accepted : permitted scheme host suffix credentials false true = true) :
    scheme = .https ∧ host = true ∧ suffix = false ∧ credentials = false := by
  -- Only the HTTPS branch with each authority guard satisfied remains.
  cases scheme <;> simp_all [permitted, acceptsBase, accepts, and_assoc]

-- Adding the suffix guard preserves every previously valid plain base.
theorem plain_base_is_preserved (scheme : Scheme) (hasHost : Bool) :
    acceptsBase scheme hasHost false = accepts scheme hasHost := by
  -- An absent suffix leaves the authority decision unchanged.
  simp [acceptsBase]

end ClientEndpoint
