use crate::mapper::{Requestable, Select};

/// What a commit query reads below each commit it lists: the `links` and
/// `heads` it resolves, each with what it reads below them in turn, and
/// whether it loads the commit's `signature`. The default reads nothing
/// below a commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitShape {
    /// What each linked commit carries, when `links` is read.
    pub links: Option<Box<CommitShape>>,
    /// What each head commit carries, when `heads` is read.
    pub heads: Option<Box<CommitShape>>,
    /// Whether the commit's signature is loaded.
    pub signature: bool,
}

impl CommitShape {
    /// What a commit selection (`_commits`, `_version`, or a `links` or
    /// `heads` inside one) reads below each commit. Every nested selection
    /// of one field is merged, whatever its alias, so one load serves them
    /// all; an aggregate over `links` or `heads` (`_count(links: {})`) reads
    /// that list one level down.
    pub fn of(select: &Select) -> Self {
        let mut shape = Self::default();
        for requestable in &select.fields {
            match requestable {
                Requestable::Select(nested) => {
                    shape.read(&nested.field.name, || Self::of(nested));
                }
                Requestable::Aggregate(aggregate) => {
                    for target in &aggregate.targets {
                        let names = std::iter::once(target.host_name.as_str())
                            .chain(target.field_name.as_deref());
                        for name in names {
                            shape.read(name, Self::default);
                        }
                    }
                }
                Requestable::Field(_)
                | Requestable::Similarity(_)
                | Requestable::FullTextSearch(_) => {}
            }
        }
        shape
    }

    /// Read the nested field `name`, with `below` read under each commit
    /// of a `links` or `heads` list; other names read nothing.
    fn read<F>(&mut self, name: &str, below: F)
    where
        F: FnOnce() -> Self,
    {
        match name {
            "links" => merge_into(&mut self.links, below()),
            "heads" => merge_into(&mut self.heads, below()),
            "signature" => self.signature = true,
            _ => {}
        }
    }

    /// Widen this shape to read everything `other` reads too.
    fn merge(&mut self, other: Self) {
        if let Some(links) = other.links {
            merge_into(&mut self.links, *links);
        }
        if let Some(heads) = other.heads {
            merge_into(&mut self.heads, *heads);
        }
        self.signature |= other.signature;
    }
}

/// Widen the shape in `slot` by `shape`, reading `shape` alone when the
/// slot read nothing.
fn merge_into(slot: &mut Option<Box<CommitShape>>, shape: CommitShape) {
    match slot {
        Some(existing) => existing.merge(shape),
        None => *slot = Some(Box::new(shape)),
    }
}
