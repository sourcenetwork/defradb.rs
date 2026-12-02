# acp/ — Access Control Policy tests

```
cargo test -p integration-test --test legacy -- acp::
```

## Files

| File | What it covers |
|------|----------------|
| `basic.rs` | Basic ACP policy add, document CRUD with identity |
| `custom_policy.rs` | Custom relation policy behavior beyond the stock owner/reader/updater/deleter layout |
| `policy_validation.rs` | Go parity for policy-add validation and YAML edge cases |
| `link_collection.rs` | Go parity for `@policy(id:, resource:)` DRI acceptance and rejection cases |
| `register_ops.rs` | Go parity for anonymous vs identity-backed document register/read/update/delete behavior |
| `relation_queries.rs` | Go parity for ACP-aware `COUNT`, `AVG`, and relation object queries across protected/public joins |
| `relationship.rs` | Go parity for document-actor relationship add/delete behavior |
| `index.rs` | ACP-aware index creation and indexed query filtering |
| `multi_identity.rs` | Multiple identities accessing the same document |
| `multi_role.rs` | Reader/writer role grants and enforcement |
| `node_access.rs` | Node-level access control |
| `revoke_lifecycle.rs` | Grant → revoke → re-grant lifecycle |
| `negative.rs` | Unauthorized access denial, _commits ACP, dump auth, anonymous create, NAC enforcement |
| `audit.rs` | CID time-travel ACP bypass, policy transition boundary |
| `transaction_rollback.rs` | ACP visibility rollback on discarded transactions |
| `xarchive_access_matrix.rs` | Cross-archive access matrix |

The Rust ACP suite now covers the original Go DAC families for `add_policy`, `link_collection`, `register_and_{read,update,delete}`, `count`, `avg`, `relation_objects`, `relationship` and `index`, plus Rust-only regression coverage for audit findings and transactional ACP behavior. The `dac/p2p` lifecycle cases (`add`, `update`, `delete`, `subscribe`, `replicator`) and the P2P merge-denial tests ran on libp2p and were deleted with it in #3415; they come back as testo tests on pinc in #3411.

The remaining Go `dac/p2p` relationship-propagation families are not local-ACP parity gaps anymore:
- `replicator_with_doc_actor_relationship`
- `subscribe_with_doc_actor_relationship`

Their Rust home was the Vera-backed iroh DAC suite, which #3415 deleted with the iroh transport. They come back as testo tests on pinc with the rest of the P2P cases in #3411; like the iroh suite, they need `verad` in the test environment, so they are tracked separately from the local-ACP suite.

The corresponding local-ACP product gap is tracked in issue `#772`: local ACP does not currently replicate document-actor relationship tuples across peers. The P2P negative tests that asserted that non-replication were deleted with libp2p in #3415 and return in #3411.

### Ignored

| Test | Reason |
|------|--------|
| `go_commits_acp_denied` | Go does not filter `_commits` queries by ACP (upstream bug) |
| `go_cid_time_travel_acp_bypass` | Go does not have the CID time-travel ACP fix |
