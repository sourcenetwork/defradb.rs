//! LSB-first 64-bit packed bitmask helpers matching `sagax::SelectionVector`.

/// Number of `u64` words required to store `len` bits.
#[inline]
pub const fn words_for(len: usize) -> usize {
    len.div_ceil(64)
}

/// Clear all bits in `mask` and ensure it holds at least `words_for(len)` zeroed words.
#[inline]
pub fn clear_mask(mask: &mut [u64], len: usize) {
    let wc = words_for(len);
    for w in mask.iter_mut().take(wc) {
        *w = 0;
    }
}

/// Set bits `0..len` to `1` and clear any trailing bits in the final word.
#[inline]
pub fn set_all_bits(mask: &mut [u64], len: usize) {
    let wc = words_for(len);
    let full = len / 64;
    for w in mask.iter_mut().take(full) {
        *w = u64::MAX;
    }
    let rem = len % 64;
    if rem > 0 && full < wc {
        mask[full] = (1u64 << rem) - 1;
    }
}

/// Set bit `idx` (`1` = allowed).
#[inline]
pub fn set_bit(mask: &mut [u64], idx: usize) {
    mask[idx / 64] |= 1u64 << (idx % 64);
}

/// Read bit `idx` (`true` = allowed).
#[inline]
pub fn get_bit(mask: &[u64], idx: usize) -> bool {
    ((mask[idx / 64] >> (idx % 64)) & 1) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_across_word_boundaries() {
        let len = 130;
        let mut mask = vec![0u64; words_for(len)];
        set_all_bits(&mut mask, len);
        for i in 0..len {
            assert!(get_bit(&mask, i));
        }
        assert_eq!(mask[2], 0b11);
        clear_mask(&mut mask, len);
        set_bit(&mut mask, 0);
        set_bit(&mut mask, 63);
        set_bit(&mut mask, 64);
        set_bit(&mut mask, 129);
        assert!(get_bit(&mask, 0));
        assert!(!get_bit(&mask, 1));
        assert!(get_bit(&mask, 63));
        assert!(get_bit(&mask, 64));
        assert!(get_bit(&mask, 129));
    }
}
