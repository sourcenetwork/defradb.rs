# backup/ — Dump and purge tests

```
cargo test -p integration-test --test legacy -- backup::
```

## Files

| File | Tests | What it covers |
|------|-------|----------------|
| `dump.rs` | 2 | Database dump endpoint (requires dev mode) |
| `purge.rs` | 4 | Purge in dev mode succeeds, purge without dev mode fails |

**5 active tests, 1 ignored.**

### Ignored

- `go_dump` — Go's dump endpoint has a CID parsing bug ("invalid cid: trailing bytes in data buffer passed to cid Cast"). Rust dump works.
