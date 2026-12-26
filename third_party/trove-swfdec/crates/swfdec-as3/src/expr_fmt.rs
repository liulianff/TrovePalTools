//! Number formatting helpers shared with the folding phase.

/// Shortest round-trip-ish rendering for doubles; integers render bare so
/// `1.0` does not appear as `1` (which would change its type visually).
pub fn fmt_f64(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == v.trunc() && v.abs() < 1e15 {
        // keep a decimal point so the literal reads as a Number
        return format!("{v:.1}");
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') {
        s
    } else {
        format!("{s}.0")
    }
}
