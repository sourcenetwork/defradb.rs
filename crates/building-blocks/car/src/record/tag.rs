//! Tags: the fixed strings records use to name their kind.
//!
//! A tag writes one exact string and refuses any other on the way back, so a
//! record mislabelled as another kind never reads as that kind.

use std::marker::PhantomData;

use serde::{de::Visitor, Deserialize, Deserializer, Serialize, Serializer};

/// A fixed string a record field must hold.
pub trait Tag {
    /// The string.
    const VALUE: &'static str;
}

/// One field holding its tag's `VALUE`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tagged<T>(PhantomData<T>);

impl<T> Tagged<T> {
    /// The tag for structures built in memory.
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T> Serialize for Tagged<T>
where
    T: Tag,
{
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(T::VALUE)
    }
}

impl<'de, T> Deserialize<'de> for Tagged<T>
where
    T: Tag,
{
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct Expect<T>(PhantomData<T>);

        impl<T> Visitor<'_> for Expect<T>
        where
            T: Tag,
        {
            type Value = Tagged<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(formatter, "the string {:?}", T::VALUE)
            }

            fn visit_str<E>(self, value: &str) -> std::result::Result<Tagged<T>, E>
            where
                E: serde::de::Error,
            {
                if value == T::VALUE {
                    Ok(Tagged::new())
                } else {
                    Err(E::custom(format!(
                        "expected {:?}, found {value:?}",
                        T::VALUE
                    )))
                }
            }
        }

        deserializer.deserialize_str(Expect(PhantomData))
    }
}

macro_rules! tags {
    ($($(#[$attribute:meta])* $name:ident = $value:literal),+ $(,)?) => {
        $(
            $(#[$attribute])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct $name;

            impl $name {
                /// The string this tag holds.
                pub const VALUE: &'static str = $value;
            }

            impl Tag for $name {
                const VALUE: &'static str = Self::VALUE;
            }
        )+
    };
}

tags! {
    /// The record kind of a backup header.
    HeaderTag = "header",
    /// The record kind of a document entry.
    DocTag = "doc",
    /// The record kind of a collection entry.
    CollTag = "coll",
    /// The record kind of a state record.
    StateTag = "state",
    /// The record kind of a trailer.
    TrailerTag = "trailer",
    /// The state kind of a collection version.
    VersionTag = "version",
    /// The state kind of a policy.
    PolicyTag = "policy",
    /// The state kind of a relationship.
    RelationshipTag = "relationship",
    /// The state kind of a lens configuration.
    LensTag = "lens",
    /// The state kind of an object awaiting its owner.
    AwaitedTag = "awaited",
}
