# Replication

Documents replicate as blocks, over pinc. Go DefraDB nodes speak libp2p, so a Go node
and a Rust node cannot connect and do not replicate with each other: a network is all
Rust nodes or all Go nodes. This
part covers the transports, the push/pull mechanisms, and the discovery and admission
machinery around them.

- [Transports and the peer](transports.md): pinc, the endpoint task, hubs and topics,
  the peer identity.
- [Push and pull](sync.md): PushLog gossip, doc sync, DAG fetching, CAR transfer,
  and how merges run on the pool.
- [Providers, admission, budgets](providers.md): peer records and exchange, allowlists,
  inbound budgets, backpressure.
