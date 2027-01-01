//! A view's three local settings: how this node stores its output
//! (`ViewStorage`), whether it merges competing group heads by running the
//! view again (`ViewHeadMerge`), and which source versions it keeps for the
//! view (`ViewSourceRetention`).
//!
//! They belong to this node's record of a view version: never synced, never
//! in a definition block, never part of a version ID. Each is written by its
//! name, as a JSON string (`"ViewStorage": "OnDemand"`).

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// One of the three settings: its field name, its directive and its values.
pub trait ViewSetting: Copy + Eq + Default + 'static {
    /// The setting's field on a collection version.
    const FIELD: &'static str;
    /// The SDL directive that sets it, without its `@`.
    const DIRECTIVE: &'static str;
    /// Every value, in declaration order.
    const ALL: &'static [Self];

    /// The value's name.
    fn name(self) -> &'static str;

    /// The value `name` names, if any.
    fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|value| value.name() == name)
    }

    /// Every value's name, joined as the refusals list them.
    fn allowed() -> String {
        Self::ALL
            .iter()
            .map(|value| value.name())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The refusal of `value`, which is none of this setting's names, as a
    /// patch reports it.
    fn patch_refusal(value: &str) -> String {
        format!(
            "{} '{value}' is not one of {}",
            Self::FIELD,
            Self::allowed()
        )
    }

    /// The refusal of `value` as a directive's `mode`.
    fn directive_refusal(value: &str) -> String {
        format!(
            "invalid @{} mode '{value}': expected one of {}",
            Self::DIRECTIVE,
            Self::allowed()
        )
    }
}

/// How this node holds a view's output. For what changing it costs, see
/// [`CollectionVersion::view_storage`](crate::CollectionVersion::view_storage).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewStorage {
    /// The output is stored as plain rows. The view does not sync with peers,
    /// so it includes the encrypted source documents this node can decrypt.
    Dagless,
    /// Nothing is stored: each query runs the view live, and the view does not
    /// sync with peers, so it includes the encrypted source documents this
    /// node can decrypt.
    OnDemand,
    /// The output is stored as blocks with a tree over them, which is what
    /// syncs with peers and takes many times the space of plain rows. A view
    /// that can sync leaves out every source document with an encrypted field,
    /// even one the view does not read, whatever keys this node holds, as its
    /// output reaches peers unencrypted. Also what a collection that is not a
    /// view reports.
    #[default]
    Materialized,
}

impl ViewStorage {
    /// What a view added on this node is stored as when nothing says.
    pub const ADDED: Self = Self::Dagless;
    /// What a view's first version received from a peer is stored as: nothing,
    /// so no node stores another's view without being told to.
    pub const RECEIVED: Self = Self::OnDemand;

    /// Whether this node stores the view's output.
    pub fn is_stored(self) -> bool {
        self != Self::OnDemand
    }
}

impl ViewSetting for ViewStorage {
    const FIELD: &'static str = "ViewStorage";
    const DIRECTIVE: &'static str = "storage";
    const ALL: &'static [Self] = &[Self::Dagless, Self::OnDemand, Self::Materialized];

    fn name(self) -> &'static str {
        match self {
            Self::Dagless => "Dagless",
            Self::OnDemand => "OnDemand",
            Self::Materialized => "Materialized",
        }
    }
}

/// Whether this node merges competing group heads by running the view again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewHeadMerge {
    /// Serve the winning head.
    #[default]
    Off,
    /// Fetch what differs and run the view again.
    ReExecute,
}

impl ViewSetting for ViewHeadMerge {
    const FIELD: &'static str = "ViewHeadMerge";
    const DIRECTIVE: &'static str = "headMerge";
    const ALL: &'static [Self] = &[Self::Off, Self::ReExecute];

    fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::ReExecute => "ReExecute",
        }
    }
}

/// Which source versions this node keeps for the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewSourceRetention {
    /// Every version of every document a group version ever named.
    PreserveHistory,
    /// Nothing extra.
    #[default]
    NoHistory,
}

impl ViewSetting for ViewSourceRetention {
    const FIELD: &'static str = "ViewSourceRetention";
    const DIRECTIVE: &'static str = "sourceRetention";
    const ALL: &'static [Self] = &[Self::PreserveHistory, Self::NoHistory];

    fn name(self) -> &'static str {
        match self {
            Self::PreserveHistory => "PreserveHistory",
            Self::NoHistory => "NoHistory",
        }
    }
}

/// The three settings of one view version, as this node holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ViewSettings {
    /// How the view's output is held.
    pub storage: ViewStorage,
    /// Whether competing heads are merged by running the view again.
    pub head_merge: ViewHeadMerge,
    /// Which source versions are kept.
    pub source_retention: ViewSourceRetention,
}

fn serialize_setting<S, T>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: ViewSetting,
{
    serializer.serialize_str(value.name())
}

struct SettingVisitor<T> {
    setting: std::marker::PhantomData<T>,
}

impl<T> SettingVisitor<T> {
    fn new() -> Self {
        Self {
            setting: std::marker::PhantomData,
        }
    }
}

impl<'de, T> Visitor<'de> for SettingVisitor<T>
where
    T: ViewSetting,
{
    type Value = T;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "one of {}", T::allowed())
    }

    fn visit_str<E>(self, value: &str) -> Result<T, E>
    where
        E: de::Error,
    {
        T::parse(value).ok_or_else(|| E::custom(T::patch_refusal(value)))
    }
}

macro_rules! setting_serde {
    ($setting:ty) => {
        impl Serialize for $setting {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serialize_setting(self, serializer)
            }
        }
    };
}

setting_serde!(ViewStorage);
setting_serde!(ViewHeadMerge);
setting_serde!(ViewSourceRetention);

impl<'de> Deserialize<'de> for ViewHeadMerge {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(SettingVisitor::new())
    }
}

impl<'de> Deserialize<'de> for ViewSourceRetention {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(SettingVisitor::new())
    }
}

/// Reads `ViewStorage` by name, and a record stored before it replaced
/// `IsMaterialized` by that flag: true is `Materialized`, false `OnDemand`.
struct StorageVisitor;

impl<'de> Visitor<'de> for StorageVisitor {
    type Value = ViewStorage;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "one of {}", ViewStorage::allowed())
    }

    fn visit_str<E>(self, value: &str) -> Result<ViewStorage, E>
    where
        E: de::Error,
    {
        SettingVisitor::<ViewStorage>::new().visit_str(value)
    }

    fn visit_bool<E>(self, materialized: bool) -> Result<ViewStorage, E>
    where
        E: de::Error,
    {
        Ok(if materialized {
            ViewStorage::Materialized
        } else {
            ViewStorage::OnDemand
        })
    }
}

impl<'de> Deserialize<'de> for ViewStorage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StorageVisitor)
    }
}
