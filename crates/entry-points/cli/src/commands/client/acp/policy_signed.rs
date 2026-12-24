//! Policy revisions the owner signs here, with the key `--identity` or
//! `--identity-name` gives, rather than the node: the record is the same
//! wherever it is submitted, so its policy has the same ID on every node,
//! and peers take it.

use std::path::PathBuf;

use clap::Args;
use db::access::dac::revision::{sign_genesis, sign_revision, SignedRevision, DEFAULT_NONCE};
use db::access::signed::Signer;
use serde_json::{json, Value};

use crate::commands::client::{get_data_from_args, raw_identity_from_key_bytes, ClientContext};
use crate::error::{Error, Result};

use super::document_ops::client;

/// The owner's key, from `--identity` or `--identity-name`.
fn owner_signer(ctx: &ClientContext, command: &str) -> Result<Signer> {
    let bytes = ctx.identity_key_bytes.as_deref().ok_or_else(|| {
        Error::MissingInput(format!(
            "{command} signs with the policy owner's key: pass --identity or --identity-name"
        ))
    })?;
    let identity = raw_identity_from_key_bytes("policy owner", bytes)?;
    Signer::from_identity(&identity).ok_or_else(|| {
        Error::InvalidIdentity("the policy owner's key type cannot sign records".to_owned())
    })
}

/// What `policy sign` prints: the record to submit, and what it will be.
fn printed(signed: &SignedRevision) -> Value {
    let body = &signed.revision.body;
    let mut value = json!({
        "Record": hex::encode(&signed.record),
        "PolicyID": signed.policy_id,
        "CID": signed.cid.to_string(),
        "Owner": body.owner,
    });
    if let Some(nonce) = &body.nonce {
        value["Nonce"] = json!(nonce);
    }
    if let Some(follows) = &body.follows {
        value["Follows"] = json!(follows.to_string());
    }
    value
}

/// Sign the genesis of `policy` with `nonce`, or the default one.
pub(super) fn signed_genesis(
    ctx: &ClientContext,
    command: &str,
    nonce: Option<&str>,
    policy: &str,
) -> Result<SignedRevision> {
    let signer = owner_signer(ctx, command)?;
    Ok(sign_genesis(
        &signer,
        nonce.unwrap_or(DEFAULT_NONCE),
        policy,
    )?)
}

/// Sign `policy` as a revision of `policy_id` following `follows`.
pub(super) fn signed_revision(
    ctx: &ClientContext,
    command: &str,
    policy_id: &str,
    follows: &str,
    policy: &str,
) -> Result<SignedRevision> {
    let signer = owner_signer(ctx, command)?;
    let follows = follows.parse().map_err(|e| Error::ParsingArgument {
        name: "--follows",
        reason: format!("{e}"),
    })?;
    Ok(sign_revision(&signer, policy_id, follows, policy)?)
}

/// Submit `signed` to the node and print the revision it stored.
pub(super) async fn submit(ctx: &ClientContext, record: &[u8]) -> Result<()> {
    let stored = client(ctx)?
        .acp_add_signed_policy(&hex::encode(record))
        .await?;
    println!("{}", serde_json::to_string_pretty(&stored)?);
    Ok(())
}

/// Arguments for `acp document policy sign`
#[derive(Args, Debug)]
pub struct AcpPolicySignArgs {
    /// The genesis's nonce. Defaults to empty, so the same key and the same
    /// text give the same policy ID on every node; name another to make a
    /// second policy from the same text
    #[arg(long)]
    pub nonce: Option<String>,

    /// Sign a later revision of this policy instead of a genesis (needs
    /// --follows)
    #[arg(long = "policyID")]
    pub policy_id: Option<String>,

    /// The revision a later revision follows
    #[arg(long)]
    pub follows: Option<String>,

    /// The policy text (YAML or JSON)
    #[arg(value_name = "POLICY")]
    pub policy: Option<String>,

    /// Read the policy text from a file
    #[arg(long, short = 'f', value_name = "FILE")]
    pub file: Option<PathBuf>,
}

impl AcpPolicySignArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let policy = get_data_from_args(&self.policy, &self.file)?;
        let signed = match (&self.policy_id, &self.follows) {
            (None, None) => signed_genesis(ctx, "policy sign", self.nonce.as_deref(), &policy)?,
            (Some(policy_id), Some(follows)) => {
                if self.nonce.is_some() {
                    return Err(Error::MissingInput(
                        "--nonce names a genesis's nonce; a later revision carries none".to_owned(),
                    ));
                }
                signed_revision(ctx, "policy sign", policy_id, follows, &policy)?
            }
            _ => {
                return Err(Error::MissingInput(
                    "a later revision needs both --policyID and --follows".to_owned(),
                ))
            }
        };
        println!("{}", serde_json::to_string_pretty(&printed(&signed))?);
        Ok(())
    }
}

/// Arguments for `acp document policy submit`
#[derive(Args, Debug)]
pub struct AcpPolicySubmitArgs {
    /// The signed record: what `policy sign` printed, or its "Record" hex
    #[arg(value_name = "RECORD")]
    pub record: Option<String>,

    /// Read the signed record from a file
    #[arg(long, short = 'f', value_name = "FILE")]
    pub file: Option<PathBuf>,
}

impl AcpPolicySubmitArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let text = get_data_from_args(&self.record, &self.file)?;
        let text = text.trim();
        let hex_text = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(object)) => object
                .get("Record")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    Error::MissingInput("the signed record names no \"Record\"".to_owned())
                })?,
            _ => text.to_owned(),
        };
        let record = hex::decode(hex_text.trim()).map_err(|e| Error::ParsingArgument {
            name: "RECORD",
            reason: format!("the signed policy record is not hex: {e}"),
        })?;
        submit(ctx, &record).await
    }
}
