use document::NormalValue;
use schema::CollectionVersion;

use crate::planner::IndexScanType;

#[derive(Clone, Copy, Debug)]
pub(crate) enum FkLookup {
    Simple,
    Composite,
}

impl FkLookup {
    pub(crate) fn for_index(collection: &CollectionVersion, name: &str) -> Self {
        if collection
            .indexes
            .iter()
            .any(|index| index.name == name && index.fields.len() > 1)
        {
            Self::Composite
        } else {
            Self::Simple
        }
    }

    pub(crate) fn scan(self, values: Vec<NormalValue>) -> IndexScanType {
        // Exact scans apply the page bound but require a complete key.
        if matches!(self, Self::Simple) && values.len() == 1 {
            IndexScanType::ExactMatch { values }
        } else {
            IndexScanType::InScan {
                values,
                suffix_values: Vec::new(),
            }
        }
    }
}
