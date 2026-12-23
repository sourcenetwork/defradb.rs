//! Every operation's causal past, kept compact.
//!
//! Operations are numbered in a causal order, each after its parents, so
//! the past of an operation is mostly a prefix of the numbering: every
//! operation below some position, and a few above it written beside it
//! (concurrent ones it had not seen sit in between). Each past is that
//! position and a bitset of the members from there on. A log whose writers
//! merge what they see keeps those bitsets a word or two long; only long
//! concurrent branches make them grow, to the length of the branch.

use crate::bitset::BitSet;

#[derive(Clone, Copy, Debug)]
struct Entry {
    /// Every position below it is a member; the one at it is not.
    full: usize,
    /// Where its words start in [`Pasts::words`]; they cover the positions
    /// from `full` rounded down to a word.
    start: usize,
    len: usize,
}

/// The causal past of every operation, by position.
#[derive(Clone, Debug, Default)]
pub(crate) struct Pasts {
    entries: Vec<Entry>,
    words: Vec<u64>,
}

impl Pasts {
    /// Take in the next position, whose parents are all below it.
    pub(crate) fn push(&mut self, parents: &[usize]) {
        let at = self.entries.len();
        let Some(floor) = parents.iter().map(|&p| self.entries[p].full).max() else {
            self.entries.push(Entry {
                full: 0,
                start: self.words.len(),
                len: 0,
            });
            return;
        };
        let base = floor / 64;
        let mut buf = vec![0u64; at.div_ceil(64).saturating_sub(base)];
        // The positions below `floor` in its word are members.
        if let Some(first) = buf.first_mut() {
            *first |= low_bits(floor % 64);
        }
        for &parent in parents {
            if parent >= floor {
                buf[parent / 64 - base] |= 1 << (parent % 64);
            }
            let entry = self.entries[parent];
            let from = entry.full / 64;
            for (i, word) in self.words[entry.start..entry.start + entry.len]
                .iter()
                .enumerate()
            {
                if from + i >= base {
                    buf[from + i - base] |= word;
                }
            }
        }
        let gap = buf
            .iter()
            .enumerate()
            .find(|(_, word)| **word != u64::MAX)
            .map_or(at, |(i, word)| {
                (base + i) * 64 + word.trailing_ones() as usize
            });
        let full = gap.min(at);
        let skip = full / 64 - base;
        let mut kept = &buf[skip.min(buf.len())..];
        while let Some((last, rest)) = kept.split_last() {
            if *last != 0 {
                break;
            }
            kept = rest;
        }
        self.entries.push(Entry {
            full,
            start: self.words.len(),
            len: kept.len(),
        });
        self.words.extend_from_slice(kept);
    }

    /// Whether `member` is in the causal past of `of`.
    pub(crate) fn contains(&self, of: usize, member: usize) -> bool {
        let entry = self.entries[of];
        if member < entry.full {
            return true;
        }
        let word = member / 64 - entry.full / 64;
        word < entry.len && self.words[entry.start + word] & (1 << (member % 64)) != 0
    }

    /// Add the causal past of `of` to `set`.
    pub(crate) fn union_into(&self, of: usize, set: &mut BitSet) {
        let entry = self.entries[of];
        set.fill_below(entry.full);
        set.or_words(
            entry.full / 64,
            &self.words[entry.start..entry.start + entry.len],
        );
    }
}

/// A word with its `n` lowest bits set.
fn low_bits(n: usize) -> u64 {
    if n == 0 {
        0
    } else {
        u64::MAX >> (64 - n)
    }
}
