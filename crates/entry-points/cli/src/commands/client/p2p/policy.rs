//! Document policies and peers: `p2p policy fetch` and `p2p policy status`.

use clap::{Args, Subcommand};

use crate::commands::client::document::write_client;
use crate::commands::client::ClientContext;
use crate::error::{Error, Result};

/// Bring document policies from peers, and see what peers refused
#[derive(Args, Debug)]
pub struct P2pPolicyArgs {
    #[command(subcommand)]
    pub command: P2pPolicyCommand,
}

/// P2P policy subcommands
#[derive(Subcommand, Debug)]
pub enum P2pPolicyCommand {
    /// Ask every connected peer for a document policy over the policy
    /// exchange and store what they answer: its revisions, the version
    /// records of its collections, and its relationship log. Use it before
    /// `collection add` or `collection set-active` under a policy this node
    /// does not hold. Prints, per peer, what was stored and refused
    Fetch(P2pPolicyFetchArgs),
    /// Show the last policy exchange with each peer: when it was, why it
    /// failed, and what the peer refused of the records and operations this
    /// node sent it (attested records, a policy the peer does not use)
    Status(P2pPolicyStatusArgs),
}

/// Arguments for `p2p policy fetch`
#[derive(Args, Debug)]
pub struct P2pPolicyFetchArgs {
    /// The policy to fetch
    #[arg(long = "policyID")]
    pub policy_id: Option<String>,
}

/// Arguments for `p2p policy status`
#[derive(Args, Debug)]
pub struct P2pPolicyStatusArgs {}

impl P2pPolicyArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let (client, _) = write_client(ctx)?;
        let printed = match &self.command {
            P2pPolicyCommand::Fetch(args) => {
                let policy_id = args
                    .policy_id
                    .as_deref()
                    .ok_or_else(|| Error::MissingInput("--policyID is required".to_owned()))?;
                client.p2p_policy_fetch(policy_id).await?
            }
            P2pPolicyCommand::Status(_) => client.p2p_policy_status().await?,
        };
        println!("{}", serde_json::to_string_pretty(&printed)?);
        Ok(())
    }
}
