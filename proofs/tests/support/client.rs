use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::Value;
use tempfile::TempDir;

use super::{Error, Result};

#[derive(Clone)]
pub struct DefraClient {
    binary_path: PathBuf,
    url: String,
    root: Arc<TempDir>,
}

impl DefraClient {
    pub(super) fn new(binary_path: PathBuf, url: String) -> Self {
        Self {
            binary_path,
            url,
            root: Arc::new(tempfile::tempdir().expect("temporary client root")),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    pub fn root_path(&self) -> &Path {
        self.root.path()
    }

    pub fn schema_add(&self, sdl: &str) -> Result<Value> {
        let out = self.exec(&["client", "collection", "add", sdl])?;
        let start = out.find(['{', '[']).unwrap_or(0);
        serde_json::from_str(&out[start..]).map_err(|source| Error::Json {
            context: "collection add output".to_owned(),
            source,
        })
    }

    pub fn schema_add_with_identity(&self, sdl: &str, key: &str) -> Result<Value> {
        let out = self.exec_with_identity(key, &["client", "collection", "add", sdl])?;
        let start = out.find(['{', '[']).unwrap_or(0);
        serde_json::from_str(&out[start..]).map_err(|source| Error::Json {
            context: "collection add output".to_owned(),
            source,
        })
    }

    pub fn query(&self, gql: &str) -> Result<Value> {
        let out = self.exec(&["client", "query", gql])?;
        self.parse_query_output(&out)
    }

    pub fn query_with_identity(&self, gql: &str, key: &str) -> Result<Value> {
        let out = self.exec_with_identity(key, &["client", "query", gql])?;
        self.parse_query_output(&out)
    }

    pub fn query_with_tx(&self, gql: &str, tx_id: &str) -> Result<Value> {
        let out = self.exec(&["client", "--tx", tx_id, "query", gql])?;
        self.parse_query_output(&out)
    }

    pub fn acp_policy_add(&self, policy: &str, key: &str) -> Result<Value> {
        let out = self.exec_with_identity(
            key,
            &["client", "acp", "document", "policy", "create", policy],
        )?;
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "ACP policy output".to_owned(),
            source,
        })
    }

    pub fn acp_relationship_add(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        actor: &str,
        key: &str,
    ) -> Result<Value> {
        let out = self.exec_with_identity(
            key,
            &[
                "client",
                "acp",
                "document",
                "relationship",
                "add",
                "-c",
                collection,
                "--docID",
                doc_id,
                "-r",
                relation,
                "-a",
                actor,
            ],
        )?;
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "ACP relationship output".to_owned(),
            source,
        })
    }

    pub fn acp_relationship_delete(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        actor: &str,
        key: &str,
    ) -> Result<Value> {
        let out = self.exec_with_identity(
            key,
            &[
                "client",
                "acp",
                "document",
                "relationship",
                "delete",
                "-c",
                collection,
                "--docID",
                doc_id,
                "-r",
                relation,
                "-a",
                actor,
            ],
        )?;
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "ACP relationship output".to_owned(),
            source,
        })
    }

    pub fn acp_node_relationship_add(
        &self,
        relation: &str,
        actor: &str,
        key: &str,
    ) -> Result<Value> {
        let out = self.exec_with_identity(
            key,
            &[
                "client",
                "acp",
                "node",
                "relationship",
                "add",
                "-r",
                relation,
                "-a",
                actor,
            ],
        )?;
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "ACP node relationship output".to_owned(),
            source,
        })
    }

    pub fn acp_node_relationship_delete(
        &self,
        relation: &str,
        actor: &str,
        key: &str,
    ) -> Result<Value> {
        let out = self.exec_with_identity(
            key,
            &[
                "client",
                "acp",
                "node",
                "relationship",
                "delete",
                "-r",
                relation,
                "-a",
                actor,
            ],
        )?;
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "ACP node relationship output".to_owned(),
            source,
        })
    }

    pub fn index_create(
        &self,
        collection: &str,
        fields: &[&str],
        name: Option<&str>,
        unique: bool,
    ) -> Result<Value> {
        self.index_create_inner(collection, fields, name, unique, None)
    }

    pub fn index_create_with_identity(
        &self,
        collection: &str,
        fields: &[&str],
        name: Option<&str>,
        unique: bool,
        key: &str,
    ) -> Result<Value> {
        self.index_create_inner(collection, fields, name, unique, Some(key))
    }

    pub fn index_list(&self, collection: Option<&str>) -> Result<Value> {
        self.index_list_inner(collection, None)
    }

    pub fn index_list_with_identity(&self, collection: Option<&str>, key: &str) -> Result<Value> {
        self.index_list_inner(collection, Some(key))
    }

    pub fn index_delete(&self, collection: &str, name: &str) -> Result<String> {
        self.exec(&[
            "client",
            "index",
            "delete",
            "--collection",
            collection,
            "--name",
            name,
        ])
    }

    pub fn index_delete_with_identity(
        &self,
        collection: &str,
        name: &str,
        key: &str,
    ) -> Result<String> {
        self.exec_with_identity(
            key,
            &[
                "client",
                "index",
                "delete",
                "--collection",
                collection,
                "--name",
                name,
            ],
        )
    }

    pub fn tx_create(&self) -> Result<String> {
        let out = self.exec(&["client", "tx", "new"])?;
        let value: Value = serde_json::from_str(out.trim()).map_err(|source| Error::Json {
            context: "transaction output".to_owned(),
            source,
        })?;
        value
            .get("id")
            .map(Value::to_string)
            .ok_or(Error::MissingTransactionId)
    }

    pub fn tx_commit(&self, tx_id: &str) -> Result<String> {
        self.exec(&["client", "tx", "commit", tx_id])
    }

    fn index_create_inner(
        &self,
        collection: &str,
        fields: &[&str],
        name: Option<&str>,
        unique: bool,
        key: Option<&str>,
    ) -> Result<Value> {
        let fields = fields.join(",");
        let mut args = vec![
            "client",
            "index",
            "new",
            "--collection",
            collection,
            "--fields",
            &fields,
        ];
        if let Some(name) = name {
            args.extend(["--name", name]);
        }
        if unique {
            args.push("--unique");
        }
        let out = match key {
            Some(key) => self.exec_with_identity(key, &args)?,
            None => self.exec(&args)?,
        };
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "index create output".to_owned(),
            source,
        })
    }

    fn index_list_inner(&self, collection: Option<&str>, key: Option<&str>) -> Result<Value> {
        let mut args = vec!["client", "index", "list"];
        if let Some(collection) = collection {
            args.extend(["--collection", collection]);
        }
        let out = match key {
            Some(key) => self.exec_with_identity(key, &args)?,
            None => self.exec(&args)?,
        };
        serde_json::from_str(&out).map_err(|source| Error::Json {
            context: "index list output".to_owned(),
            source,
        })
    }

    fn exec(&self, args: &[&str]) -> Result<String> {
        let url = self
            .url
            .strip_prefix("http://")
            .or_else(|| self.url.strip_prefix("https://"))
            .unwrap_or(&self.url);
        let command = format!(
            "{} --rootdir {} --url {} {}",
            self.binary_path.display(),
            self.root.path().display(),
            url,
            args.join(" ")
        );
        let output = Command::new(&self.binary_path)
            .arg("--rootdir")
            .arg(self.root.path())
            .arg("--url")
            .arg(url)
            .args(args)
            .output()
            .map_err(|source| Error::Command { command, source })?;
        match output.status.success() {
            true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
            false => Err(Error::CommandFailed {
                status: output.status,
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            }),
        }
    }

    fn exec_with_identity(&self, key: &str, args: &[&str]) -> Result<String> {
        let mut full = vec!["client", "-i", key];
        let skip = usize::from(args.first() == Some(&"client"));
        full.extend(&args[skip..]);
        self.exec(&full)
    }

    fn parse_query_output(&self, output: &str) -> Result<Value> {
        let json = output
            .find('{')
            .map(|index| &output[index..])
            .unwrap_or(output);
        let value: Value = serde_json::from_str(json).map_err(|source| Error::Json {
            context: "query output".to_owned(),
            source,
        })?;
        Ok(value.get("data").cloned().unwrap_or(value))
    }
}
