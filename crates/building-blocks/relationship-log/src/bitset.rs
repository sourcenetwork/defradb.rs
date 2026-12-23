/// A set of operation indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub(crate) fn new(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(64)],
        }
    }

    /// Room for indices below `len`; growing never drops a member.
    pub(crate) fn grow(&mut self, len: usize) {
        let words = len.div_ceil(64);
        if words > self.words.len() {
            self.words.resize(words, 0);
        }
    }

    pub(crate) fn insert(&mut self, index: usize) {
        self.grow(index + 1);
        self.words[index / 64] |= 1 << (index % 64);
    }

    pub(crate) fn remove(&mut self, index: usize) {
        if let Some(word) = self.words.get_mut(index / 64) {
            *word &= !(1 << (index % 64));
        }
    }

    /// Whether every member of `self` is a member of `other`.
    pub(crate) fn is_subset(&self, other: &BitSet) -> bool {
        self.words.iter().enumerate().all(|(at, word)| {
            let theirs = other.words.get(at).copied().unwrap_or(0);
            word & !theirs == 0
        })
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.words
            .get(index / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    /// Add every index below `n`.
    pub(crate) fn fill_below(&mut self, n: usize) {
        self.grow(n);
        let full = n / 64;
        for word in &mut self.words[..full] {
            *word = u64::MAX;
        }
        if !n.is_multiple_of(64) {
            self.words[full] |= u64::MAX >> (64 - n % 64);
        }
    }

    /// Add the members `words` holds, its first word standing for the
    /// indices from `64 * offset`.
    pub(crate) fn or_words(&mut self, offset: usize, words: &[u64]) {
        self.grow((offset + words.len()) * 64);
        for (word, theirs) in self.words[offset..].iter_mut().zip(words) {
            *word |= theirs;
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(at, word)| {
            (0..64)
                .filter(move |bit| word & (1 << bit) != 0)
                .map(move |bit| at * 64 + bit)
        })
    }
}
