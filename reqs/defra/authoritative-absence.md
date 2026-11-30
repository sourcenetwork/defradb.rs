# `defra.acp.authoritative_absence`: Scoped native document access observations

- **Parents:** ["defra.acp"]
- **Scenarios:** ["acp::dac::authoritative_absence::local_write_authority_discloses_absence_only_to_entitled_actors", "acp::dac::authoritative_absence::peer_document_is_unknown_until_replication_makes_it_visible"]

The native transaction API returns `Visible` when the requested access check succeeds.
An actor holding the active node DAC bypass permission can distinguish a live document
with a rejected access check (including a document without an ACP registration) as
`Denied`. Other actors receive `Unknown` for both rejected access and missing rows.
Delegated read continues to use the ordinary query visibility gates.

When the trusted host selects the local write-authority scope for a document access
check, an actor holding that same disclosure permission receives `NotFound` for an ID
with no live row in the transaction snapshot. The scope applies only to IDs that the
host knows must be written to this database. Missing rows from a replica remain
`Unknown`, and become `Visible` once they arrive and pass the access check.
