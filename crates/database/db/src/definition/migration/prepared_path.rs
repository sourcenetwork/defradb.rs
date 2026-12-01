use datastore::NamespaceView;
use defra_core::{LensConfigBlock, LensModuleBlock, LensWasmBlock};
use lens::{LensConfig, TransformId};

use crate::error::{Error, Result};

pub(super) async fn recover_path_modules(
    blocks: &NamespaceView,
    id: &TransformId,
    config: &mut LensConfig,
) -> Result<()> {
    if !config
        .lenses
        .iter()
        .any(|module| module.path.is_some() && module.module.is_none())
    {
        return Ok(());
    }
    recover(blocks, id, config).await.map_err(|error| match error {
        Error::Lens(reason) => Error::Lens(format!(
            "cannot recover path-only lens {id} from stored blocks: {reason}; restore the lens blocks and configuration from a backup or peer"
        )),
        other => other,
    })
}

async fn read_block(blocks: &NamespaceView, cid: &cid::Cid) -> Result<bytes::Bytes> {
    let bytes = blocks
        .get(&cid.to_bytes())
        .await
        .map_err(Error::Storage)?
        .ok_or_else(|| Error::Lens(format!("missing block {cid}")))?;
    blockstore::verify_block_cid(cid, &bytes).map_err(|error| Error::Lens(error.to_string()))?;
    Ok(bytes)
}

async fn recover(blocks: &NamespaceView, id: &TransformId, config: &mut LensConfig) -> Result<()> {
    let root =
        id.0.parse()
            .map_err(|error: cid::Error| Error::Lens(error.to_string()))?;
    let root: LensConfigBlock = decode(&read_block(blocks, &root).await?)?;
    if root.modules.len() != config.lenses.len() {
        return Err(Error::Lens(
            "module count differs from stored config".into(),
        ));
    }
    for (module, cid) in config.lenses.iter_mut().zip(root.modules) {
        if module.path.is_none() || module.module.is_some() {
            continue;
        }
        let saved: LensModuleBlock = decode(&read_block(blocks, &cid).await?)?;
        if saved.inverse != module.inverse
            || saved
                .arguments
                .into_iter()
                .map(|arg| (arg.key, arg.value))
                .collect::<Vec<_>>()
                != super::committed_lenses::module_arguments(module)?
        {
            return Err(Error::Lens(
                "module metadata differs from stored config".into(),
            ));
        }
        let wasm: LensWasmBlock = decode(&read_block(blocks, &saved.lens).await?)?;
        let bytes = match wasm {
            LensWasmBlock::Direct { wasm_bytes } => wasm_bytes,
            LensWasmBlock::Chunked { chunks } => {
                let mut bytes = Vec::new();
                for cid in chunks {
                    let chunk: serde_bytes::ByteBuf = decode(&read_block(blocks, &cid).await?)?;
                    bytes.extend_from_slice(&chunk);
                }
                bytes
            }
            _ => return Err(Error::Lens("unsupported WASM block".into())),
        };
        module.path = None;
        module.module = Some(bytes);
    }
    Ok(())
}

fn decode<T>(bytes: &[u8]) -> Result<T>
where
    T: serde::de::DeserializeOwned,
{
    serde_ipld_dagcbor::from_slice(bytes)
        .map_err(|error| Error::Lens(format!("invalid lens block: {error}")))
}
