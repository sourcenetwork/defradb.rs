use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "storage";

const WITNESS: &str = "tools/integration-test/tests/testo/txn/iterator_close.rs only_open_iterators_prevent_commit";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Regolith iterator ownership",
        name: "INV_Owners / INV_Commit",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/iterator.rs RegolithIterator::close; crates/engine/storage/src/backends/regolith/transaction.rs RegolithTxn::commit",
        model_ref: "RegolithIteratorClose.tla; MC_RegolithIteratorClose_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Regolith iterator ownership",
        name: "release / sole_owner",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/iterator.rs RegolithIterator::close",
        model_ref: "RegolithIteratorClose (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
