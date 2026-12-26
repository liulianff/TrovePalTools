//! Simple constant-pool string replacement.

use crate::model::Abc;

/// Replaces every exact occurrence of `old` with `new` in the constant
/// pool's string table and returns the number of replaced strings.
///
/// The comparison is exact and whole-string (no substring matching).
pub fn replace_string(abc: &mut Abc, old: &str, new: &str) -> usize {
    let mut count = 0usize;
    for s in &mut abc.pool.strings {
        if s == old {
            *s = new.to_string();
            count += 1;
        }
    }
    count
}
