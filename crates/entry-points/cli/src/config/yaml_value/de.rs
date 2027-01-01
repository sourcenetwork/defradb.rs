//! Deserialization of [`YamlValue`] from `serde-saphyr` and into typed config structs.

use std::fmt;

use serde::de::{self, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::{YamlMap, YamlValue, YamlValueError};

impl<'de> Deserialize<'de> for YamlValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct YamlValueVisitor;

        impl<'de> Visitor<'de> for YamlValueVisitor {
            type Value = YamlValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a YAML value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Int(value))
            }

            fn visit_u64<E>(self, value: u64) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Uint(value))
            }

            fn visit_f64<E>(self, value: f64) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Float(value))
            }

            fn visit_str<E>(self, value: &str) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::String(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::String(value))
            }

            fn visit_unit<E>(self) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Null)
            }

            fn visit_none<E>(self) -> Result<YamlValue, E>
            where
                E: de::Error,
            {
                Ok(YamlValue::Null)
            }

            fn visit_some<D>(self, deserializer: D) -> Result<YamlValue, D::Error>
            where
                D: Deserializer<'de>,
            {
                YamlValue::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut access: A) -> Result<YamlValue, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut items = Vec::new();
                while let Some(item) = access.next_element()? {
                    items.push(item);
                }
                Ok(YamlValue::Seq(items))
            }

            fn visit_map<A>(self, mut access: A) -> Result<YamlValue, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut map = YamlMap::new();
                while let Some((key, value)) = access.next_entry::<YamlValue, YamlValue>()? {
                    if map.contains_value_key(&key) {
                        return Err(de::Error::custom(match key {
                            YamlValue::String(key) => format!("duplicate entry with key \"{key}\""),
                            _ => "duplicate entry with non-string key".to_owned(),
                        }));
                    }
                    map.insert_value(key, value);
                }
                Ok(YamlValue::Map(map))
            }
        }

        deserializer.deserialize_any(YamlValueVisitor)
    }
}

impl<'de> Deserializer<'de> for YamlValue {
    type Error = YamlValueError;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::Null => visitor.visit_unit(),
            Self::Bool(b) => visitor.visit_bool(b),
            Self::Int(i) => visitor.visit_i64(i),
            Self::Uint(u) => visitor.visit_u64(u),
            Self::Float(f) => visitor.visit_f64(f),
            Self::String(s) => visitor.visit_string(s),
            Self::Seq(items) => visitor.visit_seq(OwnedSeqAccess(items.into_iter())),
            Self::Map(map) => visitor.visit_map(OwnedMapAccess {
                iter: map.into_iter(),
                value: None,
            }),
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::Null => visitor.visit_none(),
            other => visitor.visit_some(other),
        }
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::Seq(items) => visitor.visit_seq(OwnedSeqAccess(items.into_iter())),
            Self::Null => visitor.visit_seq(OwnedSeqAccess(Vec::new().into_iter())),
            other => Err(de::Error::invalid_type(other.unexpected(), &visitor)),
        }
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::Map(map) => visitor.visit_map(OwnedMapAccess {
                iter: map.into_iter(),
                value: None,
            }),
            Self::Null => visitor.visit_map(OwnedMapAccess {
                iter: YamlMap::new().into_iter(),
                value: None,
            }),
            other => Err(de::Error::invalid_type(other.unexpected(), &visitor)),
        }
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::String(variant) => visitor.visit_enum(variant.into_deserializer()),
            other => Err(de::Error::invalid_type(other.unexpected(), &visitor)),
        }
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_f64(visitor)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self {
            Self::Float(f) => visitor.visit_f64(f),
            Self::Int(i) => visitor.visit_f64(i as f64),
            Self::Uint(u) => visitor.visit_f64(u as f64),
            other => Err(de::Error::invalid_type(other.unexpected(), &visitor)),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 char str string bytes byte_buf
        unit unit_struct tuple tuple_struct identifier ignored_any
    }
}

struct OwnedSeqAccess(std::vec::IntoIter<YamlValue>);

impl<'de> SeqAccess<'de> for OwnedSeqAccess {
    type Error = YamlValueError;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: DeserializeSeed<'de>,
    {
        match self.0.next() {
            Some(value) => seed.deserialize(value).map(Some),
            None => Ok(None),
        }
    }
}

struct OwnedMapAccess {
    iter: std::vec::IntoIter<(YamlValue, YamlValue)>,
    value: Option<YamlValue>,
}

impl<'de> MapAccess<'de> for OwnedMapAccess {
    type Error = YamlValueError;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((key, value)) => {
                self.value = Some(value);
                seed.deserialize(key).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: DeserializeSeed<'de>,
    {
        let value = self
            .value
            .take()
            .expect("next_value_seed called before next_key_seed");
        seed.deserialize(value)
    }
}
