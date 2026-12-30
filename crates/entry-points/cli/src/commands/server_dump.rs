use std::sync::Arc;

use clap::Args;

use crate::commands::start::Node;
use crate::config::{Config, DatastoreType};
use crate::error::{Error, Result};

/// Dump server-side data directly from the database (no running server required)
#[derive(Args, Debug)]
pub struct ServerDumpArgs {}

impl ServerDumpArgs {
    pub async fn execute(&self, config: &Config) -> Result<()> {
        let config = crate::commands::node_keyring_config(config);
        let lines = match config.datastore.store {
            DatastoreType::Memory => {
                return Err(Error::InvalidDatastore(
                    "server-dump needs a datastore on disk; an in-memory one does not \
                     outlive the process that wrote it"
                        .into(),
                ));
            }
            DatastoreType::Regolith => {
                let opts = crate::commands::start::regolith_options(&config)?;
                let backend = storage::RegolithStore::open_with_options(
                    config.data_path(),
                    Node::encryption_options(&config, opts, false)?,
                )?;
                let store = Arc::new(storage::DynStore::new(Arc::new(backend)));
                let database = db::DB::open_from_arc(store)
                    .await
                    .map_err(Error::DatabaseServer)?;
                database
                    .print_dump_offline()
                    .await
                    .map_err(Error::DatabaseServer)?
            }
        };

        for line in &lines {
            println!("{}", line);
        }
        Ok(())
    }
}
