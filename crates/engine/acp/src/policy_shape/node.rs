use std::fmt;

/// A relation or permission of a resource: one node of the management graph.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Node {
    pub resource: String,
    pub name: String,
}

impl Node {
    pub fn new(resource: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            resource: resource.into(),
            name: name.into(),
        }
    }
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.resource, self.name)
    }
}

/// How one node leads to the next in the management graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeKind {
    /// The relation is listed under the other's `manages`.
    ManagedBy,
    /// The relation accepts the other as a userset subject.
    Accepts,
    /// The permission's expression reads the other.
    Reads,
}

/// One edge of a path through the management graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub from: Node,
    pub kind: EdgeKind,
    pub to: Node,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            EdgeKind::ManagedBy => write!(f, "{} is managed by {}", self.from, self.to),
            EdgeKind::Accepts => write!(
                f,
                "{} accepts {}->{}",
                self.from, self.to.resource, self.to.name
            ),
            EdgeKind::Reads => write!(f, "{} reads {}", self.from, self.to),
        }
    }
}

/// A path of steps, as `a is managed by b, b accepts c->d`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path(pub Vec<Step>);

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, step) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str(", ")?;
            }
            step.fmt(f)?;
        }
        Ok(())
    }
}
