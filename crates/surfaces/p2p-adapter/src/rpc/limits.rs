//! What an operator bounds a peer by over the P2P RPC. The settings with a
//! total of their own (calls, streams, transactions, signing sessions and
//! backups) are limits for each peer; the total over all peers is fixed, and a
//! limit for one peer above it could never be reached, so it is refused.
//! `proofs/tla/P2pRpcStreamCaps.tla` and `proofs/tla/P2pRpcTransactions.tla`
//! specify the caps these values set.

use defra_pinc::DefraProtocol;

/// The most client-signing sessions all peers together may run: the HTTP
/// surface's.
pub const SIGNING_IN_ALL: usize = 32;

/// The most block exports, imports and store backup creates all peers together
/// may run at once.
pub const BACKUPS_IN_ALL: usize = 8;

/// The most items one call may list unless the operator says otherwise.
pub const DEFAULT_MAX_LIST_ITEMS: usize = 10_000;

/// The most bytes the parent chain of a peer's incremental export may spool when
/// `api.max_backup_size` sets no bound: 16 GiB. HTTP exports keep their own.
pub const DEFAULT_CHAIN_SPOOL_BYTES: u64 = 16 << 30;

/// The most client-signing sessions one peer may run unless the operator says
/// otherwise.
pub const DEFAULT_SIGNING_PER_PEER: usize = 4;

/// The most backups one peer may run at once unless the operator says
/// otherwise.
pub const DEFAULT_BACKUPS_PER_PEER: usize = 2;

/// The settings that bound what a peer may use of the node's API over P2P.
/// [`Default`] is what a node enforces when nobody sets anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcLimits {
    /// The most calls (`/defra/rpc/0.1`) one peer may have running.
    pub calls_per_peer: usize,
    /// The most long-lived streams (`/defra/rpc-stream/0.1`) one peer may
    /// hold open.
    pub streams_per_peer: usize,
    /// The most transactions one peer may have open.
    pub transactions_per_peer: usize,
    /// The most client-signing sessions one peer may run.
    pub signing_per_peer: usize,
    /// The most block exports, imports and store backup creates one peer may
    /// run at once.
    pub backups_per_peer: usize,
    /// The most items one call may list.
    pub max_list_items: usize,
    /// The most bytes the parent chain of a peer's incremental export may spool
    /// on this node when `api.max_backup_size` sets none. Not a `net` setting:
    /// the node keeps 16 GiB, and an embedder or a test may lower it.
    pub chain_spool_bytes: u64,
}

impl Default for RpcLimits {
    fn default() -> Self {
        Self {
            calls_per_peer: DefraProtocol::Rpc.default_max_streams_per_peer(),
            streams_per_peer: DefraProtocol::RpcStream.default_max_streams_per_peer(),
            transactions_per_peer: db::DEFAULT_PEER_TRANSACTIONS,
            signing_per_peer: DEFAULT_SIGNING_PER_PEER,
            backups_per_peer: DEFAULT_BACKUPS_PER_PEER,
            max_list_items: DEFAULT_MAX_LIST_ITEMS,
            chain_spool_bytes: DEFAULT_CHAIN_SPOOL_BYTES,
        }
    }
}

/// Why settings are not limits a node can run with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcLimitsError {
    /// A zero is refused, not read as no limit: no peer could use the API.
    #[error("{key} is 0: it must be at least 1, and 0 does not mean no limit")]
    Zero { key: &'static str },
    /// A limit for one peer above the total for all peers together.
    #[error("{key} is {value}, above the {total} {what} all peers together may have at once")]
    AboveTotal {
        key: &'static str,
        value: usize,
        total: usize,
        what: &'static str,
    },
}

impl RpcLimits {
    /// Refuses a zero, and a limit for one peer above the total for all
    /// peers, naming the setting and the total.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "settings a node cannot run with, refused by name before it starts, which is no operation's error"
        )
    )]
    pub fn validate(&self) -> Result<(), RpcLimitsError> {
        let per_peer = [
            (
                "p2p_rpc_max_calls_per_peer",
                self.calls_per_peer,
                DefraProtocol::Rpc.max_streams_in_all(),
                "calls",
            ),
            (
                "p2p_rpc_max_streams_per_peer",
                self.streams_per_peer,
                DefraProtocol::RpcStream.max_streams_in_all(),
                "streams",
            ),
            (
                "p2p_rpc_max_transactions_per_peer",
                self.transactions_per_peer,
                db::PEER_TRANSACTIONS_IN_ALL,
                "transactions",
            ),
            (
                "p2p_rpc_max_signing_per_peer",
                self.signing_per_peer,
                SIGNING_IN_ALL,
                "signing sessions",
            ),
            (
                "p2p_rpc_max_backups_per_peer",
                self.backups_per_peer,
                BACKUPS_IN_ALL,
                "backups",
            ),
        ];
        for (key, value, total, what) in per_peer {
            match value {
                0 => return Err(RpcLimitsError::Zero { key }),
                value if value > total => {
                    return Err(RpcLimitsError::AboveTotal {
                        key,
                        value,
                        total,
                        what,
                    })
                }
                _ => {}
            }
        }
        if self.max_list_items == 0 {
            return Err(RpcLimitsError::Zero {
                key: "p2p_rpc_max_list_items",
            });
        }
        match self.chain_spool_bytes {
            0 => Err(RpcLimitsError::Zero {
                key: "chain_spool_bytes",
            }),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sets one limit to a value.
    type Set = fn(&mut RpcLimits, usize);

    /// Sets one limit to zero.
    type Zero = fn(&mut RpcLimits);

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
    fn the_defaults_are_what_a_node_enforced_before_they_were_settings() {
        let limits = RpcLimits::default();
        assert_eq!(
            limits,
            RpcLimits {
                calls_per_peer: 32,
                streams_per_peer: 16,
                transactions_per_peer: 32,
                signing_per_peer: 4,
                backups_per_peer: 2,
                max_list_items: 10_000,
                chain_spool_bytes: 16 << 30,
            }
        );
        assert_eq!(limits.validate(), Ok(()));
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
    fn a_zero_is_refused_by_name_and_is_no_way_to_say_no_limit() {
        let zeroed: [(&str, Zero); 7] = [
            ("p2p_rpc_max_calls_per_peer", |l| l.calls_per_peer = 0),
            ("p2p_rpc_max_streams_per_peer", |l| l.streams_per_peer = 0),
            ("p2p_rpc_max_transactions_per_peer", |l| {
                l.transactions_per_peer = 0
            }),
            ("p2p_rpc_max_signing_per_peer", |l| l.signing_per_peer = 0),
            ("p2p_rpc_max_backups_per_peer", |l| l.backups_per_peer = 0),
            ("p2p_rpc_max_list_items", |l| l.max_list_items = 0),
            ("chain_spool_bytes", |l| l.chain_spool_bytes = 0),
        ];
        for (key, zero) in zeroed {
            let mut limits = RpcLimits::default();
            zero(&mut limits);
            assert_eq!(
                limits.validate().unwrap_err().to_string(),
                format!("{key} is 0: it must be at least 1, and 0 does not mean no limit")
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
    fn a_limit_for_one_peer_above_the_total_for_all_names_both() {
        let above: [(&str, usize, &str, Set); 5] = [
            ("p2p_rpc_max_calls_per_peer", 1024, "calls", |l, n| {
                l.calls_per_peer = n
            }),
            ("p2p_rpc_max_streams_per_peer", 1024, "streams", |l, n| {
                l.streams_per_peer = n
            }),
            (
                "p2p_rpc_max_transactions_per_peer",
                1024,
                "transactions",
                |l, n| l.transactions_per_peer = n,
            ),
            (
                "p2p_rpc_max_signing_per_peer",
                32,
                "signing sessions",
                |l, n| l.signing_per_peer = n,
            ),
            ("p2p_rpc_max_backups_per_peer", 8, "backups", |l, n| {
                l.backups_per_peer = n
            }),
        ];
        for (key, total, what, set) in above {
            let mut limits = RpcLimits::default();
            set(&mut limits, total);
            assert_eq!(limits.validate(), Ok(()), "{key} at its total");
            set(&mut limits, total + 1);
            assert_eq!(
                limits.validate().unwrap_err().to_string(),
                format!(
                    "{key} is {}, above the {total} {what} all peers together may have at once",
                    total + 1
                )
            );
        }
    }
}
