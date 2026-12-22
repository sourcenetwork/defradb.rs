//! The permissions that govern where a document goes, what they are when a
//! policy does not name them, and which permissions imply which.
//!
//! Both rules are applied when a permission is evaluated: a policy's text is
//! never rewritten, so a policy written before `share` and `decrypt` existed
//! keeps its genesis and its ID, and behaves as before.

use crate::{FINALIZE, WRITE};

/// The permission whose holders a node answers about a document.
pub const READ: &str = "read";

/// The permission whose holders, nodes, may be sent a document's blocks.
pub const SHARE: &str = "share";

/// The permission whose holders, nodes, may be handed a document's key.
pub const DECRYPT: &str = "decrypt";

/// The permission a resource that does not name `permission` gives it as:
/// `share` and `decrypt` are held as `read` is.
pub fn default_of(permission: &str) -> Option<&'static str> {
    match permission {
        SHARE | DECRYPT => Some(READ),
        _ => None,
    }
}

/// The permissions whose holders hold `permission` too, whatever its
/// expression says: `update` and `finalize` imply `read`; `update`, and
/// `read` while every identity is a node's, imply `decrypt`; `decrypt` and
/// `finalize` imply `share`. So whoever works on a document's content or
/// blocks may be sent them.
pub fn implied_by(permission: &str) -> &'static [&'static str] {
    match permission {
        READ => &IMPLIED_BY_READ,
        DECRYPT => &[WRITE, READ],
        SHARE => &[DECRYPT, FINALIZE],
        _ => &[],
    }
}

/// The permissions that imply `read`.
pub const IMPLIED_BY_READ: [&str; 2] = [WRITE, FINALIZE];
