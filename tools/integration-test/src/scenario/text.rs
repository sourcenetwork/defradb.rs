use serde::{Deserialize, Serialize};

/// A string argument that may name a captured value: plain text, a
/// reference to a capture, pieces joined together, or a DocID written
/// another way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Plain(String),
    Ref {
        #[serde(rename = "$ref")]
        name: String,
    },
    Concat {
        #[serde(rename = "$concat")]
        parts: Vec<Text>,
    },
    Spelled {
        #[serde(rename = "$docIdSpelling")]
        spelling: DocIdSpelling,
        of: Box<Text>,
    },
}

/// A way to write a DocID other than its canonical `bae-<uuid>` text. Each
/// parses to the same document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DocIdSpelling {
    Capitals,
    Unhyphenated,
    Braced,
    Urn,
    /// The version written in another multibase.
    OtherBase,
}

impl DocIdSpelling {
    pub const ALL: [Self; 5] = [
        Self::Capitals,
        Self::Unhyphenated,
        Self::Braced,
        Self::Urn,
        Self::OtherBase,
    ];

    /// `doc_id`, which must be canonical, written this way. `None` when it is
    /// not a `bae-<uuid>` DocID.
    pub fn spell(self, doc_id: &str) -> Option<String> {
        let uuid = doc_id
            .strip_prefix("bae-")
            .filter(|uuid| uuid.len() == 36)?;
        Some(match self {
            Self::Capitals => format!("bae-{}", uuid.to_ascii_uppercase()),
            Self::Unhyphenated => format!("bae-{}", uuid.replace('-', "")),
            Self::Braced => format!("bae-{{{uuid}}}"),
            Self::Urn => format!("bae-urn:uuid:{uuid}"),
            Self::OtherBase => format!("f01-{uuid}"),
        })
    }
}

impl Default for Text {
    fn default() -> Self {
        Self::Plain(String::new())
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::Plain(text.to_owned())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

impl Text {
    /// The DocID `of` names, written as `spelling`.
    pub fn spelled(spelling: DocIdSpelling, of: Text) -> Self {
        Self::Spelled {
            spelling,
            of: Box::new(of),
        }
    }

    pub fn reference(name: &str) -> Self {
        Self::Ref {
            name: name.to_owned(),
        }
    }

    pub fn concat<I>(parts: I) -> Self
    where
        I: IntoIterator<Item = Text>,
    {
        Self::Concat {
            parts: parts.into_iter().collect(),
        }
    }

    /// The plain pieces of the text joined, without what references name.
    pub fn literal(&self) -> String {
        match self {
            Self::Plain(text) => text.clone(),
            Self::Ref { .. } => String::new(),
            Self::Concat { parts } => parts.iter().map(Self::literal).collect(),
            Self::Spelled { .. } => String::new(),
        }
    }

    /// The text of a plain value. References are resolved before an op runs,
    /// so an op only ever sees plain text.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            _ => "",
        }
    }
}
