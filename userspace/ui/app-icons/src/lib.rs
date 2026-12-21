// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

//! CONTEXT: `nexus-app-icons` — the baked app-icon artwork. Every app bundle ships three files
//! (`assets/icon.svg`, `icon.micro.svg`, `icon.symbolic.svg`; the manifest names the first as
//! `icon_svg`); the build script gates them and bakes the master at every drawn size and the
//! micro at the window chip's (`build/gate.rs`, docs/dev/ui/foundations/visual/icon-guidelines.md).
//! A Rams icon is baked as per-role planes that `look::icon_layers` colours in one of the four
//! styles under the live accent; a free-standing icon (Stash) is a plain sprite. Runtime is a
//! table lookup — no parsing, no allocation, `no_std`.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests` below — the ladder, the micro choice, the styles' design values, the
//! byte budget, and the asset gate on synthetic files; the build is the gate on the real assets

mod look;
mod rams;

pub use look::{icon_layers, IconStyle};
pub use rams::Role;

/// One generated table entry.
#[derive(Clone, Copy)]
pub(crate) enum Entry {
    Rgba(&'static [u8]),
    Planes(&'static [Role], &'static [u8]),
}

mod baked {
    include!(concat!(env!("OUT_DIR"), "/app_icons.rs"));
}

/// A free-standing art: `size × size` straight-alpha RGBA rows.
#[derive(Debug, Clone, Copy)]
pub struct AppIconSprite {
    pub size: u32,
    pub rgba: &'static [u8],
}

/// A Rams art: one `size × size` plane per role (`roles[i]` is plane `i`), one after another.
#[derive(Debug, Clone, Copy)]
pub struct AppIconPlanes {
    pub size: u32,
    pub roles: &'static [Role],
    pub coverage: &'static [u8],
}

/// The baked art of an app at a size.
#[derive(Debug, Clone, Copy)]
pub enum AppIconArt {
    Sprite(AppIconSprite),
    Planes(AppIconPlanes),
}

/// The art for an app id drawn at `size` pixels: the micro at 24 and below, the master above —
/// the smallest baked size that is at least `size`, else the largest (the painter samples
/// nearest, so any box renders). `None` = the app ships no artwork.
#[must_use]
pub fn art(id: &str, size: u32) -> Option<AppIconArt> {
    let ladder = if size <= 24 { baked::MICRO_SIZES } else { baked::MASTER_SIZES };
    let pick = |ladder: &[u32]| {
        let fit = ladder.iter().copied().filter(|&s| s >= size).min();
        let at = fit.or_else(|| ladder.iter().copied().max())?;
        baked::entry(id, at).map(|e| (at, e))
    };
    let (at, entry) = pick(ladder).or_else(|| pick(baked::MASTER_SIZES))?;
    Some(match entry {
        Entry::Rgba(rgba) => AppIconArt::Sprite(AppIconSprite { size: at, rgba }),
        Entry::Planes(roles, coverage) => {
            AppIconArt::Planes(AppIconPlanes { size: at, roles, coverage })
        }
    })
}

/// Whether an app ships icon artwork (drives the shell's tile branch).
#[must_use]
pub fn has_artwork(id: &str) -> bool {
    baked::MASTER_SIZES.iter().any(|&s| baked::entry(id, s).is_some())
}

/// The generated art bytes of every app at every size (the package's memory number).
#[must_use]
pub const fn baked_bytes() -> usize {
    baked::TOTAL_BYTES
}

#[cfg(test)]
mod tests;
