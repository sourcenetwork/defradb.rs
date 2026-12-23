//! Access Control Policy (ACP) for DefraDB
//!
//! Document access control (DAC) and node access control (NAC). NAC and the
//! local DAC are evaluated by the `zanzibar` engine over relationship tuples.
//!
//! # Architecture
//!
//! - `DocumentACP` trait: the document-scope interface (register, check, share, revoke)
//! - `ZanzibarDocumentACP`: the node's local DAC, with its tuples in the node's store
//! - `LocalDocumentACP`: a DAC over an `AcpStore` such as `MemoryAcpStore`, for tests
//! - `nac`: the node's NAC policy and its lifecycle
//! - `policy_yaml`: parses and checks a DAC policy before it is stored
//!
//! # Public vs Registered Documents
//!
//! - Document created without an identity: public, anyone can access it
//! - Document created with an identity: registered, its creator is the owner,
//!   and the policy decides who else may read, update or delete it
//!
//! # Policy rules
//!
//! - `owner` is reserved: every resource gets an `owner` relation, and a policy
//!   that declares one is refused (``'owner` is a reserved relation name``)
//! - The owner holds every permission: each expression is joined to `owner`
//!   by union, an empty expression grants the owner alone, and an expression
//!   may not name the resource's own `owner` (``permission cannot reference
//!   `owner` relation``); `parent->owner` is accepted
//! - Under `spec: defra` every resource needs `read`, `update` and `delete`,
//!   the permissions a collection's resource needs; it changes no permission
//! - Expressions use `+` (union), `-` (difference), `&` (intersection) and
//!   `relation->permission` (follow `relation` to the object it names and
//!   check `permission` there), with equal precedence, left to right, and
//!   parentheses to group: the grammar of acp_core's `PermissionExpr.g4`
//! - A resource a collection links must have `read`, `update` and `delete`
//!   permissions; `finalize` is optional, and `read` is joined to `update`
//!   and `finalize`, so whoever may write or finalize may read
//! - A policy's management must be a hierarchy, and the relations that carry
//!   finality must be owner-only (`policy_shape`)

mod auth_error;
pub mod create_decision;
mod dac;
mod derived_relationship;
pub mod error;
mod identity;
mod local;
pub mod nac;
mod permission;
mod policy_cache;
mod policy_lookup;
mod policy_revision;
pub mod projection;
// Both persistent stores require `S: Store + Send + Sync`, which the wasm
// LevelDB store cannot satisfy, so they are native-only.
#[cfg(not(target_arch = "wasm32"))]
mod persistent;
pub mod policy_shape;
pub mod policy_text;
pub mod policy_yaml;
pub mod read_access;
mod relation;
mod relationship_info;
mod store;
mod target_subject;
mod validation;
pub mod zanzibar;

pub use auth_error::normalize_auth_error;
pub use create_decision::{authorize_create, authorize_create_through, CreateCheck};
pub use dac::{ActorRelationshipObservation, DocumentACP, DocumentRelationship};
pub use derived_relationship::DerivedRelationship;
pub use error::{Error, Result};
pub use identity::Identity;
pub use local::{LocalDocumentACP, MemoryAcpStore};
pub use permission::DocumentPermission;
#[cfg(not(target_arch = "wasm32"))]
pub use persistent::PersistentAcpStore;
pub use policy_lookup::{PolicyLookup, StorePolicies};
pub use policy_revision::{PolicyRevisionInfo, RevisionState};
pub use read_access::{check_doc_read_access, DirectChecker, DocAccess, ObjectAccessChecker};
pub use relation::{
    RelationTuple, DELETER_RELATION, OWNER_RELATION, READER_RELATION, UPDATER_RELATION,
};
pub use relationship_info::{
    CollectionBumpInfo, ObjectOwner, OperationState, RelationshipOperationInfo, RelationshipView,
    WaitingOperationInfo,
};
pub use store::AcpStore;
pub use target_subject::parse_target_subject;
pub use validation::{
    validate_relation_binding, validate_resource_interface, REQUIRED_DOCUMENT_PERMISSIONS,
};

// Re-export key zanzibar engine types from the standalone zanzibar crate
pub use zanzibar::PersistentZanzibarStore;
pub use zanzibar::ZanzibarDocumentACP;

pub use ::zanzibar::store::{ScopeAttempt, ScopeOutcome, ScopeValue};
pub use ::zanzibar::{
    EvaluationStep, EvaluationTrace, MemoryZanzibarStore, PermissionCheckRequest, PermissionEngine,
    PermissionExplanation, Policy, Relation, RelationExpression, Relationship, Resource,
    StepResult, StorePolicyOptions, Subject, SubjectRestriction, ZanzibarStore,
};

// Re-export NAC types
pub use nac::{
    create_node_policy, is_valid_nac_relation, validate_node_policy, NacStatus, NodeACP,
    NodeAcpOperations, NodePermission, ADMIN_RELATION as NAC_ADMIN_RELATION, NODE_OBJECT_ID,
    NODE_POLICY_ID, NODE_RESOURCE_NAME, OWNER_RELATION as NAC_OWNER_RELATION, VALID_NAC_RELATIONS,
};
