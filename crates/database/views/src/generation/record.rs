//! A view's generation record, `h/vg/[ViewColl]`: the generation queries
//! read, the one a build is filling, and whether the view was truncated.

use datastore::NamespaceView;
use storage::corekv::Key;
use storage::keys::utils::{decode_uvarint_ascending, encode_uvarint_ascending};
use storage::keys::view::ViewGenerationKey;

use crate::error::{Error, Result};
use crate::role::ViewRole;

/// One generation and the view definition its output is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    /// The generation's short ID, from `Db::allocate`.
    pub id: u64,
    /// The version ID of the definition the generation holds output of.
    pub version_id: String,
    /// How its build fills it: a rebuild from the sources this node holds,
    /// or a switch, a full pull from peers (`defra.view.sync.view_only.role`).
    pub role: ViewRole,
    /// The short IDs of the collections its output is computed from, as this
    /// node held them when the build started, sorted
    /// (`defra.view.sync.eligibility.built_sources`). Empty for a switch's.
    pub sources: Vec<u32>,
}

/// What `h/vg/` holds for one view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenerationRecord {
    /// The generation queries read; none before a first build completes.
    pub serving: Option<Generation>,
    /// The generation a running build fills, if one runs.
    pub building: Option<Generation>,
    /// Set by a truncate of the view; cleared when a build completes.
    pub truncated: bool,
    /// Whether the view, truncated, owes a build once it is stored: it was
    /// truncated while stored `OnDemand`, or its definition was activated
    /// after the truncate (`defra.view.truncate.view`).
    pub build_owed: bool,
    /// Whether the view, stored now, was `OnDemand` before and still runs its
    /// queries live: until a build completes, or a truncate empties it
    /// (`defra.view.settings.storage.change`). A new view, which serves
    /// nothing before its first build either, does not have it.
    pub live_until_built: bool,
}

const SERVING: u8 = 1;
const BUILDING: u8 = 1 << 1;
const TRUNCATED: u8 = 1 << 2;
const BUILD_OWED: u8 = 1 << 3;
const SERVING_VIEW_ONLY: u8 = 1 << 4;
const BUILDING_VIEW_ONLY: u8 = 1 << 5;
const LIVE_UNTIL_BUILT: u8 = 1 << 6;
const KNOWN: u8 = SERVING
    | BUILDING
    | TRUNCATED
    | BUILD_OWED
    | SERVING_VIEW_ONLY
    | BUILDING_VIEW_ONLY
    | LIVE_UNTIL_BUILT;

fn is_view_only(generation: &Option<Generation>) -> bool {
    generation
        .as_ref()
        .is_some_and(|generation| generation.role == ViewRole::ViewOnly)
}

impl GenerationRecord {
    /// The record's bytes: a flags byte, then the serving and the building
    /// generation where present, each its ID and its version ID's length
    /// as ordered uvarints and the version ID's bytes, then how many sources it
    /// has and each one's short ID, as ordered uvarints. A generation a switch
    /// fills sets its view-only flag; a record without one is a rebuild's.
    pub fn encode(&self) -> Vec<u8> {
        let flags = [
            (self.serving.is_some(), SERVING),
            (self.building.is_some(), BUILDING),
            (self.truncated, TRUNCATED),
            (self.build_owed, BUILD_OWED),
            (is_view_only(&self.serving), SERVING_VIEW_ONLY),
            (is_view_only(&self.building), BUILDING_VIEW_ONLY),
            (self.live_until_built, LIVE_UNTIL_BUILT),
        ]
        .iter()
        .filter(|(set, _)| *set)
        .fold(0, |flags, (_, bit)| flags | bit);
        let mut bytes = vec![flags];
        for generation in [&self.serving, &self.building].into_iter().flatten() {
            bytes = encode_uvarint_ascending(bytes, generation.id);
            bytes = encode_uvarint_ascending(bytes, generation.version_id.len() as u64);
            bytes.extend_from_slice(generation.version_id.as_bytes());
            bytes = encode_uvarint_ascending(bytes, generation.sources.len() as u64);
            for source in &generation.sources {
                bytes = encode_uvarint_ascending(bytes, u64::from(*source));
            }
        }
        bytes
    }

    /// The record `bytes` hold, or why they are not one.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let (&flags, mut rest) = bytes
            .split_first()
            .ok_or_else(|| Error::CorruptGenerationRecord("empty record".into()))?;
        if flags & !KNOWN != 0 {
            return Err(Error::CorruptGenerationRecord(format!(
                "unknown flags {flags:#04x}"
            )));
        }
        let mut read = |present: bool, view_only: bool| -> Result<Option<Generation>> {
            if !present {
                return Ok(None);
            }
            let (after, id) = decode_uvarint_ascending(rest).map_err(corrupt)?;
            let (after, len) = decode_uvarint_ascending(after).map_err(corrupt)?;
            let len = usize::try_from(len).map_err(corrupt)?;
            let version = after
                .get(..len)
                .ok_or_else(|| Error::CorruptGenerationRecord("version ID cut short".into()))?;
            let version_id = String::from_utf8(version.to_vec()).map_err(corrupt)?;
            let (mut after, count) = decode_uvarint_ascending(&after[len..]).map_err(corrupt)?;
            let mut sources = Vec::new();
            for _ in 0..count {
                let (left, source) = decode_uvarint_ascending(after).map_err(corrupt)?;
                sources.push(u32::try_from(source).map_err(corrupt)?);
                after = left;
            }
            rest = after;
            let role = if view_only {
                ViewRole::ViewOnly
            } else {
                ViewRole::Maintains
            };
            Ok(Some(Generation {
                id,
                version_id,
                role,
                sources,
            }))
        };
        let serving = read(flags & SERVING != 0, flags & SERVING_VIEW_ONLY != 0)?;
        let building = read(flags & BUILDING != 0, flags & BUILDING_VIEW_ONLY != 0)?;
        if !rest.is_empty() {
            return Err(Error::CorruptGenerationRecord("trailing bytes".into()));
        }
        Ok(Self {
            serving,
            building,
            truncated: flags & TRUNCATED != 0,
            build_owed: flags & BUILD_OWED != 0,
            live_until_built: flags & LIVE_UNTIL_BUILT != 0,
        })
    }
}

fn corrupt<E>(error: E) -> Error
where
    E: std::fmt::Display,
{
    Error::CorruptGenerationRecord(error.to_string())
}

/// The record of the view `view` with a validated get: a transaction that
/// decides on it aborts when another changes it first.
pub async fn read_record(headstore: &NamespaceView, view: u32) -> Result<GenerationRecord> {
    match headstore.get(&ViewGenerationKey::new(view).bytes()).await? {
        Some(bytes) => GenerationRecord::decode(&bytes),
        None => Ok(GenerationRecord::default()),
    }
}

/// The generation queries of the view `view` read, as a snapshot read that
/// decides nothing and is never validated.
pub async fn serving_generation(headstore: &NamespaceView, view: u32) -> Result<Option<u64>> {
    match headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    {
        Some(bytes) => Ok(GenerationRecord::decode(&bytes)?
            .serving
            .map(|generation| generation.id)),
        None => Ok(None),
    }
}

/// Whether queries of the stored view `view` run live, as it was `OnDemand`
/// and no build of it has completed since. Read like [`serving_generation`].
pub async fn runs_live(headstore: &NamespaceView, view: u32) -> Result<bool> {
    match headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    {
        Some(bytes) => Ok(GenerationRecord::decode(&bytes)?.live_until_built),
        None => Ok(false),
    }
}

/// Writes the record of the view `view`.
pub async fn write_record(
    headstore: &NamespaceView,
    view: u32,
    record: &GenerationRecord,
) -> Result<()> {
    headstore
        .set(&ViewGenerationKey::new(view).bytes(), &record.encode())
        .await?;
    Ok(())
}

/// Removes the record of the view `view`, with the view.
pub async fn delete_record(headstore: &NamespaceView, view: u32) -> Result<()> {
    headstore
        .delete(&ViewGenerationKey::new(view).bytes())
        .await?;
    Ok(())
}
