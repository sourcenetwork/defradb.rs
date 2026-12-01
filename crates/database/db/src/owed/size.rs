//! How many log entries one page of owed work takes.

/// The most entries a page takes. It doubles while pages come back full, so a
/// backlog drains in fewer commits, each still bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageSize(usize);

impl PageSize {
    pub(crate) const SMALLEST: usize = 256;
    pub(crate) const LARGEST: usize = 8192;

    #[cfg(test)]
    pub(crate) fn of(entries: usize) -> Self {
        Self(entries)
    }

    pub(crate) fn entries(self) -> usize {
        self.0
    }

    /// The size after a page of this size. One that wrote nothing keeps it,
    /// so failing items at the tail are not carried again each time the size
    /// would swing back.
    pub(crate) fn after(self, full: bool, progressed: bool) -> Self {
        if full {
            Self((self.0 * 2).min(Self::LARGEST))
        } else if progressed {
            Self::default()
        } else {
            self
        }
    }
}

impl Default for PageSize {
    fn default() -> Self {
        Self(Self::SMALLEST)
    }
}
