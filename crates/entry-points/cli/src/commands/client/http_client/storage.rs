use db::database::storage_stats::StorageStats;

use super::HttpClient;
use crate::error::Result;

impl HttpClient {
    /// Read logical storage counts from the node's committed state.
    pub async fn storage_stats(&self, versions: bool) -> Result<StorageStats> {
        let url = format!(
            "{}/api/v0/storage/stats?versions={versions}",
            self.base_url()
        );
        self.request_json("GET", &url, None).await
    }
}
