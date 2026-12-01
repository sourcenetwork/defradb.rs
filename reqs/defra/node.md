# `defra.write_validator`: Node-local write validation

- **Parents:** ["defra"]

Node-local `AccessHooks::WriteValidator` behavior for GraphQL truncate. This
embedding hook is Rust-specific; it changes no Go wire format.

# `defra.write_validator.truncate`: Truncate validation

- **Parents:** ["defra.write_validator"]
- **Scenarios:** ["node::truncate_validator::truncate_validator_refusal_preserves_rows", "node::truncate_validator::truncate_validator_acceptance_preserves_selection", "node::truncate_validator::truncate_without_validator_preserves_selection", "node::truncate_validator::truncate_explain_does_not_ask_validator", "node::truncate_validator::truncate_validator_receives_exact_effective_filter"]

Truncate asks the validator once, after rejecting mixed operations and explicit
transactions, and before calling the collection truncator. The `WriteRequest`
names the collection version, caller identity and `Truncate` kind. Its
`truncate_filter` is the effective filter, including the intersection of `docID`
and `filter`, or `None` for the whole collection. Document IDs and all mutation
input maps are empty: truncate does not enumerate documents for this hook.
An acceptance preserves existing NAC, DAC, filter, alias and boolean-result
behavior; it does not grant permission. A refusal removes nothing.
For example, a validator returning `Err("truncate refused by application")`
returns a GraphQL error containing `truncate refused by application`, with all
documents still queryable.
Preparation asks the validator on the caller, outside database workers. The
approval is reused only for the exact identity, collection version and effective
filter, so a changed selection cannot reuse another truncate's approval.
An execute-explain request reports `truncate mutations cannot be explained`
without asking the validator or calling the truncator.
