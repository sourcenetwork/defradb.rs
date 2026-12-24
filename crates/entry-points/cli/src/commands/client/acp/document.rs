//! Document-level ACP command implementations

use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::commands::client::http_client::HttpClient;
use crate::commands::client::{get_data_from_args, ClientContext};
use crate::error::Result;

use super::document_ops::{AcpBumpArgs, AcpFinalizeArgs, AcpPolicyIdArgs, AcpPolicyPublishArgs};
use super::policy_signed::{AcpPolicySignArgs, AcpPolicySubmitArgs};

/// ACP document subcommands
#[derive(Args, Debug)]
pub struct AcpDocumentArgs {
    #[command(subcommand)]
    pub command: AcpDocumentCommand,
}

/// ACP document subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum AcpDocumentCommand {
    /// Manage ACP policies
    Policy(AcpPolicyArgs),
    /// Manage ACP relationships
    Relationship(AcpDocumentRelationshipArgs),
    /// List the operations of a policy's relationship log
    Operations(AcpPolicyIdArgs),
    /// Move a collection to a later revision of its policy
    Bump(AcpBumpArgs),
    /// Stamp a document as the caller
    Finalize(AcpFinalizeArgs),
}

/// ACP policy subcommands
#[derive(Args, Debug)]
pub struct AcpPolicyArgs {
    #[command(subcommand)]
    pub command: AcpPolicyCommand,
}

/// ACP policy subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum AcpPolicyCommand {
    /// Add a new ACP policy. With --sign the owner signs its genesis here and
    /// the policy has the same ID on every node it is added to; otherwise the
    /// node signs it for its caller, and a caller whose key the node does not
    /// hold gets a policy only this node takes
    Add(AcpPolicyAddArgs),
    /// Publish a later revision of a policy
    Publish(AcpPolicyPublishArgs),
    /// List the revisions of a policy
    Revisions(AcpPolicyIdArgs),
    /// Sign a policy's genesis, or a later revision, with the owner's key and
    /// print the record, contacting no node. Submit it to every node that
    /// should hold the policy with `policy submit`
    Sign(AcpPolicySignArgs),
    /// Submit a policy revision its owner signed (what `policy sign` prints);
    /// the node checks it as a peer would and stores it
    Submit(AcpPolicySubmitArgs),
}

/// Arguments for acp policy add command
#[derive(Args, Debug)]
pub struct AcpPolicyAddArgs {
    /// The policy definition (YAML or JSON format)
    #[arg(value_name = "POLICY")]
    pub policy: Option<String>,

    /// Read policy from file
    #[arg(long, short = 'f', value_name = "FILE")]
    pub file: Option<PathBuf>,

    /// Sign the genesis here with the owner's key (--identity or
    /// --identity-name) and submit the signed record
    #[arg(long)]
    pub sign: bool,

    /// The genesis's nonce, with --sign. Defaults to empty, so the same key
    /// and text give the same policy ID on every node
    #[arg(long, requires = "sign")]
    pub nonce: Option<String>,
}

/// ACP document relationship subcommands
#[derive(Args, Debug)]
pub struct AcpDocumentRelationshipArgs {
    #[command(subcommand)]
    pub command: AcpDocumentRelationshipCommand,
}

/// ACP document relationship subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum AcpDocumentRelationshipCommand {
    /// Add a document ACP relationship
    Add(AcpDocumentRelationshipAddArgs),
    /// Delete a document ACP relationship
    Delete(AcpDocumentRelationshipDeleteArgs),
}

/// Arguments for acp document relationship add command
#[derive(Args, Debug)]
pub struct AcpDocumentRelationshipAddArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// Document ID
    #[arg(long = "docID")]
    pub doc_id: Option<String>,

    /// Relation name
    #[arg(long, short = 'r')]
    pub relation: Option<String>,

    /// Actor (target identity)
    #[arg(long, short = 'a')]
    pub actor: Option<String>,
}

/// Arguments for acp document relationship delete command
#[derive(Args, Debug)]
pub struct AcpDocumentRelationshipDeleteArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// Document ID
    #[arg(long = "docID")]
    pub doc_id: Option<String>,

    /// Relation name
    #[arg(long, short = 'r')]
    pub relation: Option<String>,

    /// Actor (target identity)
    #[arg(long, short = 'a')]
    pub actor: Option<String>,
}

impl AcpDocumentArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            AcpDocumentCommand::Policy(args) => args.execute(ctx).await,
            AcpDocumentCommand::Relationship(args) => args.execute(ctx).await,
            AcpDocumentCommand::Operations(args) => args.operations(ctx).await,
            AcpDocumentCommand::Bump(args) => args.execute(ctx).await,
            AcpDocumentCommand::Finalize(args) => args.execute(ctx).await,
        }
    }
}

impl AcpPolicyArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            AcpPolicyCommand::Add(args) => args.execute(ctx).await,
            AcpPolicyCommand::Publish(args) => args.execute(ctx).await,
            AcpPolicyCommand::Revisions(args) => args.revisions(ctx).await,
            AcpPolicyCommand::Sign(args) => args.execute(ctx).await,
            AcpPolicyCommand::Submit(args) => args.execute(ctx).await,
        }
    }
}

impl AcpPolicyAddArgs {
    /// Execute the acp policy add command
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let policy = get_data_from_args(&self.policy, &self.file)?;
        if self.sign {
            let signed = super::policy_signed::signed_genesis(
                ctx,
                "policy add --sign",
                self.nonce.as_deref(),
                &policy,
            )?;
            return super::policy_signed::submit(ctx, &signed.record).await;
        }

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        let response = client.acp_add_policy(&policy).await?;
        println!("{}", serde_json::to_string_pretty(&response)?);
        Ok(())
    }
}

impl AcpDocumentRelationshipArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            AcpDocumentRelationshipCommand::Add(args) => args.execute(ctx).await,
            AcpDocumentRelationshipCommand::Delete(args) => args.execute(ctx).await,
        }
    }
}

impl AcpDocumentRelationshipAddArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = self.collection.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--collection is required".to_string())
        })?;
        let doc_id = self
            .doc_id
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--docID is required".to_string()))?;
        let relation = self.relation.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--relation is required".to_string())
        })?;
        let actor = self
            .actor
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--actor is required".to_string()))?;

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        let result = client
            .acp_doc_relationship_add(collection, doc_id, relation, actor, ctx.tx_id.as_deref())
            .await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    }
}

impl AcpDocumentRelationshipDeleteArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = self.collection.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--collection is required".to_string())
        })?;
        let doc_id = self
            .doc_id
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--docID is required".to_string()))?;
        let relation = self.relation.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--relation is required".to_string())
        })?;
        let actor = self
            .actor
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--actor is required".to_string()))?;

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        let result = client
            .acp_doc_relationship_delete(collection, doc_id, relation, actor, ctx.tx_id.as_deref())
            .await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    }
}
