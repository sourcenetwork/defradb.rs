use identity::Did;

/// The owner of a known live document visible to this transaction's actor.
/// `None` cannot establish ownership, absence or inventory completeness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOwnerObservation {
    pub doc_id: String,
    /// The normal read path returned this live document for the chosen actor.
    /// False does not distinguish absence from read denial. True does not
    /// establish registered ownership or authorize any related document.
    pub visible: bool,
    pub owner: Option<Did>,
}

/// Bound one transaction-owner lookup independently of document contents.
pub const MAX_OWNER_OBSERVATIONS: usize = 64;

/// The access decision returned for a caller-supplied document ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentAccessDecision {
    /// The requested permission check succeeded.
    Visible,
    /// A live document failed the check, and the actor can inspect existence.
    Denied,
    /// No live row exists in the transaction snapshot of the local write
    /// authority. This applies only when the trusted host knows that writes
    /// for this ID must originate on this database.
    NotFound,
    /// Access or existence could not be established for this actor.
    Unknown,
}

/// Which independent authorization path the native caller requests.
#[derive(Debug, Clone)]
pub enum DocumentAccessMode {
    /// Apply the principal's node read gate and the actor's ordinary read gates.
    DelegatedRead,
    /// Evaluate ordinary document access, including the provider's registration
    /// and pending-revocation gates, plus the actor's active node permission.
    Document {
        permission: acp::DocumentPermission,
        node_permission: acp::nac::NodePermission,
    },
    /// Use this only when the trusted host knows this database is the write
    /// authority for every requested ID. The actor must hold the active node
    /// DAC bypass permission to receive a definitive absence result. The
    /// requested permission is still checked with DAC enabled.
    AuthoritativeDocument {
        permission: acp::DocumentPermission,
        node_permission: acp::nac::NodePermission,
    },
    /// Evaluate a named document capability and the actor's active node permission.
    Named {
        permission: String,
        node_permission: acp::nac::NodePermission,
    },
}
