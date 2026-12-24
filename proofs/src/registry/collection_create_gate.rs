use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (the collection create gate, #3490)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A create in a collection with a policy is an operation of the
        // policy's relationship log, recorded and judged in the create's own
        // transaction; the judgement watches withdrawals, so a revocation
        // that commits first makes the create run again. A create with no
        // caller identity is the node's and is judged as any other.
        family: "Collection create gate",
        name: "INV_NoSquat / INV_EveryCreateHasACreator: whoever holds a document's ID held the right to create when its create committed, and every create has a creator, the caller or the node",
        axis: Tla,
        anchor: "crates/database/db/src/write/create.rs record_create; crates/database/db/src/access/relationships/create.rs DB::record_create; crates/database/db/src/access/relationships/judge.rs judge; crates/database/db/src/write/autocommit/helpers.rs register_created_doc",
        model_ref: "MC_CreateGate_{Green_Local,Red_LocalUngated,Red_UnwatchedWithdrawal,Red_AnonymousUnbound}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/create_gate/local_gate.rs a_refused_create_stores_nothing_and_an_admitted_one_takes_its_id, an_anonymous_create_is_the_nodes_and_is_judged_as_the_nodes",
    },
    Property {
        // The operations one request writes form a chain: the first on the
        // heads its transaction read, each later one after the request of the
        // one before it, signed by a wave in chain order outside any
        // transaction, with every form kept in the memo so a retried attempt
        // signs nothing twice.
        family: "Collection create gate",
        name: "INV_EarlierLinkSeen / INV_Chain / INV_OneHeadPerRequest / INV_SignedOnce / INV_LaterLinkRefused / LIVE_Ends: a create may link to a document created earlier in the same request and never to one created after it, the request's operations form one chain with one head, and nothing is signed twice",
        axis: Tla,
        anchor: "crates/database/db/src/access/relationships/chain.rs request, Wave::ready, Wave::sign; crates/database/db/src/access/relationships/create.rs DB::record_create",
        model_ref: "MC_RequestChain_{Green,Green_Backward,Red_NoChain,Red_NoMemo}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
