use query::QueryExecutor;
use wasm_bindgen::prelude::*;

use super::DefraClient;
use crate::bindings::config_from_js;
use crate::error::{Result, WasmError};

#[wasm_bindgen]
impl DefraClient {
    /// Apply a JSON patch, optionally attaching a migration lens.
    #[wasm_bindgen(js_name = patchCollection)]
    pub async fn patch_collection(
        &self,
        patch: &str,
        migration: JsValue,
        txn_id: Option<String>,
    ) -> std::result::Result<(), JsValue> {
        let context = self.collection_context(txn_id.as_deref())?;
        let migration = if migration.is_null() || migration.is_undefined() {
            None
        } else {
            Some(config_from_js::<lens::LensConfig>(migration)?)
        };
        self.runner()?
            .patch_collection_as(&context, patch, migration)
            .await
            .map_err(|error| WasmError::Schema(error.to_string()))?;
        self.persist_collection_change(&context).await?;
        Ok(())
    }

    /// Make the specified collection version active.
    #[wasm_bindgen(js_name = setActiveCollectionVersion)]
    pub async fn set_active_collection_version(
        &self,
        version_id: &str,
        txn_id: Option<String>,
    ) -> std::result::Result<(), JsValue> {
        let context = self.collection_context(txn_id.as_deref())?;
        self.runner()?
            .set_active_collection_version_as(&context, version_id)
            .await
            .map_err(|error| WasmError::Schema(error.to_string()))?;
        self.persist_collection_change(&context).await?;
        Ok(())
    }

    /// Associate a lens configuration with a pair of collection versions.
    #[wasm_bindgen(js_name = setMigration)]
    pub async fn set_migration(
        &self,
        config: JsValue,
        txn_id: Option<String>,
    ) -> std::result::Result<String, JsValue> {
        let context = self.collection_context(txn_id.as_deref())?;
        let config = config_from_js::<serde_json::Value>(config)?;
        let lens_id = self
            .runner()?
            .set_migration_as(&context, &config.to_string())
            .await
            .map_err(|error| WasmError::Schema(error.to_string()))?;
        self.persist_collection_change(&context).await?;
        Ok(lens_id)
    }

    /// Store a lens and return its content ID.
    #[wasm_bindgen(js_name = addLens)]
    pub async fn add_lens(
        &self,
        config: JsValue,
        txn_id: Option<String>,
    ) -> std::result::Result<String, JsValue> {
        let context = self.collection_context(txn_id.as_deref())?;
        let lens_id = self
            .runner()?
            .add_lens_as(&context, config_from_js::<lens::LensConfig>(config)?)
            .await
            .map_err(|error| WasmError::Schema(error.to_string()))?;
        self.persist_collection_change(&context).await?;
        Ok(lens_id)
    }

    /// List lenses by content ID.
    #[wasm_bindgen(js_name = listLenses)]
    pub async fn list_lenses(
        &self,
        txn_id: Option<String>,
    ) -> std::result::Result<JsValue, JsValue> {
        let context = self.collection_context(txn_id.as_deref())?;
        let lenses = self
            .runner()?
            .list_lenses_as(&context)
            .await
            .map_err(|error| WasmError::Schema(error.to_string()))?;
        js_sys::JSON::parse(&lenses)
    }
}

impl DefraClient {
    fn collection_context(&self, txn_id: Option<&str>) -> Result<defra_core::RequestContext> {
        self.ensure_open()?;
        let txn = txn_id
            .map(str::parse)
            .transpose()
            .map_err(|error: defra_core::TxnIdParseError| WasmError::Query(error.to_string()))?;
        Ok(self.txn_context().with_txn(txn))
    }

    async fn persist_collection_change(&self, context: &defra_core::RequestContext) -> Result<()> {
        if context.txn().is_none() {
            self.persist_impl().await?;
        }
        Ok(())
    }
}
