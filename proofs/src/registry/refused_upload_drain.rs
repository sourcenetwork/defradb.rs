use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Refused upload drain",
        name: "A client that sends its whole upload keeps the refusal, and one that does not loses it only to a bound",
        axis: Axis::Tla,
        anchor: "crates/surfaces/http/src/unread_upload.rs drained_when_left, Unread::drop, drain; crates/surfaces/http/src/server.rs Server::router",
        model_ref: "MC_RefusedUploadDrain_{Green,Red_NoDrain}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
    Property {
        family: "Refused upload drain",
        name: "A drain stops at its byte, idle or time bound or at shutdown",
        axis: Axis::Tla,
        anchor: "crates/surfaces/http/src/unread_upload.rs drain, DRAIN_BYTES, DRAIN_IDLE, DRAIN_TIME",
        model_ref: "MC_RefusedUploadDrain_{Green,Red_NoByteBound,Red_NoIdleBound,Red_NoTimeBound,Red_IgnoresShutdown}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
    Property {
        family: "Refused upload drain",
        name: "No more drains run at once than the cap",
        axis: Axis::Tla,
        anchor: "crates/surfaces/http/src/unread_upload.rs Drains::enter, Slot, MAX_DRAINS",
        model_ref: "MC_RefusedUploadDrain_{Green,Red_NoCap}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
    Property {
        family: "Refused upload drain",
        name: "A client that holds its body back with Expect: 100-continue is not asked for it by the drain",
        axis: Axis::Tla,
        anchor: "crates/surfaces/http/src/unread_upload.rs drained_when_left, Unread::drop",
        model_ref: "MC_RefusedUploadDrain_{Green,Red_NoExpectRule}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
];
