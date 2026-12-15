use std::collections::BTreeSet;

use crate::policy_yaml::PolicyRelation;

/// One subject shape a relation's `types` admits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubjectType {
    /// `actor` or `actor:individual`.
    Actor,
    /// A bare resource: an object of it, followed by arrows.
    Object(String),
    /// `resource->relation`: the members of a relation on an object.
    Userset(String, String),
}

impl SubjectType {
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text == "actor" || text == "actor:individual" {
            return Self::Actor;
        }
        match text.split_once("->") {
            Some((resource, relation)) => {
                Self::Userset(resource.trim().to_owned(), relation.trim().to_owned())
            }
            None => Self::Object(text.to_owned()),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Actor => "actor".to_owned(),
            Self::Object(resource) => resource.clone(),
            Self::Userset(resource, relation) => format!("{resource}->{relation}"),
        }
    }
}

/// The subject shapes `relation` admits. A relation with none is refused by
/// [`super::typed::check_types`] before anything reads its types.
pub fn subject_types(relation: &PolicyRelation) -> BTreeSet<SubjectType> {
    relation
        .types
        .iter()
        .map(|ty| SubjectType::parse(ty))
        .collect()
}
