//! The receive gate's verdict on a direct view push
//! (`defra.view.sync.push.refusal`, `ViewEligibilityRule`'s `receive`): the
//! refusals in the order the requirement gives them, the first that applies.

/// What the receiver knows of a pushed version when it decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrival {
    /// This node holds a definition of the view.
    pub held: bool,
    /// The view is eligible for sync here (`defra.view.sync.eligibility`).
    pub eligible_here: bool,
    /// This node maintains the view, and takes no other node's versions of it
    /// yet (`defra.view.sync.admission.maintained_refusal`).
    pub maintained_here: bool,
    /// The pushed definition is the one served or being built here.
    pub served_or_building: bool,
    /// The header, and every item the push carries, is valid.
    pub valid: bool,
}

/// What the receive gate answers a direct view push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Take it: store it, and admit it once its items are local.
    Take,
    /// `ViewNotSyncable`: the view is not eligible for sync here.
    NotSyncable,
    /// `ViewMaintainedHere`: this node maintains the view.
    MaintainedHere,
    /// `ViewDefinitionNotServed`: the view is not held here, or the pushed
    /// definition is neither served nor being built.
    NotServed,
    /// `ViewBlockInvalid`: the header or an item the push carries is invalid.
    Invalid,
}

impl Arrival {
    /// The verdict: a view not held is not served, whatever else applies;
    /// then not eligible, maintained here, not served or building, invalid.
    pub fn verdict(&self) -> Verdict {
        if !self.held {
            Verdict::NotServed
        } else if !self.eligible_here {
            Verdict::NotSyncable
        } else if self.maintained_here {
            Verdict::MaintainedHere
        } else if !self.served_or_building {
            Verdict::NotServed
        } else if !self.valid {
            Verdict::Invalid
        } else {
            Verdict::Take
        }
    }
}
