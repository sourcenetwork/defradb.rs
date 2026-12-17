#[allow(dead_code)]
mod common;

#[path = "integration/datetime_array_tests.rs"]
mod datetime_array_tests;
#[path = "integration/doc_id_tests.rs"]
mod doc_id_tests;
#[path = "integration/document_tests.rs"]
mod document_tests;
#[path = "integration/encoding_tests.rs"]
mod encoding_tests;
#[path = "integration/field_tests.rs"]
mod field_tests;
#[path = "integration/float32_tests.rs"]
mod float32_tests;
#[path = "integration/json_leaf_tests.rs"]
mod json_leaf_tests;
#[path = "integration/json_path_tests.rs"]
mod json_path_tests;
#[path = "integration/json_traverse_tests.rs"]
mod json_traverse_tests;
#[path = "integration/normal_tests.rs"]
mod normal_tests;
#[path = "integration/rfc3339_leap_seconds.rs"]
mod rfc3339_leap_seconds;
#[path = "integration/value_tests.rs"]
mod value_tests;
