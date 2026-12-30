//! Collection operation command implementations

use super::{
    CollectionDeleteArgs, CollectionPatchArgs, PurgeDocsArgs, SetActiveArgs, TruncateArgs,
};
use crate::commands::client::document::write_client;
use crate::commands::client::http_client::HttpClient;
use crate::commands::client::ClientContext;
use crate::commands::client::{get_data_from_args, validate_identifier};
use crate::error::{Error, Result};

impl CollectionPatchArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let patch = get_data_from_args(&self.patch, &self.patch_file)?;
        let migration = match self.migration.is_some() || self.lens_file.is_some() {
            true => Some(serde_json::from_str::<serde_json::Value>(
                &get_data_from_args(&self.migration, &self.lens_file)?,
            )?),
            false => None,
        };
        let (client, txn) = write_client(ctx)?;
        client
            .patch_collection(txn.as_deref(), &patch, migration.as_ref())
            .await
    }
}

impl SetActiveArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let (client, txn) = write_client(ctx)?;
        client
            .set_active_collection_version(txn.as_deref(), self.version_id.as_deref().unwrap_or(""))
            .await
    }
}

impl TruncateArgs {
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection =
            name.ok_or_else(|| Error::MissingInput("--name is required for truncate".to_string()))?;
        let filter = self
            .filter
            .as_deref()
            .filter(|filter| !filter.is_empty())
            .map(parse_truncate_filter)
            .transpose()?;

        let (client, txn) = write_client(ctx)?;
        client
            .collection_truncate(txn.as_deref(), collection, filter.as_ref())
            .await?;
        println!("Truncated collection {}", collection);
        Ok(())
    }
}

impl PurgeDocsArgs {
    /// Purge the named documents and print `{"count": purged}`.
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let collection = name
            .ok_or_else(|| Error::MissingInput("--name is required for purge-docs".to_string()))?;
        let (client, txn) = write_client(ctx)?;
        let response = client
            .collection_purge_docs(txn.as_deref(), collection, &self.doc_ids)
            .await?;
        println!("{}", serde_json::to_string(&response)?);
        Ok(())
    }
}

/// `--filter` as Go's CLI reads it: any JSON but `null`, which the core
/// checks as a filter.
fn parse_truncate_filter(value: &str) -> Result<serde_json::Value> {
    let parsing = |reason: String| Error::ParsingArgument {
        name: "filter",
        reason,
    };
    match serde_json::from_str(value).map_err(|error| parsing(error.to_string()))? {
        serde_json::Value::Null => Err(parsing("filter cannot be null".to_owned())),
        filter => Ok(filter),
    }
}

impl CollectionDeleteArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let source = match (&self.names, self.flag_names.as_slice()) {
            (Some(names), []) => std::slice::from_ref(names),
            (None, flags) => flags,
            (Some(_), _) => {
                return Err(Error::MissingInput(
                    "use either --collection-name or positional collection names, not both".into(),
                ))
            }
        };
        let names: Vec<String> = source
            .iter()
            .flat_map(|names| names.split(','))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();

        if names.is_empty() {
            return Err(Error::MissingInput(
                "at least one collection name is required".to_string(),
            ));
        }

        for name in &names {
            validate_identifier(name)?;
        }

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        client.collection_delete(&names, self.active_only).await?;

        if names.len() == 1 {
            println!("Deleted collection {}", names[0]);
        } else {
            println!("Deleted collections {}", names.join(", "));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_truncate_filter;

    #[test]
    fn truncate_filter_is_any_json_but_null() {
        for valid in [r#"{"name":{"_eq":"Alice"}}"#, "[]", "1"] {
            assert!(parse_truncate_filter(valid).is_ok(), "{valid}");
        }
        for invalid in ["null", "not json"] {
            assert!(parse_truncate_filter(invalid).is_err(), "{invalid}");
        }
    }
}
