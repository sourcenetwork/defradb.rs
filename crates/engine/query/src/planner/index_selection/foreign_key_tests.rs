use super::IndexScanType;
use document::NormalValue;

#[test]
fn a_leading_lookup_keeps_the_bound_foreign_key() {
    let key = NormalValue::String("parent-id".to_string());
    for fields in [1, 2, 3] {
        match IndexScanType::leading_value(fields, key.clone()) {
            IndexScanType::ExactMatch { values } => {
                assert_eq!(fields, 1);
                assert_eq!(values, vec![key.clone()]);
            }
            IndexScanType::PrefixScan {
                prefix_values,
                reverse,
            } => {
                assert!(fields > 1);
                assert_eq!(prefix_values, vec![key.clone()]);
                assert!(!reverse);
            }
            other => panic!("unexpected foreign-key lookup: {other:?}"),
        }
    }
}
