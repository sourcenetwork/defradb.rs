//! Which objects' standing an operation that withdraws nothing can change.
//!
//! A grant or a first create changes no other operation's validity (see
//! `state`), so what it changes for a document is only what the document's
//! permissions read of it: whether an actor holds a relation on the object
//! it names, and whether that object exists. A permission reads relations
//! of its own object, of the objects its usersets take members from, and of
//! the objects its arrows follow through the links its create carries, and
//! so on from those. So the objects it can change are the one it names and
//! every object that reaches that one through usersets and links.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Action, Domain, LogState, Subject};

impl<D> LogState<D>
where
    D: Domain,
{
    /// `objects` and every object of the log whose permissions can read a
    /// relation or the existence of one of them: through a userset any grant
    /// names, valid or not, or through a link any create carries, at any
    /// depth. Revisions are not consulted, so this may name more objects than
    /// a revision in force lets reach them, never fewer.
    pub fn reaching<'o, I>(&self, objects: I) -> BTreeSet<D::Object>
    where
        I: IntoIterator<Item = &'o D::Object>,
        D::Object: 'o,
    {
        let mut readers: BTreeMap<&D::Object, Vec<&D::Object>> = BTreeMap::new();
        for op in self.log().operations() {
            match &op.action {
                Action::Grant(tuple) | Action::Revoke(tuple) => {
                    if let Subject::Userset { object, .. } = &tuple.subject {
                        readers.entry(object).or_default().push(&tuple.object);
                    }
                }
                Action::Create(create) => {
                    for link in &create.links {
                        readers
                            .entry(&link.object)
                            .or_default()
                            .push(&create.object);
                    }
                }
                Action::Bump(_) => {}
            }
        }
        let mut reached: BTreeSet<D::Object> = BTreeSet::new();
        let mut stack: Vec<&D::Object> = objects.into_iter().collect();
        while let Some(object) = stack.pop() {
            if reached.insert(object.clone()) {
                stack.extend(readers.get(object).into_iter().flatten().copied());
            }
        }
        reached
    }
}
