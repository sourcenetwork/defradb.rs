mod add_one_one_data;
mod one_one;
mod aggregates {
    mod inline_array;
    mod simple;
    mod top_level;
}
mod branchable_directive;
mod builtin_type_names;
mod client;
mod introspection_golden;
mod client_introspection {
    mod one_many;
    mod simple;
}
mod comment;
mod counter_patch;
mod crdt_byte;
mod crdt_type;
mod datetime_default;
mod describe_string_kind;
mod duplicate_relation_name;
mod field_type_forms;
mod filter;
mod get_collection_version;
mod group;
mod if_missing;
mod input_type;
mod local_blocks;
mod local_directive;
mod migrations {
    mod add_lens;
    mod identity_settlement;
    mod query {
        mod simple;
        mod with_collection_branch;
        mod with_concurrent_update;
        mod with_date_time;
        mod with_doc_id;
        mod with_filter;
        mod with_incremental_migrations;
        mod with_index;
        mod with_inverse;
        mod with_p2p;
        mod with_p2p_collection_branch;
        mod with_p2p_no_write_back;
        mod with_restart;
        mod with_set_default;
        mod with_several_collections;
        mod with_txn;
        mod with_txn_concurrent_read;
        mod with_unique_index;
        mod with_update;
    }
    mod simple;
    mod with_txn;
}
mod names;
mod nan_canonical;
mod nil_type;
mod one_many;
mod one_one_many_self_ref;
mod patch_migration_numeric_fidelity;
mod patch_migration_presence;
mod prepared_path_lens;
mod similarity;
mod simple;
mod type_explicit_fields;
mod updates {
    mod add {
        mod branchable;
        mod collections;
        mod embeddings;
        mod field {
            mod add;
            mod add_update;
            mod constraint {
                mod size;
            }
            mod crdt {
                mod composite;
                mod invalid;
                mod lww;
                mod none;
                mod object_bool;
                mod pcounter;
                mod pncounter;
                mod string_typ;
            }
            mod kind {
                mod blob;
                mod bool;
                mod bool_array;
                mod bool_nil_array;
                mod datetime;
                mod doc_id;
                mod float;
                mod float32;
                mod float32_array;
                mod float32_nil_array;
                mod float_array;
                mod float_nil_array;
                mod foreign_object;
                mod foreign_object_array;
                mod int;
                mod int_array;
                mod int_nil_array;
                mod invalid;
                mod json;
                mod none;
                mod string;
                mod string_array;
                mod string_nil_array;
            }
            mod simple;
            mod stored_relation;
            mod with_filter;
            mod with_index_sub;
            mod with_introspection;
            mod with_relation;
        }
        mod inactive_version;
        mod simple;
    }
    mod copy {
        mod field {
            mod existing;
            mod simple;
            mod with_introspection;
        }
        mod name;
        mod simple;
    }
    mod move_ {
        mod field {
            mod simple;
        }
        mod name;
        mod simple;
    }
    mod remove {
        mod col_source_transform;
        mod collections;
        mod collections_txn;
        mod contraints;
        mod embeddings;
        mod fields {
            mod simple;
        }
        mod name;
        mod policy;
        mod removed_transform_reindex;
        mod version_id;
        mod view_txn;
    }
    mod replace {
        mod branchable;
        mod col_source_source_id;
        mod col_source_transform;
        mod contraints;
        mod embeddings;
        mod field {
            mod mutation;
            mod simple;
        }
        mod fields;
        mod id;
        mod inactive_version_transform;
        mod indexes;
        mod is_active;
        mod is_active_txn;
        mod is_active_with_transform;
        mod materialized;
        mod name;
        mod name_one_many;
        mod policy;
        mod query_source_query;
        mod query_source_transform;
        mod root_id;
        mod simple;
        mod sources;
        mod view_policy;
    }
    mod test {
        mod add_field;
        mod field {
            mod simple;
        }
        mod name;
    }
    mod inactive_branch;
    mod replacement_patch;
    mod transaction_branch_ids;
    mod with_version_branch;
}
mod vector_embedding;
mod with_default_fields;
mod with_inline_array;
mod with_update_set_default;
