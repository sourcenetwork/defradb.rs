//! What a check of node permissions in order decided.

use super::permission::NodePermission;

/// The outcome of checking an ordered list of node permissions in one
/// evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeDecision {
    /// The identity holds every permission.
    Granted,
    /// The first permission, in order, the identity does not hold.
    Refused(NodePermission),
}

impl NodeDecision {
    /// Whether every permission is held.
    pub fn is_granted(self) -> bool {
        self == Self::Granted
    }

    /// The decision `outcomes`, one per permission of `permissions` checked
    /// in order, make: the first refusal or failure. A permission left
    /// without an outcome is refused.
    pub fn from_outcomes<Error, Outcomes>(
        permissions: &[NodePermission],
        outcomes: Outcomes,
    ) -> Result<Self, Error>
    where
        Outcomes: IntoIterator<Item = Result<bool, Error>>,
    {
        let mut outcomes = outcomes.into_iter();
        for &permission in permissions {
            if !outcomes.next().transpose()?.unwrap_or(false) {
                return Ok(Self::Refused(permission));
            }
        }
        Ok(Self::Granted)
    }
}
