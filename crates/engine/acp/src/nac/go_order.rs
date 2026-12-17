//! The permissions one node operation is checked against, in Go's order.

use std::ops::Deref;

use super::permission::NodePermission;

/// [`NodePermission::go_order`]: one or two permissions, held inline so a
/// check allocates nothing. Dereferences to the ordered slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoOrder {
    permissions: [NodePermission; 2],
    len: usize,
}

impl GoOrder {
    pub(super) fn single(permission: NodePermission) -> Self {
        Self {
            permissions: [permission, permission],
            len: 1,
        }
    }

    pub(super) fn pair(first: NodePermission, second: NodePermission) -> Self {
        Self {
            permissions: [first, second],
            len: 2,
        }
    }
}

impl Deref for GoOrder {
    type Target = [NodePermission];

    fn deref(&self) -> &[NodePermission] {
        &self.permissions[..self.len]
    }
}

impl IntoIterator for GoOrder {
    type Item = NodePermission;
    type IntoIter = std::iter::Take<std::array::IntoIter<NodePermission, 2>>;

    fn into_iter(self) -> Self::IntoIter {
        self.permissions.into_iter().take(self.len)
    }
}
