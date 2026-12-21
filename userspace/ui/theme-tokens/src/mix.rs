// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The design's colour mixes, as its CSS writes them: `color-mix(in srgb, A p%, B)` (a per-channel
//! blend of the encoded values) and `color-mix(in oklab, A p%, B)` (a blend in the perceptual
//! space, through linear light). The app-icon styles derive their tile, ink and accent from the
//! live accent with these (design artifacts: icon set, styles). Pure, `no_std`; the alpha is the
//! same blend of both alphas.

use nexus_layout_types::Rgba8;

/// `color-mix(in srgb, a p%, b)`: each channel `a·p + b·(1−p)`, rounded.
#[must_use]
pub fn mix_srgb(a: Rgba8, a_percent: u8, b: Rgba8) -> Rgba8 {
    let p = u32::from(a_percent.min(100));
    let ch = |x: u8, y: u8| ((u32::from(x) * p + u32::from(y) * (100 - p) + 50) / 100) as u8;
    Rgba8::new(ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b), ch(a.a, b.a))
}

/// `color-mix(in oklab, a p%, b)`: both colours to Oklab, blended there, back to encoded sRGB
/// (out-of-gamut channels clamp).
#[must_use]
pub fn mix_oklab(a: Rgba8, a_percent: u8, b: Rgba8) -> Rgba8 {
    let p = f32::from(a_percent.min(100)) / 100.0;
    let (la, aa, ba) = to_oklab(a);
    let (lb, ab, bb) = to_oklab(b);
    let lerp = |x: f32, y: f32| x * p + y * (1.0 - p);
    let (r, g, bl) = from_oklab(lerp(la, lb), lerp(aa, ab), lerp(ba, bb));
    let alpha = ((f32::from(a.a) * p + f32::from(b.a) * (1.0 - p)) + 0.5) as u8;
    Rgba8::new(r, g, bl, alpha)
}

fn linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        libm::powf((c + 0.055) / 1.055, 2.4)
    }
}

fn encode(c: f32) -> u8 {
    let c = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * libm::powf(c, 1.0 / 2.4) - 0.055 };
    (c * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn to_oklab(c: Rgba8) -> (f32, f32, f32) {
    let (r, g, b) = (linear(c.r), linear(c.g), linear(c.b));
    let l = libm::cbrtf(0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b);
    let m = libm::cbrtf(0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b);
    let s = libm::cbrtf(0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b);
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

fn from_oklab(l: f32, a: f32, b: f32) -> (u8, u8, u8) {
    let cube = |x: f32| x * x * x;
    let lc = cube(l + 0.396_337_78 * a + 0.215_803_76 * b);
    let mc = cube(l - 0.105_561_346 * a - 0.063_854_17 * b);
    let sc = cube(l - 0.089_484_18 * a - 1.291_485_5 * b);
    (
        encode(4.076_741_7 * lc - 3.307_711_6 * mc + 0.230_969_94 * sc),
        encode(-1.268_438 * lc + 2.609_757_4 * mc - 0.341_319_38 * sc),
        encode(-0.004_196_086_3 * lc - 0.703_418_6 * mc + 1.707_614_7 * sc),
    )
}
