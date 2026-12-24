//! Document policy operations past adding a policy: its revisions, its
//! relationship log, moving a collection to a later revision, and stamping
//! a document.

use std::path::PathBuf;

use clap::Args;

use crate::commands::client::http_client::HttpClient;
use crate::commands::client::{get_data_from_args, ClientContext};
use crate::error::{Error, Result};

pub(super) fn client(ctx: &ClientContext) -> Result<HttpClient> {
    Ok(HttpClient::new(&ctx.url, &ctx.edge)?
        .with_auth_token(ctx.auth_token.clone())
        .with_verbose(ctx.verbose))
}

fn required<'a>(value: &'a Option<String>, flag: &str) -> Result<&'a str> {
    value
        .as_deref()
        .ok_or_else(|| Error::MissingInput(format!("{flag} is required")))
}

/// Arguments for `acp document policy publish`
#[derive(Args, Debug)]
pub struct AcpPolicyPublishArgs {
    /// The policy to publish a revision of
    #[arg(long = "policyID")]
    pub policy_id: Option<String>,

    /// The revision it follows; the current one when omitted
    #[arg(long)]
    pub follows: Option<String>,

    /// The revision's policy text (YAML or JSON)
    #[arg(value_name = "POLICY")]
    pub policy: Option<String>,

    /// Read the policy text from a file
    #[arg(long, short = 'f', value_name = "FILE")]
    pub file: Option<PathBuf>,

    /// Sign the revision here with the owner's key (--identity or
    /// --identity-name) instead of the node, so peers take it
    #[arg(long)]
    pub sign: bool,
}

impl AcpPolicyPublishArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let policy_id = required(&self.policy_id, "--policyID")?;
        let policy = get_data_from_args(&self.policy, &self.file)?;
        if self.sign {
            let follows = match &self.follows {
                Some(follows) => follows.clone(),
                None => client(ctx)?
                    .acp_policy_revisions(policy_id)
                    .await?
                    .into_iter()
                    .find(|revision| revision.state == acp::RevisionState::Current)
                    .map(|revision| revision.cid)
                    .ok_or_else(|| {
                        Error::MissingInput(format!(
                            "policy {policy_id} has no current revision on the node: pass --follows"
                        ))
                    })?,
            };
            let signed = super::policy_signed::signed_revision(
                ctx,
                "policy publish --sign",
                policy_id,
                &follows,
                &policy,
            )?;
            return super::policy_signed::submit(ctx, &signed.record).await;
        }
        let published = client(ctx)?
            .acp_publish_policy_revision(policy_id, self.follows.as_deref(), &policy)
            .await?;
        println!("{}", serde_json::to_string_pretty(&published)?);
        Ok(())
    }
}

/// Arguments for `acp document policy revisions` and `acp document operations`
#[derive(Args, Debug)]
pub struct AcpPolicyIdArgs {
    /// The policy
    #[arg(long = "policyID")]
    pub policy_id: Option<String>,
}

impl AcpPolicyIdArgs {
    pub async fn revisions(&self, ctx: &ClientContext) -> Result<()> {
        let policy_id = required(&self.policy_id, "--policyID")?;
        let revisions = client(ctx)?.acp_policy_revisions(policy_id).await?;
        println!("{}", serde_json::to_string_pretty(&revisions)?);
        Ok(())
    }

    pub async fn operations(&self, ctx: &ClientContext) -> Result<()> {
        let policy_id = required(&self.policy_id, "--policyID")?;
        let operations = client(ctx)?.acp_relationship_operations(policy_id).await?;
        println!("{}", serde_json::to_string_pretty(&operations)?);
        Ok(())
    }
}

/// Arguments for `acp document bump`
#[derive(Args, Debug)]
pub struct AcpBumpArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// The revision to move to; the policy's current one when omitted
    #[arg(long)]
    pub revision: Option<String>,
}

impl AcpBumpArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = required(&self.collection, "--collection")?;
        let bumped = client(ctx)?
            .acp_bump_collection(collection, self.revision.as_deref())
            .await?;
        println!("{}", serde_json::to_string_pretty(&bumped)?);
        Ok(())
    }
}

/// Arguments for `acp document finalize`
#[derive(Args, Debug)]
pub struct AcpFinalizeArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// Document ID
    #[arg(long = "docID")]
    pub doc_id: Option<String>,
}

impl AcpFinalizeArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = required(&self.collection, "--collection")?;
        let doc_id = required(&self.doc_id, "--docID")?;
        let cid = client(ctx)?
            .acp_finalize_document(collection, doc_id)
            .await?;
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "CID": cid }))?
        );
        Ok(())
    }
}
