//! Which role a node takes for a view when a build starts
//! (`defra.view.sync.view_only.role`, `proofs/tla/ViewRoleChange.tla`): it
//! maintains the view when every collection the view's query reads, through
//! relations and the collections a filter or an aggregate reaches, exists on
//! it; otherwise it is a view-only peer, and the build is a switch.
//!
//! The decision reads only the view's stored select and the definitions of
//! the collections the node holds, never a source document.

use schema::CollectionVersion;

use crate::error::{Error, Result};
use crate::reach::Reach;

/// What a node does for a view whose build starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewRole {
    /// The node holds every collection the view reads and rebuilds the view
    /// from the source documents it holds.
    #[default]
    Maintains,
    /// The node lacks a collection the view reads: it serves output pulled
    /// from peers, and its builds are switches.
    ViewOnly,
}

/// The role this node takes for `view`, given `held`, the collection versions
/// that resolve its query: the active versions bound to a registered name.
pub fn view_role(view: &CollectionVersion, held: &[CollectionVersion]) -> Result<ViewRole> {
    let source = view
        .query
        .as_ref()
        .ok_or_else(|| Error::NotAView(view.name.clone()))?;
    Ok(match Reach::of(&source.query, held).missing {
        false => ViewRole::Maintains,
        true => ViewRole::ViewOnly,
    })
}
