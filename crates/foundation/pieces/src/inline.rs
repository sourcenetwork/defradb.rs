//! The size below which a value is stored inline, with no piece and no list.

/// The largest value stored inline: at or below it, a value is never cut.
pub const INLINE_LIMIT: u32 = 64 * 1024;

pub fn is_inline(size: u64) -> bool {
    size <= u64::from(INLINE_LIMIT)
}
