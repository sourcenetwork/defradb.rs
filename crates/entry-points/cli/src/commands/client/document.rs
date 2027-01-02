//! Document command implementation

use std::path::PathBuf;

use clap::{Args, Subcommand};
use serde_json::Value as JsonValue;

use super::http_client::HttpClient;
use super::{escape_graphql_string, get_data_from_args, validate_identifier, ClientContext};
use crate::commands::client::collection::introspection::get_collection_fields;
use crate::error::{Error, Result};
use defra_core::TxnId;
use query::documents::{AddOptions, Filter};

/// Interact with documents
#[derive(Args, Debug)]
pub struct DocumentArgs {
    /// Collection name
    #[arg(long = "collection-name", global = true)]
    pub collection_name: Option<String>,

    /// Collection ID
    #[arg(long, global = true)]
    pub collection_id: Option<String>,

    /// Collection version ID
    #[arg(long, global = true)]
    pub version_id: Option<String>,

    /// Get inactive collections
    #[arg(long, global = true)]
    pub get_inactive: bool,

    #[command(subcommand)]
    pub command: DocumentCommand,
}

/// Document subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum DocumentCommand {
    /// Add a new document
    Add(DocumentAddArgs),
    /// Delete a document
    Delete(DocumentDeleteArgs),
    /// Get a document by ID
    Get(DocumentGetArgs),
    /// Update a document
    Update(DocumentUpdateArgs),
}

/// Arguments for document add command
#[derive(Args, Debug)]
pub struct DocumentAddArgs {
    /// The document data (JSON)
    #[arg(value_name = "DOCUMENT")]
    pub document: Option<String>,

    /// File containing document(s)
    #[arg(long, short = 'f')]
    pub file: Option<PathBuf>,

    /// Flag to enable encryption of the document
    #[arg(long, short = 'e')]
    pub encrypt: bool,

    /// Comma-separated list of fields to encrypt
    #[arg(long, value_delimiter = ',')]
    pub encrypt_fields: Vec<String>,

    /// Override signing for this operation
    #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub enable_signing: Option<bool>,
}

/// Arguments for document get command
#[derive(Args, Debug)]
pub struct DocumentGetArgs {
    /// The document ID
    #[arg(value_name = "DOC_ID")]
    pub doc_id: String,

    /// Show deleted documents
    #[arg(long)]
    pub show_deleted: bool,
}

/// Arguments for document update command
#[derive(Args, Debug)]
pub struct DocumentUpdateArgs {
    /// Document ID (instead of --filter)
    #[arg(long = "docID", conflicts_with = "filter")]
    pub doc_id: Option<String>,

    /// Document filter (instead of --docID)
    #[arg(long)]
    pub filter: Option<String>,

    /// Document updater
    #[arg(long)]
    pub updater: Option<String>,
}

/// Arguments for document delete command
#[derive(Args, Debug)]
pub struct DocumentDeleteArgs {
    /// Document ID (instead of --filter)
    #[arg(long = "docID", conflicts_with = "filter")]
    pub doc_id: Option<String>,

    /// Document filter (instead of --docID)
    #[arg(long)]
    pub filter: Option<String>,
}

impl DocumentArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            DocumentCommand::Add(args) => args.execute(ctx, self.collection_name.as_deref()).await,
            DocumentCommand::Delete(args) => {
                args.execute(ctx, self.collection_name.as_deref()).await
            }
            DocumentCommand::Get(args) => args.execute(ctx, self.collection_name.as_deref()).await,
            DocumentCommand::Update(args) => {
                args.execute(ctx, self.collection_name.as_deref()).await
            }
        }
    }
}

/// The client a document write runs with, and the session transaction.
pub(crate) fn write_client(ctx: &ClientContext) -> Result<(HttpClient, Option<String>)> {
    let client = HttpClient::new(&ctx.url, &ctx.edge)?
        .with_auth_token(ctx.auth_token.clone())
        .with_verbose(ctx.verbose);
    let txn = ctx
        .tx_id
        .as_deref()
        .map(str::parse::<TxnId>)
        .transpose()
        .map_err(|e| Error::MissingInput(format!("invalid transaction ID: {e}")))?;
    Ok((client, txn.map(|id| id.to_string())))
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn required<'a>(name: Option<&'a str>, command: &str) -> Result<&'a str> {
    name.ok_or_else(|| Error::MissingInput(format!("--collection-name is required for {command}")))
}

impl DocumentAddArgs {
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection = required(name, "add")?;
        let data = get_data_from_args(&self.document, &self.file)?;
        let docs = match serde_json::from_str(&data)? {
            JsonValue::Array(docs) => docs,
            doc => vec![doc],
        };
        let options = AddOptions {
            encrypt_doc: self.encrypt,
            encrypted_fields: self.encrypt_fields.clone(),
            enable_signing: self.enable_signing,
        };
        let (client, txn) = write_client(ctx)?;
        let ids = client
            .add_docs(txn.as_deref(), collection, &docs, &options)
            .await?;
        print_json(&ids)
    }
}

impl DocumentGetArgs {
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection = name.ok_or_else(|| {
            Error::MissingInput("--collection-name is required for get".to_string())
        })?;
        validate_identifier(collection)?;

        let fields = get_collection_fields(ctx, collection).await?;
        let field_selection = fields.join(" ");
        let escaped_doc_id = escape_graphql_string(&self.doc_id);

        let query = format!(
            r#"{{ {collection}(filter: {{_docID: {{_eq: "{doc_id}"}}}}) {{ {fields} }} }}"#,
            collection = collection,
            doc_id = escaped_doc_id,
            fields = field_selection
        );

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let response = client
            .graphql(&query, None, None, ctx.tx_id.clone())
            .await?;

        let is_answered = response
            .data
            .as_ref()
            .and_then(|data| data.get(collection))
            .is_some_and(|rows| !rows.is_null());
        if !is_answered && response.has_errors() {
            return Err(Error::Server(response.error_message()));
        }
        // The document was answered, so any error beside it is a warning, such as a Blob
        // over the read cap.
        for error in &response.errors {
            eprintln!("Warning: {}", error.message);
        }

        let data = response
            .data
            .ok_or_else(|| Error::Server("Server returned no data".to_string()))?;

        let results = data.get(collection).ok_or_else(|| {
            Error::Server(format!(
                "Server response missing collection key '{}'",
                collection
            ))
        })?;

        let arr = results.as_array().ok_or_else(|| {
            Error::Server(format!(
                "Expected array for collection '{}', got: {}",
                collection, results
            ))
        })?;

        if arr.is_empty() {
            println!("Document not found");
        } else if arr.len() == 1 {
            let output = serde_json::to_string_pretty(&arr[0])?;
            println!("{output}");
        } else {
            let output = serde_json::to_string_pretty(results)?;
            println!("{output}");
        }

        Ok(())
    }
}

impl DocumentUpdateArgs {
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection = required(name, "update")?;
        let updater = self
            .updater
            .as_deref()
            .ok_or_else(|| Error::MissingInput("--updater is required for update".to_string()))?;
        let (client, txn) = write_client(ctx)?;
        match (&self.doc_id, &self.filter) {
            (Some(doc_id), _) => {
                let patch = serde_json::from_str(updater)?;
                client
                    .update_doc(txn.as_deref(), collection, doc_id, &patch)
                    .await
            }
            (None, Some(filter)) => {
                let filter = Filter::Source(filter.clone());
                let result = client
                    .update_with_filter(txn.as_deref(), collection, &filter, updater)
                    .await?;
                print_json(&result)
            }
            (None, None) => Err(Error::MissingInput(
                "--docID or --filter is required for update".to_string(),
            )),
        }
    }
}

impl DocumentDeleteArgs {
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection = required(name, "delete")?;
        let (client, txn) = write_client(ctx)?;
        match (&self.doc_id, &self.filter) {
            (Some(doc_id), _) => client.delete_doc(txn.as_deref(), collection, doc_id).await,
            (None, Some(filter)) => {
                let filter = Filter::Source(filter.clone());
                let result = client
                    .delete_with_filter(txn.as_deref(), collection, &filter)
                    .await?;
                print_json(&result)
            }
            (None, None) => Err(Error::MissingInput(
                "--docID or --filter is required for delete".to_string(),
            )),
        }
    }
}
