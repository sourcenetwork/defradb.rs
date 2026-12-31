use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A dagless collection keeps each document's current value only: no
        // commit blocks, heads or journals. Concurrent create, update,
        // increment and delete transactions run under optimistic snapshot
        // validation, and the stored DocID map, version, LWW field, counter
        // and index entry must agree afterward. The red configs turn off one
        // guard each: the priority an update writes above, the validated old
        // value of an indexed field, the map and version reads,
        // the create's map read, the DocID map removal on delete, and the
        // old index entry removal.
        family: "Dagless collections",
        name: "INV_LastWriterWins / INV_NoLostIncrement / INV_NoGhost / INV_IndexMatches / INV_AtMostOne: a dagless document keeps the value of an update over every write that update saw, every committed increment, no data without its DocID map entry, exactly one index entry for its indexed field's current value, and one live document per DocID",
        axis: Tla,
        anchor: "crates/database/db/src/write/dagless.rs load_update_heads, identify, changed; crates/database/db/src/collection/index.rs delete_with_indexes_checked; crates/database/db/src/collection/crud.rs read_stored_hint; crates/database/db/src/collection/value.rs merge_local_document_value; crates/database/db/src/docid/map.rs set_canonical_doc_id, delete_doc_id_mappings; crates/database/db/src/write/autocommit/helpers.rs register_created_doc",
        model_ref: "MC_DaglessDocument_{Green,Green_Unindexed,Red_ReadPriority,Red_ValidateOldValue,Red_ValidateVersion,Red_ValidateCreate,Red_RemoveMaps,Red_MoveIndex,Red_Recreate}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
