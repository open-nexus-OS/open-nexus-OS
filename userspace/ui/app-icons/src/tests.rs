// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

use super::*;
use nexus_layout_types::Rgba8;

const APPS: &[&str] = &["calculator", "chat", "images", "settings", "stash"];
const TEAL: Rgba8 = Rgba8::new(0x14, 0xB8, 0xA6, 255);

fn size_of(a: AppIconArt) -> u32 {
    match a {
        AppIconArt::Sprite(s) => s.size,
        AppIconArt::Planes(p) => p.size,
    }
}

#[test]
fn every_app_has_art_at_every_ladder_size() {
    for app in APPS {
        assert!(has_artwork(app), "{app}");
        for &s in baked::MASTER_SIZES.iter().chain(baked::MICRO_SIZES) {
            assert_eq!(art(app, s).map(size_of), Some(s), "{app}@{s}");
        }
    }
    assert!(art("no-such-app", 64).is_none());
    assert!(!has_artwork("no-such-app"));
}

#[test]
fn micro_is_chosen_at_or_below_24() {
    assert_eq!(art("chat", 22).map(size_of), Some(22));
    assert_eq!(art("chat", 16).map(size_of), Some(22));
    assert_eq!(art("chat", 24).map(size_of), Some(22), "24 is still the micro's");
    assert_eq!(art("chat", 25).map(size_of), Some(34), "above 24 the master");
    // The micro has no rim; the master has.
    let roles = |s| match art("chat", s) {
        Some(AppIconArt::Planes(p)) => p.roles,
        _ => panic!("chat is Rams"),
    };
    assert!(!roles(22).contains(&Role::Rim));
    assert!(roles(88).contains(&Role::Rim));
}

#[test]
fn an_unbaked_size_takes_the_next_larger_baked_size() {
    assert_eq!(art("chat", 30).map(size_of), Some(34));
    assert_eq!(art("chat", 50).map(size_of), Some(56));
    assert_eq!(art("chat", 64).map(size_of), Some(88));
    assert_eq!(art("chat", 200).map(size_of), Some(88), "past the ladder the largest");
}

#[test]
fn stash_is_free_standing_and_style_invariant() {
    for s in [22, 40, 88] {
        let Some(AppIconArt::Sprite(sprite)) = art("stash", s) else {
            panic!("stash@{s} is a sprite")
        };
        assert_eq!(sprite.rgba.len() as u32, sprite.size * sprite.size * 4);
        let px = |x: u32, y: u32| sprite.rgba[((y * sprite.size + x) * 4 + 3) as usize];
        assert_eq!(px(0, 0), 0, "no tile: the corner is clear");
    }
}

#[test]
fn planes_per_art_stay_within_five_and_fill_their_box() {
    for app in APPS {
        for &s in baked::MASTER_SIZES.iter().chain(baked::MICRO_SIZES) {
            if let Some(AppIconArt::Planes(p)) = art(app, s) {
                assert!(p.roles.len() <= 5, "{app}@{s}");
                assert_eq!(p.coverage.len(), p.roles.len() * (s * s) as usize, "{app}@{s}");
                // The tile covers the middle fully and leaves the corner.
                let mid = ((s / 2) * s + s / 2) as usize;
                assert_eq!(p.coverage[mid], 255, "{app}@{s} tile");
                assert_eq!(p.coverage[0], 0, "{app}@{s} corner");
            }
        }
    }
    assert!(art("images", 88)
        .is_some_and(|a| matches!(a, AppIconArt::Planes(p) if p.roles.contains(&Role::Ground))));
}

#[test]
fn the_generated_bytes_stay_under_todays_bake() {
    // Five apps × five sizes of RGBA before 2026-12-20; four styles, the micro and the 34 now.
    assert!(baked_bytes() <= 377_600, "{} bytes", baked_bytes());
}

#[test]
fn the_four_styles_resolve_the_design_values_for_teal() {
    let roles = [Role::Tile, Role::Rim, Role::Ink, Role::Accent, Role::Ground];
    let layers = |style| {
        let (l, n) = icon_layers(&roles, style, TEAL);
        l[..usize::from(n)].to_vec()
    };
    let near = |c: Rgba8, want: (u8, u8, u8)| {
        c.r.abs_diff(want.0) <= 1 && c.g.abs_diff(want.1) <= 1 && c.b.abs_diff(want.2) <= 1
    };
    let std = layers(IconStyle::Default);
    assert_eq!(std.len(), 5);
    assert_eq!(
        (std[0].top, std[0].bottom),
        (Rgba8::new(0xDC, 0xD8, 0xCE, 255), Rgba8::new(0xC9, 0xC4, 0xB8, 255))
    );
    assert_eq!(std[1].top, Rgba8::new(0x1C, 0x1B, 0x19, 31), "the rim: ink at .12");
    assert!(
        std[0].starts_group && std[1].starts_group && std[2].starts_group && !std[3].starts_group
    );

    let tint = layers(IconStyle::Tinted);
    assert!(near(tint[0].top, (58, 195, 180)) && tint[0].bottom == TEAL);
    assert!(near(tint[2].top, (2, 22, 20)) && near(tint[3].top, (227, 246, 244)));
    assert_eq!(tint[4].top, TEAL, "the ground takes the tint");

    let glass = layers(IconStyle::Clear);
    assert_eq!(glass.len(), 5, "overlay, tile, rim, ink, accent — the ground is a hole");
    assert_eq!((glass[0].top.a, glass[0].bottom.a), (97, 15), "the frosted overlay .38 → .06");
    assert_eq!(glass[1].top.a, 117, "the tile at .46");
    assert!(glass.iter().all(|l| l.plane != 4), "no ground layer");

    let dark = layers(IconStyle::Dark);
    assert_eq!(dark.len(), 4);
    assert!(near(dark[0].top, (43, 66, 77)) && near(dark[0].bottom, (18, 32, 36)));
    assert!(near(dark[2].top, (234, 238, 230)) && near(dark[3].top, (101, 200, 185)));

    // The micro carries no rim: its layers skip it and keep the plane numbers right.
    let (micro, n) = icon_layers(&[Role::Tile, Role::Ink, Role::Accent], IconStyle::Default, TEAL);
    assert_eq!(n, 3);
    assert_eq!([micro[0].plane, micro[1].plane, micro[2].plane], [0, 1, 2]);
    assert_eq!(IconStyle::from_name("tinted"), IconStyle::Tinted);
    assert_eq!(IconStyle::from_name("neon"), IconStyle::Default);
}

/// The asset gate itself, on synthetic files.
mod gate {
    use crate::rams::*;
    include!("../build/gate.rs");

    const TILE: &str = r##"<defs><linearGradient id="bg" x1="12" y1="0" x2="12" y2="24" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#DCD8CE"/><stop offset="1" stop-color="#C9C4B8"/></linearGradient></defs><g data-layer="background"><rect width="24" height="24" rx="5.4" fill="url(#bg)"/></g>"##;

    fn micro(body: &str) -> String {
        format!(r#"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">{body}</svg>"#)
    }

    #[test]
    fn a_rams_micro_bakes_and_passes_its_self_check() {
        let svg = micro(&format!(
            r##"{TILE}<g data-layer="symbol"><rect x="6" y="6" width="12" height="12" fill="#1C1B19"/><circle cx="12" cy="12" r="3" fill="#0E7C7B"/></g>"##
        ));
        let art = bake(&svg, 22, 22, true).expect("bakes");
        assert!(
            matches!(&art, BakedArt::Planes { roles, .. } if roles == &[Role::Tile, Role::Ink, Role::Accent])
        );
        assert!(self_check(&svg, &art, 22, 22).expect("passes") <= SELF_CHECK_BOUND);
    }

    #[test]
    fn a_free_standing_icon_bakes_one_sprite() {
        let svg = micro(
            r##"<g data-layer="symbol"><rect x="2" y="6" width="20" height="14" fill="#14B8A6"/></g>"##,
        );
        let BakedArt::Rgba(rgba) = bake(&svg, 22, 22, true).expect("bakes") else {
            panic!("no background layer = free-standing");
        };
        assert_eq!(rgba.len(), 22 * 22 * 4);
        assert_eq!(rgba[3], 0, "the corner above the folder is clear");
    }

    #[test]
    fn test_reject_icon_without_symbol_layer() {
        let e = bake(&micro(TILE), 22, 22, true).err().expect("refused");
        assert!(e.contains("symbol"), "{e}");
    }

    #[test]
    fn test_reject_rams_symbol_paint_outside_the_palette() {
        let svg = micro(&format!(
            r##"{TILE}<g data-layer="symbol"><rect x="6" y="6" width="12" height="12" fill="#FF0000"/></g>"##
        ));
        let e = bake(&svg, 22, 22, true).err().expect("refused");
        assert!(e.contains("outside the palette"), "{e}");
    }

    #[test]
    fn test_reject_gradient_family_background() {
        let svg = micro(
            r##"<defs><linearGradient id="g" x1="12" y1="0" x2="12" y2="24" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#3A3D48"/><stop offset="1" stop-color="#0F0F1A"/></linearGradient></defs><g data-layer="background"><rect width="24" height="24" fill="url(#g)"/></g><g data-layer="symbol"><rect x="6" y="6" width="12" height="12" fill="#FFFFFF"/></g>"##,
        );
        let e = bake(&svg, 22, 22, true).err().expect("refused");
        assert!(e.contains("not supported until"), "{e}");
    }

    #[test]
    fn test_reject_unknown_data_layer() {
        let svg = micro(
            r##"<g data-layer="shadow"><rect width="4" height="4" fill="#1C1B19"/></g><g data-layer="symbol"><rect width="4" height="4" fill="#1C1B19"/></g>"##,
        );
        let e = bake(&svg, 22, 22, true).err().expect("refused");
        assert!(e.contains("unknown data-layer"), "{e}");
    }

    #[test]
    fn test_reject_view_box_origin() {
        let svg = r##"<svg viewBox="60 200 24 24" xmlns="http://www.w3.org/2000/svg"><g data-layer="symbol"><rect width="4" height="4" fill="#1C1B19"/></g></svg>"##;
        let e = bake(svg, 22, 22, true).err().expect("refused");
        assert!(e.contains("viewBox"), "{e}");
    }

    #[test]
    fn test_reject_missing_micro_variant() {
        let dir = std::env::temp_dir().join(format!("app-icons-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let master = dir.join("icon.svg");
        std::fs::write(&master, "<svg/>").expect("write");
        std::fs::write(dir.join("icon.symbolic.svg"), "<svg/>").expect("write");
        let e = variant_paths(&master).err().expect("refused");
        assert!(e.contains("icon.micro.svg"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_reject_symbolic_with_layers() {
        let svg = r#"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><g data-layer="symbol"><path d="M4 4h16" stroke="currentColor"/></g></svg>"#;
        assert!(check_symbolic(svg).err().expect("refused").contains("data-layer"));
    }
}
