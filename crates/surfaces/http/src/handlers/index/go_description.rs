use schema::IndexKind;
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};

use super::go_api::{GoIndexDescription, GoIndexedFieldDescription};

#[derive(Serialize)]
struct Ordered<'description> {
    #[serde(rename = "Unique")]
    unique: bool,
    #[serde(rename = "Fields")]
    fields: &'description [GoIndexedFieldDescription],
}

#[derive(Serialize)]
struct Vector<'description> {
    #[serde(rename = "Fields")]
    fields: FieldNames<'description>,
    #[serde(flatten)]
    configuration: &'description schema::VectorIndexDescription,
}

struct FieldNames<'description>(&'description [GoIndexedFieldDescription]);

impl Serialize for FieldNames<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for field in self.0 {
            sequence.serialize_element(&field.name)?;
        }
        sequence.end()
    }
}

impl Serialize for GoIndexDescription {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut output = serializer.serialize_struct("IndexDescription", 6)?;
        output.serialize_field("Name", &self.name)?;
        output.serialize_field("ID", &self.id)?;
        output.serialize_field("Fields", &self.fields)?;
        match &self.kind {
            IndexKind::Ordered(configuration) => {
                output.serialize_field("Kind", &0u8)?;
                output.serialize_field(
                    "KindDescription",
                    &Ordered {
                        unique: configuration.unique,
                        fields: &self.fields,
                    },
                )?;
            }
            IndexKind::Vector(configuration) => {
                output.serialize_field("Kind", &1u8)?;
                output.serialize_field(
                    "KindDescription",
                    &Vector {
                        fields: FieldNames(&self.fields),
                        configuration,
                    },
                )?;
            }
            IndexKind::FullText(configuration) => {
                output.serialize_field("Kind", &2u8)?;
                output.serialize_field("KindDescription", configuration)?;
            }
        }
        output.serialize_field("Unique", &self.unique)?;
        output.end()
    }
}
