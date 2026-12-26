//! Filters → XFL `<filters>` XML, a port of FFDec `convertFilter` plus
//! `ColorMatrixConvertor` (brightness/contrast/saturation/hue recovery
//! from a color matrix, including the Wolfram-derived closed forms).

use swfdec_core::filters::Filter;
use swfdec_core::types::Rgba;

use crate::shape::hex_rgb;
use crate::xml::{fmt_f64, Xml};

fn rad_to_deg(rad: f64) -> f64 {
    rad * 180.0 / std::f64::consts::PI
}

/// FFDec `ColorMatrixConvertor` — recovers Flash's Adjust Color sliders
/// from a 4×5 color matrix.
pub struct ColorMatrixConvertor {
    pub brightness: i32,
    pub contrast: i32,
    pub saturation: i32,
    pub hue: i32,
}

/// Flash's contrast slider maps value → slope non-linearly; this table is
/// the lookup FFDec measured from the IDE.
const CONTRAST_MAP: [f64; 101] = [
    0.0, 0.01, 0.02, 0.04, 0.05, 0.06, 0.07, 0.08, 0.1, 0.11, //
    0.12, 0.14, 0.15, 0.16, 0.17, 0.18, 0.20, 0.21, 0.22, 0.24, //
    0.25, 0.27, 0.28, 0.30, 0.32, 0.34, 0.36, 0.38, 0.40, 0.42, //
    0.44, 0.46, 0.48, 0.5, 0.53, 0.56, 0.59, 0.62, 0.65, 0.68, //
    0.71, 0.74, 0.77, 0.80, 0.83, 0.86, 0.89, 0.92, 0.95, 0.98, //
    1.0, 1.06, 1.12, 1.18, 1.24, 1.30, 1.36, 1.42, 1.48, 1.54, //
    1.60, 1.66, 1.72, 1.78, 1.84, 1.90, 1.96, 2.0, 2.12, 2.25, //
    2.37, 2.50, 2.62, 2.75, 2.87, 3.0, 3.2, 3.4, 3.6, 3.8, //
    4.0, 4.3, 4.7, 4.9, 5.0, 5.5, 6.0, 6.5, 6.8, 7.0, //
    7.3, 7.5, 7.8, 8.0, 8.4, 8.7, 9.0, 9.4, 9.6, 9.8, //
    10.0,
];

fn same_double(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.00001
}

fn norm_hue(h: f64) -> i32 {
    let h = if h.is_nan() { -std::f64::consts::PI } else { h };
    let mut ret = (h * 180.0 / std::f64::consts::PI).round() as i32;
    while ret > 180 {
        ret -= 360;
    }
    while ret < -180 {
        ret += 360;
    }
    ret
}

fn norm_brightness(b: f64) -> i32 {
    let b = if b.is_nan() { -100.0 } else { b };
    b.round() as i32
}

fn norm_saturation(s: f64) -> i32 {
    if s.is_nan() {
        -100
    } else if s == 1.0 {
        0
    } else if s - 1.0 < 0.0 {
        ((s - 1.0) * 100.0).round() as i32
    } else {
        (((s - 1.0) * 100.0) / 3.0).round() as i32
    }
}

fn norm_contrast(c: f64) -> i32 {
    if c == 127.0 {
        return 0;
    }
    if c - 127.0 < 0.0 {
        return ((c - 127.0) * 100.0 / 127.0).round() as i32;
    }
    let c = ((c - 127.0) / 127.0 * 100.0).round() / 100.0;
    for (i, m) in CONTRAST_MAP.iter().enumerate() {
        if *m >= c {
            return i as i32;
        }
    }
    CONTRAST_MAP.len() as i32 - 1
}

impl ColorMatrixConvertor {
    /// `matrix` is the SWF COLORMATRIXFILTER row-major 4×5 layout.
    pub fn from_matrix(mx: &[f32; 20]) -> Self {
        // FFDec indexes the 3×3 RGB block transposed plus the R offset.
        let a11 = mx[0] as f64;
        let a12 = mx[5] as f64;
        let a13 = mx[10] as f64;
        let a21 = mx[1] as f64;
        let a22 = mx[6] as f64;
        let a23 = mx[11] as f64;
        let a31 = mx[2] as f64;
        let a32 = mx[7] as f64;
        let a33 = mx[12] as f64;
        let a41 = mx[4] as f64;

        let q = 216225.0 * a11 * a11 + 332369.0 * a12 * a12 - 397828.0 * a12 * a13
            + 281684.0 * a13 * a13
            - 930.0 * a11 * (287.0 * a12 + 178.0 * a13);
        let sq = q.sqrt();

        // Magic formulas from FFDec (originally derived with Wolfram Alpha).
        let b = (24872168661075.0 * a11 * a11 - 151430415740925.0 * a12
            + 341095051289483.0 * a12 * a12
            - 15302094789450.0 * a13
            + 82428663495404.0 * a12 * a13
            - 4592294873812.0 * a13 * a13
            + 43556251470.0 * sq
            + 2384730956550.0 * a12 * a41
            + 240977870700.0 * a13 * a41
            - 685925220.0 * sq * a41
            + 465.0
                * a11
                * (466201717582.0 * a12
                    + 55756962908.0 * a13
                    + 764132175.0 * (-127.0 + 2.0 * a41)))
            / (391687695450.0 * a11 * a11
                + 5371575610858.0 * a12 * a12
                + 1298089188904.0 * a12 * a13
                - 72319604312.0 * a13 * a13
                + 1860.0 * a11 * (1835439833.0 * a12 + 219515602.0 * a13));

        let c =
            (127.0 * (495225.0 * a11 + 1661845.0 * a12 + 167930.0 * a13 + 478.0 * sq)) / 717495.0;

        let h = 2.0
            * (((-465.0 * a11 + 287.0 * a12 + 178.0 * a13 + sq) / (500.0 * (a12 - a13))).atan()
                + std::f64::consts::PI);

        let s = (1543.0
            * (-103355550.0 * a11 * a11 - 158872382.0 * a12 * a12 + 190161784.0 * a12 * a13
                - 134644952.0 * a13 * a13
                + 1661845.0 * a12 * sq
                + 167930.0 * a13 * sq
                + 465.0 * a11 * (274372.0 * a12 + 170168.0 * a13 + 1065.0 * sq)))
            / (195843847725.0 * a11 * a11
                + 2685787805429.0 * a12 * a12
                + 649044594452.0 * a12 * a13
                - 36159802156.0 * a13 * a13
                + 930.0 * a11 * (1835439833.0 * a12 + 219515602.0 * a13));

        // Guard FFDec applies so pure-saturation matrices don't flip hue.
        let hue = if same_double(a12, 1543.0 * a31 / 410.0)
            && same_double(a12, 1543.0 * a32 / 410.0)
            && same_double(a21, 3047.0 * a12 / 1543.0)
            && same_double(a23, 3047.0 * a12 / 1543.0)
            && same_double(a22, a11 + (1504.0 * a12) / 1543.0)
            && same_double(1133.0 * a12 / 1543.0 + a33, a11)
            && !same_double(a11, a12)
            && !same_double(a11 + 3457.0 * a12 / 1543.0, 0.0)
        {
            0
        } else {
            norm_hue(h)
        };

        ColorMatrixConvertor {
            brightness: norm_brightness(b),
            contrast: norm_contrast(c),
            saturation: norm_saturation(s),
            hue,
        }
    }
}

fn entry_attrs(x: &mut Xml, c: &Rgba, ratio: Option<u8>) {
    x.attr_s("color", hex_rgb(c));
    if c.a != 255 {
        x.attr_f64("alpha", c.a as f64 / 255.0);
    }
    if let Some(r) = ratio {
        x.attr_f64("ratio", r as f64 / 255.0);
    }
}

/// Type attr shared by bevel-family filters.
fn bevel_type(x: &mut Xml, on_top: bool, inner_shadow: bool) {
    if on_top && !inner_shadow {
        x.attr_s("type", "full");
    } else if !inner_shadow {
        x.attr_s("type", "outer");
    }
}

/// Renders one `<XxxFilter .../>` element (the caller provides the
/// `<filters>` wrapper).
pub fn render_filter(x: &mut Xml, f: &Filter) {
    match f {
        Filter::DropShadow {
            color,
            blur_x,
            blur_y,
            angle,
            distance,
            strength,
            inner_shadow,
            knockout,
            composite_source,
            passes,
        } => {
            x.start("DropShadowFilter");
            if color.a != 255 {
                x.attr_f64("alpha", color.a as f64 / 255.0);
            }
            x.attr_f64("angle", rad_to_deg(*angle));
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_s("color", hex_rgb(color));
            x.attr_f64("distance", *distance);
            if !composite_source {
                x.attr_bool("hideObject", true);
            }
            if *inner_shadow {
                x.attr_bool("inner", true);
            }
            if *knockout {
                x.attr_bool("knockout", true);
            }
            x.attr_int("quality", *passes as i64);
            x.attr_f64("strength", *strength);
            x.end();
        }
        Filter::Blur {
            blur_x,
            blur_y,
            passes,
        } => {
            x.start("BlurFilter");
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_int("quality", *passes as i64);
            x.end();
        }
        Filter::Glow {
            color,
            blur_x,
            blur_y,
            strength,
            inner_glow,
            knockout,
            passes,
            ..
        } => {
            x.start("GlowFilter");
            if color.a != 255 {
                x.attr_f64("alpha", color.a as f64 / 255.0);
            }
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_s("color", hex_rgb(color));
            if *inner_glow {
                x.attr_bool("inner", true);
            }
            if *knockout {
                x.attr_bool("knockout", true);
            }
            x.attr_int("quality", *passes as i64);
            x.attr_f64("strength", *strength);
            x.end();
        }
        Filter::Bevel {
            highlight_color,
            shadow_color,
            blur_x,
            blur_y,
            angle,
            distance,
            strength,
            inner_shadow,
            knockout,
            on_top,
            passes,
            ..
        } => {
            x.start("BevelFilter");
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_int("quality", *passes as i64);
            x.attr_f64("angle", rad_to_deg(*angle));
            x.attr_f64("distance", *distance);
            if highlight_color.a != 255 {
                x.attr_f64("highlightAlpha", highlight_color.a as f64 / 255.0);
            }
            x.attr_s("highlightColor", hex_rgb(highlight_color));
            if *knockout {
                x.attr_bool("knockout", true);
            }
            if shadow_color.a != 255 {
                x.attr_f64("shadowAlpha", shadow_color.a as f64 / 255.0);
            }
            x.attr_s("shadowColor", hex_rgb(shadow_color));
            x.attr_f64("strength", *strength);
            bevel_type(x, *on_top, *inner_shadow);
            x.end();
        }
        Filter::GradientGlow {
            colors,
            ratios,
            blur_x,
            blur_y,
            angle,
            distance,
            strength,
            knockout,
            inner_shadow,
            on_top,
            passes,
            ..
        } => {
            x.start("GradientGlowFilter");
            x.attr_f64("angle", rad_to_deg(*angle));
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_int("quality", *passes as i64);
            x.attr_f64("distance", *distance);
            if *knockout {
                x.attr_bool("knockout", true);
            }
            x.attr_f64("strength", *strength);
            bevel_type(x, *on_top, *inner_shadow);
            for (i, c) in colors.iter().enumerate() {
                x.start("GradientEntry");
                entry_attrs(x, c, ratios.get(i).copied());
                x.end();
            }
            x.end();
        }
        Filter::GradientBevel {
            colors,
            ratios,
            blur_x,
            blur_y,
            angle,
            distance,
            strength,
            knockout,
            inner_shadow,
            on_top,
            passes,
            ..
        } => {
            x.start("GradientBevelFilter");
            x.attr_f64("angle", rad_to_deg(*angle));
            x.attr_f64("blurX", *blur_x);
            x.attr_f64("blurY", *blur_y);
            x.attr_int("quality", *passes as i64);
            x.attr_f64("distance", *distance);
            if *knockout {
                x.attr_bool("knockout", true);
            }
            x.attr_f64("strength", *strength);
            bevel_type(x, *on_top, *inner_shadow);
            for (i, c) in colors.iter().enumerate() {
                x.start("GradientEntry");
                entry_attrs(x, c, ratios.get(i).copied());
                x.end();
            }
            x.end();
        }
        Filter::ColorMatrix { matrix } => {
            // Flash's Adjust Color filter stored as its matrix.
            let cm = ColorMatrixConvertor::from_matrix(matrix);
            x.start("AdjustColorFilter");
            x.attr_int("brightness", cm.brightness as i64);
            x.attr_int("contrast", cm.contrast as i64);
            x.attr_int("saturation", cm.saturation as i64);
            x.attr_int("hue", cm.hue as i64);
            x.end();
        }
        Filter::Convolution { .. } => {
            // No XFL equivalent; FFDec also skips it.
        }
    }
}

/// `<filters>...</filters>` wrapper, empty string when there are none.
pub fn render_filters(filters: &[Filter]) -> String {
    if filters.is_empty() {
        return String::new();
    }
    let mut x = Xml::new();
    x.start("filters");
    for f in filters {
        render_filter(&mut x, f);
    }
    x.end();
    x.finish()
}

/// Convenience formatter used by timeline code.
pub fn fmt_f(f: f64) -> String {
    fmt_f64(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_matrix_is_neutral() {
        let mut m = [0f32; 20];
        m[0] = 1.0;
        m[6] = 1.0;
        m[12] = 1.0;
        m[18] = 1.0;
        let cm = ColorMatrixConvertor::from_matrix(&m);
        assert_eq!(cm.brightness, 0);
        assert_eq!(cm.contrast, 0);
        assert_eq!(cm.saturation, 0);
        assert_eq!(cm.hue, 0);
    }

    #[test]
    fn brightness_only() {
        let mut m = [0f32; 20];
        m[0] = 1.0;
        m[6] = 1.0;
        m[12] = 1.0;
        m[18] = 1.0;
        m[4] = 40.0; // R offset
        let cm = ColorMatrixConvertor::from_matrix(&m);
        assert!(
            (cm.brightness - 40).abs() <= 1,
            "brightness={}",
            cm.brightness
        );
    }
}
