//! Classification of changes to fields that already exist in a collection version.

use rapidhash::{HashSetExt, RapidHashSet};

use crate::{CType, CollectionVersion, FieldDescription, FieldKind};

/// A property of an existing field that a patch can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldMutationProperty {
    Name,
    Kind,
    CrdtType,
    DefaultValue,
    Size,
    Immutable,
    RelationName,
    IsPrimary,
    PolicyRelation,
}

/// Why a patch may not apply an existing field's changes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExistingFieldMutationRefusal {
    #[error("mutating an existing field is not supported. ProposedName: {proposed_name}")]
    Unsupported {
        proposed_name: String,
        properties: RapidHashSet<FieldMutationProperty>,
    },

    #[error("existing field changes require a lens migration. Field: {field}")]
    LensRequired { field: String },

    #[error("changing an existing field's kind requires a lens that converts its values; this lens is empty. Field: {field}")]
    KindLensEmpty { field: String },

    #[error("renaming an existing field requires a lens that moves its values to the new name; this lens is empty. Field: {field}")]
    RenameLensEmpty { field: String },

    #[error("existing field changes require a lens migration; the lens registered for this version was not found. Lens: {lens}")]
    LensNotFound { lens: String },

    #[error("making an existing nillable field non-nillable is not supported, since documents without a value would read null from it. Field: {field}")]
    DropsNillability { field: String },
}

/// The changes a patch made to one existing field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingFieldMutation {
    field_id: String,
    old_name: String,
    proposed_name: String,
    properties: RapidHashSet<FieldMutationProperty>,
    relation: bool,
    new_kind_is_none: bool,
    new_crdt_is_none: bool,
    /// A nillable kind becomes a non-nillable one, which stored documents
    /// without a value would contradict, as `validate_new_field_nillable`
    /// refuses for an added field.
    drops_nillability: bool,
}

impl ExistingFieldMutation {
    /// The refusal for changes outside the supported name, kind and CRDT path.
    pub fn refusal(&self) -> Option<ExistingFieldMutationRefusal> {
        if !self.is_supported_migration() {
            return Some(self.unsupported());
        }
        self.drops_nillability
            .then(|| ExistingFieldMutationRefusal::DropsNillability {
                field: self.proposed_name.clone(),
            })
    }

    /// Whether the change gives the field another kind.
    pub fn changes_kind(&self) -> bool {
        self.properties.contains(&FieldMutationProperty::Kind)
    }

    /// Whether the change renames the field.
    pub fn renames(&self) -> bool {
        self.properties.contains(&FieldMutationProperty::Name)
    }

    /// The refusal for any change where no lens migration can carry it.
    pub fn unsupported(&self) -> ExistingFieldMutationRefusal {
        ExistingFieldMutationRefusal::Unsupported {
            proposed_name: self.proposed_name.clone(),
            properties: self.properties.clone(),
        }
    }

    /// Whether the change is supported only with a lens migration.
    pub fn requires_lens(&self) -> bool {
        !self.properties.is_empty() && self.is_supported_migration() && !self.drops_nillability
    }

    /// The field name used in a missing-migration refusal.
    pub fn field_name(&self) -> &str {
        &self.proposed_name
    }

    /// The stable field identity the mutation keeps.
    pub fn field_id(&self) -> &str {
        &self.field_id
    }

    fn is_supported_migration(&self) -> bool {
        !self.properties.is_empty()
            && !self.relation
            && self.old_name != "_docID"
            && !self.proposed_name.is_empty()
            && !self.new_kind_is_none
            && !self.new_crdt_is_none
            && self.properties.iter().all(|property| {
                matches!(
                    property,
                    FieldMutationProperty::Name
                        | FieldMutationProperty::Kind
                        | FieldMutationProperty::CrdtType
                )
            })
    }
}

/// Every existing field changed by `new`, matched by stable field ID.
pub fn existing_field_mutations(
    old: &CollectionVersion,
    new: &CollectionVersion,
) -> Vec<ExistingFieldMutation> {
    let old_by_id: rapidhash::RapidHashMap<&str, &FieldDescription> = old
        .fields
        .iter()
        .map(|field| (field.id.as_str(), field))
        .collect();

    new.fields
        .iter()
        .filter(|field| !field.id.is_empty())
        .filter_map(|new_field| {
            let old_field = old_by_id.get(new_field.id.as_str())?;
            mutation_between(old_field, new_field)
        })
        .collect()
}

fn mutation_between(
    old: &FieldDescription,
    new: &FieldDescription,
) -> Option<ExistingFieldMutation> {
    let mut properties = RapidHashSet::new();
    if old.name != new.name {
        properties.insert(FieldMutationProperty::Name);
    }
    if old.kind != new.kind {
        properties.insert(FieldMutationProperty::Kind);
    }
    if old.crdt_type != new.crdt_type {
        properties.insert(FieldMutationProperty::CrdtType);
    }
    if old.default_value != new.default_value {
        properties.insert(FieldMutationProperty::DefaultValue);
    }
    if old.size != new.size {
        properties.insert(FieldMutationProperty::Size);
    }
    if old.immutable != new.immutable {
        properties.insert(FieldMutationProperty::Immutable);
    }
    if old.relation_name != new.relation_name {
        properties.insert(FieldMutationProperty::RelationName);
    }
    if old.is_primary != new.is_primary {
        properties.insert(FieldMutationProperty::IsPrimary);
    }
    if old.policy_relation != new.policy_relation {
        properties.insert(FieldMutationProperty::PolicyRelation);
    }
    if properties.is_empty() {
        return None;
    }

    Some(ExistingFieldMutation {
        field_id: new.id.clone(),
        old_name: old.name.clone(),
        proposed_name: new.name.clone(),
        properties,
        relation: old.kind.is_relation()
            || new.kind.is_relation()
            || old.relation_name.is_some()
            || new.relation_name.is_some(),
        new_kind_is_none: matches!(new.kind, FieldKind::Scalar(crate::ScalarKind::None)),
        new_crdt_is_none: matches!(new.crdt_type, CType::None),
        // A list's elements are nillable apart from the list itself, so
        // `[Int]` to `[Int!]` drops nillability too.
        drops_nillability: (old.kind.is_nillable() && !new.kind.is_nillable())
            || (old.kind.has_nillable_elements()
                && matches!(new.kind, FieldKind::ScalarArray(_))
                && !new.kind.has_nillable_elements()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FieldKind, ScalarKind};

    fn collection(field: FieldDescription) -> CollectionVersion {
        CollectionVersion::new("Users", "version", "root", vec![field])
    }

    #[test]
    fn name_kind_and_crdt_changes_require_a_lens() {
        let old_field =
            FieldDescription::new("field-id", "age", FieldKind::int(), CType::LwwRegister);
        let new_field =
            FieldDescription::new("field-id", "years", FieldKind::float64(), CType::PnCounter);
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the field changed");
        assert!(
            mutation.requires_lens(),
            "the change is supported with a lens"
        );

        assert_eq!(mutation.field_id(), "field-id");
        assert_eq!(mutation.field_name(), "years");
    }

    #[test]
    fn a_nillable_field_cannot_become_non_nillable() {
        let old_field =
            FieldDescription::new("field-id", "age", FieldKind::int(), CType::LwwRegister);
        let new_field = FieldDescription::new(
            "field-id",
            "age",
            FieldKind::Scalar(ScalarKind::Int),
            CType::LwwRegister,
        );
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the kind changed");

        assert!(!mutation.requires_lens());
        assert_eq!(
            mutation.refusal(),
            Some(ExistingFieldMutationRefusal::DropsNillability {
                field: "age".into()
            })
        );
    }

    #[test]
    fn a_list_of_nillable_elements_cannot_become_one_of_non_nillable_elements() {
        let old_field = FieldDescription::new(
            "field-id",
            "scores",
            FieldKind::ScalarArray(crate::ScalarArrayKind::NillableIntArray),
            CType::LwwRegister,
        );
        let new_field = FieldDescription::new(
            "field-id",
            "scores",
            FieldKind::ScalarArray(crate::ScalarArrayKind::IntArray),
            CType::LwwRegister,
        );
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the kind changed");

        assert_eq!(
            mutation.refusal(),
            Some(ExistingFieldMutationRefusal::DropsNillability {
                field: "scores".into()
            })
        );
    }

    #[test]
    fn an_added_version_refuses_even_a_lensed_change() {
        let old_field =
            FieldDescription::new("field-id", "name", FieldKind::string(), CType::LwwRegister);
        let mut new_field = old_field.clone();
        new_field.name = "fullName".into();
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the name changed");

        assert!(mutation.requires_lens());
        assert_eq!(
            mutation.unsupported().to_string(),
            "mutating an existing field is not supported. ProposedName: fullName"
        );
    }

    #[test]
    fn metadata_changes_keep_the_go_compatible_refusal() {
        let old_field = FieldDescription::new(
            "field-id",
            "tags",
            FieldKind::string_array(),
            CType::LwwRegister,
        );
        let new_field = old_field.clone().with_size(2);
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the size changed");

        assert!(!mutation.requires_lens());
        assert_eq!(
            mutation
                .refusal()
                .expect("the change is refused")
                .to_string(),
            "mutating an existing field is not supported. ProposedName: tags"
        );
    }

    #[test]
    fn removing_a_required_field_part_is_refused() {
        let old_field =
            FieldDescription::new("field-id", "name", FieldKind::string(), CType::LwwRegister);
        let new_field = FieldDescription::new(
            "field-id",
            "name",
            FieldKind::Scalar(ScalarKind::None),
            CType::LwwRegister,
        );
        let mutation = existing_field_mutations(&collection(old_field), &collection(new_field))
            .pop()
            .expect("the kind changed");

        assert!(!mutation.requires_lens());
        assert!(mutation.refusal().is_some());
    }
}
