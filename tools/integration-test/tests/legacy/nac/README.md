# nac/ — Named Access Control tests

```
cargo test -p integration-test --test legacy -- nac::
```

## Files

| File | Tests | What it covers |
|------|-------|----------------|
| `core_operations.rs` | 2 | NAC policy add, resource creation with identity |
| `operations.rs` | 2 | NAC CRUD operations under policy |
| `document_acp.rs` | 2 | Document-level ACP enforcement with NAC |
| `relation_admin.rs` | 2 | Admin relation management |
| `cross_compartment_isolation.rs` | 2 | Cross-compartment access isolation |
| `policy_evolution.rs` | 2 | Policy updates and evolution |

**14 tests, 0 ignored.** All pass on both Go and Rust nodes. The NAC-with-P2P-replication tests ran on libp2p and were deleted with it in #3415; #3411 brings them back on pinc.
