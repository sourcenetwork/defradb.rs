mod add {
    mod constraints {
        mod size_constraint;
    }
    mod crdt {
        mod pcounter;
        mod pncounter;
    }
    mod embeddings {
        mod embedding;
    }
    mod field_kinds {
        mod field_kind_blob;
        mod field_kind_bool;
        mod field_kind_date_time;
        mod field_kind_float;
        mod field_kind_int;
        mod field_kind_json;
        mod field_kind_string;
        mod typed_nillable_arrays;
        mod one_to_many {
            mod with_alias;
            mod with_simple;
        }
        mod one_to_one {
            mod with_alias;
            mod with_null_value;
            mod with_simple;
        }
        mod one_to_one_to_one {
            mod with_txn;
        }
    }
    mod signed_duplicate;
    mod simple;
    mod simple_add_many;
    mod txn_discard;
    mod with_default_values;
    mod with_delete;
    mod with_null_input;
    mod with_null_value;
    mod with_variables;
    mod with_version;
}
mod branchable_batch;
mod delete_relation_filter;
mod doc_id_with_filter;
mod error_code;
mod float32_overflow;
mod json_depth;
mod delete {
    mod with_filter_unknown;
    mod field_kinds {
        mod one_to_many {
            mod with_show_deleted;
        }
        mod one_to_one_to_one {
            mod with_id;
            mod with_txn;
        }
    }
    mod simple;
    mod with_deleted_field;
    mod with_filter;
    mod with_filter_action;
    mod with_id;
    mod with_id_alias;
    mod with_id_txn;
    mod with_ids;
    mod with_ids_alias;
    mod with_ids_filter;
    mod with_ids_txn;
    mod with_ids_update_alias;
    mod with_null_input;
}
mod mix {
    mod delete_update;
    mod with_multiple_operations;
    mod with_txn;
}
mod purge;
mod save_many;
mod save_migrated;
mod special {
    mod invalid_operation;
}
mod truncate {
    mod docid;
    mod filter;
    mod simple;
    mod with_filter_unknown;
}
mod update {
    mod concurrent;
    mod with_filter_unknown;
    mod constraints {
        mod size_constraint;
    }
    mod crdt {
        mod counter_return;
        mod pcounter;
        mod pncounter;
        mod set;
        mod restart;
    }
    mod embeddings {
        mod embedding;
    }
    mod field_kinds {
        mod array_bool;
        mod array_float;
        mod array_int;
        mod array_nillable_bool;
        mod array_nillable_clear;
        mod array_nillable_float;
        mod array_nillable_int;
        mod array_nillable_string;
        mod array_string;
        mod blob;
        mod bool;
        mod date_time;
        mod date_time_required;
        mod float;
        mod int;
        mod json;
        mod one_to_many {
            mod graphql_alias;
            mod simple;
            mod with_alias;
        }
        mod one_to_one {
            mod with_alias;
            mod with_self_ref;
            mod with_simple;
        }
        mod register_native;
        mod register_values;
        mod string;
    }
    mod txn;
    mod underscored_collection;
    mod with_default_values;
    mod with_delete;
    mod with_filter;
    mod with_filter_action;
    mod with_id;
    mod with_id_and_version;
    mod with_ids;
    mod with_null_input;
}
mod upsert {
    mod after_soft_delete;
    mod counter_replication;
    mod date_time;
    mod simple;
    mod text;
    mod with_filter_unknown;
    mod write_validator;
}
