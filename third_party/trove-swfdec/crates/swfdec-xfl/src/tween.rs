//! Classic-tween detection on structured frame samples — a port of FFDec
//! `ClassicTweenDetector` (linear + quadratic easing fit, rotated-matrix
//! model with CS6 quarter-degree sine tables), operating on per-frame
//! instance snapshots instead of rendered XML.

/// POSITION_TOLERANCE: XFL pixel units.
const POSITION_TOLERANCE: f64 = 0.051;
/// MATRIX_TOLERANCE: raw a/b/c/d values.
const MATRIX_TOLERANCE: f64 = 2.0 / 65536.0;
/// MULTIPLIER_TOLERANCE: color multipliers (0..1) and offsets (1 unit).
const MULTIPLIER_TOLERANCE: f64 = 1.0 / 256.0;

/// One per-frame instance snapshot. `None` values elsewhere (missing
/// element, filters, text, bitmap) simply don't participate in tweens.
#[derive(Debug, Clone)]
pub struct Sample {
    /// Timeline frame index (0-based).
    pub index: usize,
    /// Frames this sample holds (merged identical element).
    pub duration: usize,
    /// Character id + name + blend + visibility — tween identity.
    pub identity: (u16, Option<String>, u8, bool),
    /// Raw matrix a, b, c, d.
    pub matrix: [f64; 4],
    /// [tx, ty, scaleX, signedScaleY, rot0, rot1, 8×color] (FFDec order).
    pub values: Vec<f64>,
    /// A new instance (non-move placement) starts here.
    pub is_start: bool,
}

/// Reads one snapshot from an instance matrix and color transform;
/// returns None when the matrix is singular (no recoverable tween).
pub fn sample_from(
    index: usize,
    duration: usize,
    identity: (u16, Option<String>, u8, bool),
    matrix: &swfdec_core::types::Matrix,
    color: Option<&swfdec_core::types::ColorTransform>,
    is_start: bool,
) -> Option<Sample> {
    use swfdec_core::types::ColorTransform;
    let a = matrix.scale_x;
    let b = matrix.rotate_skew0;
    let c = matrix.rotate_skew1;
    let d = matrix.scale_y;
    let det = a * d - b * c;
    if det == 0.0 {
        return None;
    }
    let sx = a.hypot(b);
    let sy = c.hypot(d);
    let mut values = vec![
        matrix.translate_x as f64 / 20.0,
        matrix.translate_y as f64 / 20.0,
        sx,
        sy.copysign(det),
        b.atan2(a),
        (-c / sx).atan2(d / sy),
    ];
    let ct = color.unwrap_or(&ColorTransform {
        red_mult: 256,
        green_mult: 256,
        blue_mult: 256,
        alpha_mult: 256,
        red_add: 0,
        green_add: 0,
        blue_add: 0,
        alpha_add: 0,
    });
    values.extend_from_slice(&[
        ct.red_mult as f64 / 256.0,
        ct.green_mult as f64 / 256.0,
        ct.blue_mult as f64 / 256.0,
        ct.alpha_mult as f64 / 256.0,
        ct.red_add as f64,
        ct.green_add as f64,
        ct.blue_add as f64,
        ct.alpha_add as f64,
    ]);
    Some(Sample {
        index,
        duration,
        identity,
        matrix: [a, b, c, d],
        values,
        is_start,
    })
}

fn same_identity(a: &Sample, b: &Sample) -> bool {
    a.identity == b.identity
}

/// CS6 classic interpolation uses quarter-degree sine table entries with
/// fractional weighting (FFDec `nativeSin`).
fn native_sin(degrees: f64) -> f64 {
    let degrees = degrees.rem_euclid(360.0);
    let lower = (degrees * 4.0).floor() / 4.0;
    let a = lower.to_radians().sin();
    a + (degrees - lower) * ((lower + 0.25).to_radians().sin() - a)
}

/// FFDec `fit`: verify [start..=end] is a classic tween and return the
/// XFL `acceleration` value, or None.
fn fit(samples: &[Sample], start: usize, end: usize) -> Option<i32> {
    let first = &samples[start];
    let last = &samples[end];
    // Rotated/skewed matrices take the dedicated model below.
    for s in samples.iter().take(end + 1).skip(start) {
        if s.matrix[1] != 0.0 || s.matrix[2] != 0.0 {
            return fit_rotated(samples, start, end);
        }
    }
    for s in samples.iter().take(end).skip(start) {
        if s.duration != 1 {
            return None;
        }
    }
    let fl = &first.values;
    let ll = &last.values;
    // Automatic rotation uses the shortest path.
    if (ll[4] - fl[4]).abs() >= std::f64::consts::PI
        || (ll[5] - fl[5]).abs() >= std::f64::consts::PI
    {
        return None;
    }
    let mut largest_change = 0.0f64;
    for i in 0..fl.len() {
        let tolerance = if i < 2 {
            POSITION_TOLERANCE
        } else if i < 6 {
            MATRIX_TOLERANCE
        } else if i < 10 {
            MULTIPLIER_TOLERANCE
        } else {
            1.0
        };
        let change = (ll[i] - fl[i]).abs() / tolerance;
        largest_change = largest_change.max(change);
    }
    if largest_change < 4.0 {
        return None;
    }
    // Intersect the easing intervals allowed by the quantized samples.
    let mut min_ease = -100.0f64;
    let mut max_ease = 100.0f64;
    for f in start + 1..end {
        let s = &samples[f];
        let t = (f - start) as f64 / (end - start) as f64;
        let q = t * (1.0 - t) / 100.0;
        for i in 0..fl.len() {
            let tolerance = if i < 2 {
                POSITION_TOLERANCE
            } else if i < 4 {
                2.0 * MATRIX_TOLERANCE
            } else if i < 6 {
                2.0 * MATRIX_TOLERANCE / s.values[i - 2]
            } else if i < 10 {
                MULTIPLIER_TOLERANCE
            } else {
                1.0
            };
            let delta = ll[i] - fl[i];
            let difference = s.values[i] - fl[i] - delta * t;
            if delta.abs() < 1e-12 {
                if difference.abs() > tolerance {
                    return None;
                }
                continue;
            }
            let lower = (difference - tolerance) / (delta * q);
            let upper = (difference + tolerance) / (delta * q);
            min_ease = min_ease.max(lower.min(upper));
            max_ease = max_ease.min(upper.max(lower));
            if min_ease > max_ease {
                return None;
            }
        }
    }
    let ease = ((min_ease + max_ease) / 2.0).round() as i32;
    if (ease as f64) < min_ease - 1e-7 || (ease as f64) > max_ease + 1e-7 {
        return None;
    }
    for f in start + 1..end {
        let s = &samples[f];
        let t = (f - start) as f64 / (end - start) as f64;
        let progress = t + ease as f64 / 100.0 * t * (1.0 - t);
        for i in 0..fl.len() {
            if (2..6).contains(&i) {
                continue;
            }
            let tolerance = if i < 2 {
                POSITION_TOLERANCE
            } else if i < 10 {
                MULTIPLIER_TOLERANCE
            } else {
                1.0
            };
            let expected = fl[i] + (ll[i] - fl[i]) * progress;
            if (s.values[i] - expected).abs() > tolerance {
                return None;
            }
        }
        let expected_sx = fl[2] + (ll[2] - fl[2]) * progress;
        let expected_sy = fl[3] + (ll[3] - fl[3]) * progress;
        let m = [
            expected_sx * fl[4].cos(),
            expected_sx * fl[4].sin(),
            -expected_sy * fl[5].sin(),
            expected_sy * fl[5].cos(),
        ];
        for i in 0..4 {
            if (s.matrix[i] - m[i]).abs() > MATRIX_TOLERANCE {
                return None;
            }
        }
    }
    Some(-ease) // XFL acceleration has the opposite sign to SWF easing.
}

/// FFDec `fitRotated`: independent rotation model for skewed matrices.
fn fit_rotated(samples: &[Sample], start: usize, end: usize) -> Option<i32> {
    let first = &samples[start];
    let last = &samples[end];
    let rotation = last.values[4] - first.values[4];
    if rotation.abs() >= std::f64::consts::PI {
        return None;
    }
    for (f, s) in samples.iter().enumerate().take(end + 1).skip(start) {
        if s.values[3] <= 0.0
            || (f < end && s.duration != 1)
            || (s.matrix[0] * s.matrix[2] + s.matrix[1] * s.matrix[3]).abs()
                > 4.0 / 65536.0 * s.values[2] * s.values[3]
        {
            return None; // Reflections and independent skew axes need another model.
        }
    }
    let mut best: Option<i32> = None;
    let mut best_error = f64::INFINITY;
    for ease in -100..=100 {
        let mut error = 0.0f64;
        let mut valid = true;
        for f in start + 1..end {
            let s = &samples[f];
            let t = (s.index - first.index) as f64 / (last.index - first.index) as f64;
            let p = t + ease as f64 / 100.0 * t * (1.0 - t);
            let sx = first.values[2] + (last.values[2] - first.values[2]) * p;
            let sy = first.values[3] + (last.values[3] - first.values[3]) * p;
            let degrees = (first.values[4] + rotation * p).to_degrees();
            let sin = native_sin(degrees);
            let cos = native_sin(90.0 - degrees);
            let m = [sx * cos, sx * sin, -sy * sin, sy * cos];
            for i in 0..4 {
                let difference = m[i] - s.matrix[i];
                valid &= difference.abs() <= MATRIX_TOLERANCE;
                error += difference * difference / (MATRIX_TOLERANCE * MATRIX_TOLERANCE);
            }
            for i in 0..first.values.len() {
                if (2..6).contains(&i) {
                    continue;
                }
                let predicted = first.values[i] + (last.values[i] - first.values[i]) * p;
                let (difference, tolerance) = if i < 2 {
                    // Position compares on the twip rounding grid.
                    (
                        (predicted * 20.0).round() - (s.values[i] * 20.0).round(),
                        1.0,
                    )
                } else if i < 10 {
                    (predicted - s.values[i], MULTIPLIER_TOLERANCE)
                } else {
                    (predicted - s.values[i], 1.0)
                };
                valid &= difference.abs() <= tolerance;
                error += difference * difference / (tolerance * tolerance);
            }
            if !valid {
                break;
            }
        }
        if valid && error < best_error {
            best_error = error;
            best = Some(-ease);
        }
    }
    best
}

/// Result of detection: spans to replace with tween headers.
pub struct TweenSpan {
    /// Index into the input sample list where the tween starts.
    pub start_ix: usize,
    /// Index into the input sample list of the endpoint keyframe.
    pub end_ix: usize,
    pub acceleration: i32,
}

/// FFDec `detectRanges`: which sample runs are classic tweens.
pub fn detect_ranges(samples: &[Sample]) -> Vec<TweenSpan> {
    if samples.len() < 4 {
        return Vec::new();
    }
    // Normalize rotation continuity across equal-identity neighbours.
    let mut samples = samples.to_vec();
    for i in 1..samples.len() {
        let (prev_ok, prev) = {
            let p = &samples[i - 1];
            let n = &samples[i];
            (same_identity(p, n), [p.values[4], p.values[5]])
        };
        if prev_ok {
            for axis in 4..6 {
                let diff = prev[axis - 4] - samples[i].values[axis];
                samples[i].values[axis] +=
                    (diff / (2.0 * std::f64::consts::PI)).round() * 2.0 * std::f64::consts::PI;
            }
        }
    }
    // runEnds: chain of consecutive tweenable samples.
    let mut run_ends = vec![samples.len().saturating_sub(1); samples.len()];
    for i in (0..samples.len().saturating_sub(1)).rev() {
        let current = &samples[i];
        let next = &samples[i + 1];
        if (current.duration == 1)
            && same_identity(current, next)
            && next.index == current.index + current.duration
            && !next.is_start
        {
            run_ends[i] = run_ends[i + 1];
        }
    }

    let mut ranges = Vec::new();
    let mut start = 0usize;
    while start < samples.len() {
        let limit = run_ends[start];
        let mut acceleration: Option<i32> = None;
        let mut end = limit;
        // At least two intermediate samples distinguish a tween from an
        // arbitrary keyframe change (FFDec: end >= start + 3).
        while end >= start + 3 && end < samples.len() {
            match fit(&samples, start, end) {
                Some(a) => {
                    acceleration = Some(a);
                    break;
                }
                None => end -= 1,
            }
        }
        match acceleration {
            Some(a) => {
                ranges.push(TweenSpan {
                    start_ix: start,
                    end_ix: end,
                    acceleration: a,
                });
                start = end; // Keep the actual endpoint as a keyframe.
            }
            None => start += 1,
        }
    }
    ranges
}
