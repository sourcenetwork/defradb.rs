//! Access-control adapters: node access, NAC guards, DAC policies and KMS
//! wiring.

pub(crate) mod authorship;
pub mod dac;
pub mod documents;
pub mod exchange;
pub mod kms;
pub(crate) mod nac;
pub mod nac_ops;
pub mod node;
pub mod relationships;
pub mod signed;
