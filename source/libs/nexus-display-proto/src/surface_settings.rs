// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0083 presentation snapshot (`OP_SURFACE_SETTINGS`) — the ONE
//! versioned windowd→app settings frame replacing the separate THEME (16) /
//! PROFILE (17) / REGION (23) pushes. Same `'I','N'` envelope + op space as
//! `client_surface` (collision-pinned there).
//! OWNERS: @ui @runtime
//! STATUS: Experimental (TASK-0307)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (roundtrip + reject matrix)
//! RFC: docs/rfcs/RFC-0083-settings-distribution-v2-single-authority-versioned-snapshots.md

use crate::client_surface::{has_op, header, HEADER_LEN};
use crate::surface_text::{REGION_KEYMAP_MAX, REGION_LOCALE_MAX, REGION_TZ_MAX};

/// windowd → app: the versioned PRESENTATION SNAPSHOT (RFC-0083) — theme,
/// accent, shell profile, hour format, locale, timezone and keymap in ONE
/// idempotent frame, replacing the separate THEME (16) / PROFILE (17) /
/// REGION (23) pushes. `gen` is windowd-local and monotonic (wrapping):
/// receivers skip `gen == last` and otherwise field-compare-and-apply, so a
/// lost push heals at the next one and a duplicate is free. Apps must accept
/// it only on windowd's established push channel.
pub const OP_SURFACE_SETTINGS: u8 = 26;

/// The fixed part: `gen` (4) + theme, profile, hour_fmt (3) + three length bytes + the icons tail.
const FIXED_LEN: usize = HEADER_LEN + 7 + 3 + 1;
pub const SURFACE_SETTINGS_FRAME_MAX: usize =
    FIXED_LEN + REGION_LOCALE_MAX + REGION_TZ_MAX + REGION_KEYMAP_MAX;

/// One decoded presentation snapshot (borrowed strings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceSettings<'a> {
    /// windowd-local wrapping generation (dedupe/short-circuit token only —
    /// ordering is structural: kernel IPC is FIFO per channel).
    pub gen: u32,
    /// The packed theme byte (`client_surface::pack_theme`: low nibble mode,
    /// high nibble accent-palette index).
    pub theme: u8,
    /// `client_surface::PROFILE_*`.
    pub profile: u8,
    /// `REGION_HOUR_24` / `REGION_HOUR_12`.
    pub hour_fmt: u8,
    pub locale: &'a str,
    pub tz: &'a str,
    pub keymap: &'a str,
    /// The icons byte (`client_surface::pack_icons`: bits 0–1 icon style, bits 2–4 folder
    /// colour, bits 5–7 reserved) — the tail appended by the RFC-0083 amendment 2026-12-20.
    pub icons: u8,
}

/// Encodes a presentation snapshot; `None` when a field exceeds its bound.
/// Layout: `[hdr:4][gen:u32 LE][theme][profile][hour_fmt]
/// [locale_len][locale…][tz_len][tz…][keymap_len][keymap…][icons]`.
#[must_use]
pub fn encode_surface_settings(
    s: &SurfaceSettings<'_>,
) -> Option<([u8; SURFACE_SETTINGS_FRAME_MAX], usize)> {
    let (l, t, k) = (s.locale.as_bytes(), s.tz.as_bytes(), s.keymap.as_bytes());
    if l.len() > REGION_LOCALE_MAX || t.len() > REGION_TZ_MAX || k.len() > REGION_KEYMAP_MAX {
        return None;
    }
    let mut f = [0u8; SURFACE_SETTINGS_FRAME_MAX];
    f[..HEADER_LEN].copy_from_slice(&header(OP_SURFACE_SETTINGS));
    f[4..8].copy_from_slice(&s.gen.to_le_bytes());
    f[8] = s.theme;
    f[9] = s.profile;
    f[10] = s.hour_fmt;
    let mut n = 11;
    for field in [l, t, k] {
        f[n] = field.len() as u8;
        n += 1;
        f[n..n + field.len()].copy_from_slice(field);
        n += field.len();
    }
    f[n] = s.icons;
    Some((f, n + 1))
}

/// Fail-closed decode (bounds, exact length, UTF-8). Fields append as tails
/// (the region-keymap precedent, then `icons`); one image ships both ends, so
/// the frame is exact — a frame without the newest tail, or with a byte more,
/// is refused.
#[must_use]
pub fn decode_surface_settings(frame: &[u8]) -> Option<SurfaceSettings<'_>> {
    if !has_op(frame, OP_SURFACE_SETTINGS)
        || frame.len() < FIXED_LEN
        || frame.len() > SURFACE_SETTINGS_FRAME_MAX
    {
        return None;
    }
    let gen = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let (theme, profile, hour_fmt) = (frame[8], frame[9], frame[10]);
    let mut n = 11;
    let mut fields = ["", "", ""];
    for (i, max) in [REGION_LOCALE_MAX, REGION_TZ_MAX, REGION_KEYMAP_MAX].iter().enumerate() {
        let len = usize::from(*frame.get(n)?);
        n += 1;
        if len > *max || frame.len() < n + len {
            return None;
        }
        fields[i] = core::str::from_utf8(&frame[n..n + len]).ok()?;
        n += len;
    }
    let icons = *frame.get(n)?;
    if frame.len() != n + 1 {
        return None; // trailing garbage fails closed (`icons` is the last tail)
    }
    Some(SurfaceSettings {
        gen,
        theme,
        profile,
        hour_fmt,
        locale: fields[0],
        tz: fields[1],
        keymap: fields[2],
        icons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_surface::OP_SURFACE_INPUT;
    use crate::surface_text::REGION_HOUR_24;

    #[test]
    fn surface_settings_round_trip() {
        let snap = SurfaceSettings {
            gen: 0xDEAD_BEEF,
            theme: 0x31, // light + accent 3
            profile: 1,
            hour_fmt: REGION_HOUR_24,
            locale: "de-DE",
            tz: "Europe/Berlin",
            keymap: "de",
            icons: crate::icon_byte::pack_icons(1, 3),
        };
        let (f, n) = encode_surface_settings(&snap).unwrap();
        assert_eq!(decode_surface_settings(&f[..n]), Some(snap));
        // Empty strings are valid (unset fields).
        let empty = SurfaceSettings { locale: "", tz: "", keymap: "", ..snap };
        let (f, n) = encode_surface_settings(&empty).unwrap();
        assert_eq!(decode_surface_settings(&f[..n]), Some(empty));
    }

    #[test]
    fn test_reject_surface_settings_malformed() {
        let snap = SurfaceSettings {
            gen: 7,
            theme: 1,
            profile: 0,
            hour_fmt: 0,
            locale: "de-DE",
            tz: "UTC",
            keymap: "de",
            icons: crate::icon_byte::pack_icons(1, 3),
        };
        // Oversize fields reject on encode.
        assert!(encode_surface_settings(&SurfaceSettings {
            locale: "x-way-too-long-locale",
            ..snap
        })
        .is_none());
        assert!(
            encode_surface_settings(&SurfaceSettings { keymap: "way-too-long", ..snap }).is_none()
        );
        let (f, n) = encode_surface_settings(&snap).unwrap();
        // Truncation anywhere fails closed.
        for cut in [n - 1, n - 4, HEADER_LEN + 8, HEADER_LEN + 2] {
            assert_eq!(decode_surface_settings(&f[..cut]), None, "cut at {cut}");
        }
        // Lying length field fails closed.
        let mut lying = f;
        lying[11] = 200;
        assert_eq!(decode_surface_settings(&lying[..n]), None);
        // Wrong op fails closed.
        let mut wrong_op = f;
        wrong_op[3] = OP_SURFACE_INPUT;
        assert_eq!(decode_surface_settings(&wrong_op[..n]), None);
    }

    fn icons_snap(icons: u8) -> SurfaceSettings<'static> {
        SurfaceSettings {
            gen: 9,
            theme: 0,
            profile: 0,
            hour_fmt: 0,
            locale: "de-DE",
            tz: "Europe/Berlin",
            keymap: "de",
            icons,
        }
    }

    /// The icons byte is the frame's last byte and decodes back whatever its value — every one
    /// of the 256, at the longest and the shortest frame.
    #[test]
    fn the_icons_byte_rides_the_snapshot_tail() {
        for icons in 0..=u8::MAX {
            let snap = icons_snap(icons);
            let (f, n) = encode_surface_settings(&snap).unwrap();
            assert_eq!(f[n - 1], icons, "the tail is the last byte");
            assert_eq!(decode_surface_settings(&f[..n]), Some(snap));
            let empty = SurfaceSettings { locale: "", tz: "", keymap: "", ..snap };
            let (f, n) = encode_surface_settings(&empty).unwrap();
            assert_eq!(n, FIXED_LEN);
            assert_eq!(decode_surface_settings(&f[..n]).map(|s| s.icons), Some(icons));
        }
        let full = SurfaceSettings {
            locale: "abcdefghijklmnop",
            tz: "abcdefghijklmnopqrstuvwxyz012345",
            keymap: "abcdefgh",
            ..icons_snap(0xFF)
        };
        let (f, n) = encode_surface_settings(&full).unwrap();
        assert_eq!(n, SURFACE_SETTINGS_FRAME_MAX);
        assert_eq!(decode_surface_settings(&f[..n]), Some(full));
    }

    /// A snapshot that ends at `keymap` (the frame before the amendment) is refused.
    #[test]
    fn test_reject_snapshot_without_icons_tail() {
        let (f, n) = encode_surface_settings(&icons_snap(0x05)).unwrap();
        assert_eq!(decode_surface_settings(&f[..n - 1]), None);
        let empty = SurfaceSettings { locale: "", tz: "", keymap: "", ..icons_snap(0x05) };
        let (f, n) = encode_surface_settings(&empty).unwrap();
        assert_eq!(decode_surface_settings(&f[..n - 1]), None);
    }

    /// A byte past the icons tail is refused, also past the longest legal frame.
    #[test]
    fn test_reject_snapshot_with_a_trailing_byte() {
        let (f, n) = encode_surface_settings(&icons_snap(0x05)).unwrap();
        let mut long = [0u8; SURFACE_SETTINGS_FRAME_MAX + 1];
        long[..n].copy_from_slice(&f[..n]);
        assert_eq!(decode_surface_settings(&long[..n + 1]), None);
        let full = SurfaceSettings {
            locale: "abcdefghijklmnop",
            tz: "abcdefghijklmnopqrstuvwxyz012345",
            keymap: "abcdefgh",
            ..icons_snap(0x05)
        };
        let (f, n) = encode_surface_settings(&full).unwrap();
        long[..n].copy_from_slice(&f[..n]);
        long[n] = 0x05;
        assert_eq!(decode_surface_settings(&long[..n + 1]), None);
    }

    /// Reserved icon bits reach the receiver as sent, and they never change the decoded style or
    /// folder.
    #[test]
    fn reserved_icon_bits_do_not_change_decoding() {
        use crate::icon_byte::unpack_icons;
        for icons in 0..=u8::MAX {
            let (f, n) = encode_surface_settings(&icons_snap(icons)).unwrap();
            let got = decode_surface_settings(&f[..n]).map(|s| unpack_icons(s.icons));
            assert_eq!(got, Some(unpack_icons(icons & 0x1F)), "byte {icons:#04x}");
        }
    }
}
