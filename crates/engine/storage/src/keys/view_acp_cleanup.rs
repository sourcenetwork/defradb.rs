use crate::corekv::Key;

const SEQUENCE: &str = "/view-acp/cleanup-generation";

/// Engine-owned allocation sequence for external view ACP cleanup generations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewAcpCleanupSequenceKey;

impl Key for ViewAcpCleanupSequenceKey {
    fn bytes(&self) -> Vec<u8> {
        SEQUENCE.as_bytes().to_vec()
    }

    fn to_string(&self) -> String {
        SEQUENCE.to_owned()
    }
}
