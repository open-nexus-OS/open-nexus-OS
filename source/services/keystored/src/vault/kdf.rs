// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The login password's stretch (RFC-0138 part 2): Argon2id 1.3 over memory this
//!   module reserves and wipes itself, and the parameters a credential may carry
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable at rest — a credential stores `m_kib` and `t`; the floor and the cap
//!   decide whether a stored credential is one
//! TEST_COVERAGE: unit tests below (the RFC 9106 vector, one derivation at the floor with its
//!   time, the bounds, the tuning rule, memory that cannot be had)
//!
//! PUBLIC API:
//!   - Params: `m_kib` and `t` inside floor and cap; no other value of the type exists
//!   - tune: the parameters a measured floor derivation asks for
//!   - Scratch::reserve: the derivation's memory, or `None` — before anything is counted
//!   - stretch: Argon2id(password, salt, m, t, p = 1) -> 32 bytes; the memory is wiped
//!
//! INVARIANTS:
//!   - Nothing below the floor (19456 KiB, t = 2, p = 1) can be expressed, whatever the time.
//!   - The block memory is reserved with `try_reserve_exact`: memory that cannot be had is an
//!     answer, never an abort. It holds the password's whole stretch, so `Scratch` wipes every
//!     block when it is dropped after use — on the way out of `stretch`, error or not. (The
//!     crate wipes only memory it reserved itself.)
//!   - The result is `Zeroizing`; nothing here has a `Debug` that shows a byte of it.
//!   - `p = 1` always: one hart, wherever the scheduler puts it.
//!
//! COST: the reserved kibibytes are a mapping of their own for the time of one derivation: the heap
//! maps a block of 1 MiB or more by itself and its drop gives it back (ADR-0118). A heap that kept
//! them in one region ran out at the fourth derivation (board, 2026-12-28).
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use argon2::{Algorithm, Argon2, Block, Version};
use zeroize::{Zeroize, Zeroizing};

/// Least memory of a derivation, in KiB (RFC 9106's second recommendation).
pub const FLOOR_M_KIB: u32 = 19_456;
/// Most memory of a derivation, in KiB.
pub const CAP_M_KIB: u32 = 32_768;
/// Fewest passes.
pub const FLOOR_T: u8 = 2;
/// Most passes.
pub const CAP_T: u8 = 16;
/// Length of a credential's salt.
pub const SALT_LEN: usize = 16;
/// Length of the stretched key.
pub const KEY_LEN: usize = 32;
/// The time a derivation is tuned towards, in milliseconds (best effort, never a refusal).
pub const TARGET_MS: u64 = 250;

const KIB_PER_MIB: u32 = 1024;

const _: () = {
    // Whole MiB, both.
    assert!(FLOOR_M_KIB / KIB_PER_MIB * KIB_PER_MIB == FLOOR_M_KIB);
    assert!(CAP_M_KIB / KIB_PER_MIB * KIB_PER_MIB == CAP_M_KIB);
    assert!(FLOOR_M_KIB < CAP_M_KIB && FLOOR_T < CAP_T);
    // One block is one KiB; with one lane every multiple of four blocks is used whole, and a
    // whole MiB is such a multiple.
    assert!(Block::SIZE == 1024);
    // What one derivation may take from the machine, for its quarter of a second.
    assert!(CAP_M_KIB as usize * 1024 == 32 * 1024 * 1024);
};

/// The parameters of one derivation. Only values inside floor and cap exist.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Params {
    m_kib: u32,
    t: u8,
}

impl Params {
    /// The floor: every device starts here and never goes below.
    pub const FLOOR: Self = Self { m_kib: FLOOR_M_KIB, t: FLOOR_T };

    /// These parameters, or `None` outside 19456..=32768 KiB or 2..=16 passes.
    #[must_use]
    pub const fn new(m_kib: u32, t: u8) -> Option<Self> {
        if m_kib < FLOOR_M_KIB || m_kib > CAP_M_KIB || t < FLOOR_T || t > CAP_T {
            return None;
        }
        Some(Self { m_kib, t })
    }

    /// Memory in KiB.
    #[must_use]
    pub const fn m_kib(self) -> u32 {
        self.m_kib
    }

    /// Passes.
    #[must_use]
    pub const fn t(self) -> u8 {
        self.t
    }

    fn argon(self) -> Option<argon2::Params> {
        argon2::Params::new(self.m_kib, u32::from(self.t), 1, Some(KEY_LEN)).ok()
    }
}

/// The parameters for a device whose derivation at the floor took `ms0` milliseconds: the floor
/// if that is 250 ms or more; else memory grows towards 250 ms (whole MiB, at most the cap), and
/// if the cap is still too fast, the passes do (at most 16).
#[must_use]
pub fn tune(ms0: u64) -> Params {
    let ms0 = ms0.max(1);
    if ms0 >= TARGET_MS {
        return Params::FLOOR;
    }
    let (floor, cap) = (u64::from(FLOOR_M_KIB), u64::from(CAP_M_KIB));
    let mib = u64::from(KIB_PER_MIB);
    let m_kib = (floor * TARGET_MS / ms0).min(cap) / mib * mib;
    let mut t = u64::from(FLOOR_T);
    if m_kib == cap {
        let estimate = (ms0 * cap / floor).max(1);
        if estimate < TARGET_MS {
            t = (t * TARGET_MS).div_ceil(estimate).min(u64::from(CAP_T));
        }
    }
    // Both values are inside their bounds by the lines above; the floor is the answer if not.
    Params::new(m_kib.max(floor) as u32, t as u8).unwrap_or(Params::FLOOR)
}

/// The memory of one derivation. Wiped when dropped after use.
pub struct Scratch {
    blocks: Vec<Block>,
    used: bool,
}

impl Scratch {
    /// Reserves the memory `params` needs; `None` if it cannot be had (nothing is reserved).
    #[must_use]
    pub fn reserve(params: Params) -> Option<Self> {
        let count = params.argon()?.block_count();
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count).ok()?;
        blocks.resize(count, Block::new());
        Some(Self { blocks, used: false })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.used {
            self.blocks.iter_mut().zeroize();
        }
    }
}

/// Argon2id 1.3 of `password` under `salt` with `params`, one lane, 32 bytes. `None` if
/// `scratch` was reserved for other parameters. The memory is wiped on every way out.
#[must_use]
pub fn stretch(
    mut scratch: Scratch,
    password: &[u8],
    salt: &[u8; SALT_LEN],
    params: Params,
) -> Option<Zeroizing<[u8; KEY_LEN]>> {
    let argon = params.argon()?;
    if scratch.blocks.len() != argon.block_count() {
        return None;
    }
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon);
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    scratch.used = true;
    argon
        .hash_password_into_with_memory(
            password,
            salt,
            out.as_mut_slice(),
            scratch.blocks.as_mut_slice(),
        )
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::{AssociatedData, ParamsBuilder};

    /// RFC 9106 section 5.3: Argon2id, version 19, 32 KiB, 3 passes, 4 lanes, with a secret and
    /// associated data. It proves the crate in this graph, over memory handed in from outside.
    #[test]
    fn the_rfc_9106_argon2id_vector() {
        let mut builder = ParamsBuilder::new();
        builder.m_cost(32).t_cost(3).p_cost(4).output_len(32);
        builder.data(AssociatedData::new(&[4u8; 12]).unwrap());
        let params = builder.build().unwrap();
        let mut blocks = vec![Block::new(); params.block_count()];
        let argon = Argon2::new_with_secret(&[3u8; 8], Algorithm::Argon2id, Version::V0x13, params)
            .unwrap();
        let mut tag = [0u8; 32];
        argon
            .hash_password_into_with_memory(&[1u8; 32], &[2u8; 16], &mut tag, &mut blocks[..])
            .unwrap();
        let expected: [u8; 32] = [
            0x0d, 0x64, 0x0d, 0xf5, 0x8d, 0x78, 0x76, 0x6c, 0x08, 0xc0, 0x37, 0xa3, 0x4a, 0x8b,
            0x53, 0xc9, 0xd0, 0x1e, 0xf0, 0x45, 0x2d, 0x75, 0xb6, 0x5e, 0xb5, 0x25, 0x20, 0xe9,
            0x6b, 0x01, 0xe6, 0x59,
        ];
        assert_eq!(tag, expected);
    }

    /// One real derivation at the floor: its time is printed (`--nocapture`), it is what the
    /// crate's own path gives, and salt and password both decide it.
    #[test]
    fn one_derivation_at_the_floor() {
        let salt = [0x5A; SALT_LEN];
        let run = |password: &[u8], salt: &[u8; SALT_LEN]| {
            let scratch = Scratch::reserve(Params::FLOOR).unwrap();
            stretch(scratch, password, salt, Params::FLOOR).unwrap()
        };
        let started = std::time::Instant::now();
        let key = run(b"synthetic password", &salt);
        println!(
            "keystored kdf: floor m_kib={FLOOR_M_KIB} t={FLOOR_T} p=1 ms={}",
            started.elapsed().as_millis()
        );
        let argon = Argon2::new(
            Algorithm::Argon2id,
            Version::V0x13,
            argon2::Params::new(FLOOR_M_KIB, 2, 1, Some(32)).unwrap(),
        );
        let mut reference = [0u8; KEY_LEN];
        argon.hash_password_into(b"synthetic password", &salt, &mut reference).unwrap();
        assert_eq!(*key, reference);
        assert_ne!(*run(b"synthetic passwore", &salt), reference);
        assert_ne!(*run(b"synthetic password", &[0x5B; SALT_LEN]), reference);
    }

    #[test]
    fn test_reject_parameters_below_the_floor_or_above_the_cap() {
        assert_eq!(Params::new(FLOOR_M_KIB, FLOOR_T), Some(Params::FLOOR));
        assert!(Params::new(CAP_M_KIB, CAP_T).is_some());
        for (m_kib, t) in [
            (FLOOR_M_KIB - 1, FLOOR_T),
            (0, FLOOR_T),
            (8, 16),
            (CAP_M_KIB + 1, FLOOR_T),
            (u32::MAX, FLOOR_T),
            (FLOOR_M_KIB, FLOOR_T - 1),
            (FLOOR_M_KIB, 0),
            (FLOOR_M_KIB, CAP_T + 1),
            (FLOOR_M_KIB, u8::MAX),
        ] {
            assert_eq!(Params::new(m_kib, t), None, "m_kib={m_kib} t={t}");
        }
    }

    #[test]
    fn tuning_only_goes_up_and_stays_inside_the_cap() {
        // Slow enough at the floor: the floor.
        for ms0 in [250, 251, 900, 60_000, u64::MAX] {
            assert_eq!(tune(ms0), Params::FLOOR, "{ms0}");
        }
        // Faster: memory first, in whole MiB.
        assert_eq!(tune(200), Params::new(23 * 1024, 2).unwrap());
        assert_eq!(tune(160), Params::new(29 * 1024, 2).unwrap());
        assert_eq!(tune(150), Params::new(31 * 1024, 2).unwrap());
        // The cap still too fast (148 ms * 32768 / 19456 = 249): more passes, at most 16.
        assert_eq!(tune(148), Params::new(CAP_M_KIB, 3).unwrap());
        assert_eq!(tune(100), Params::new(CAP_M_KIB, 3).unwrap());
        assert_eq!(tune(20), Params::new(CAP_M_KIB, 16).unwrap());
        assert_eq!(tune(0), Params::new(CAP_M_KIB, 16).unwrap());
        for ms0 in 0..600 {
            let tuned = tune(ms0);
            assert!(tuned.m_kib() >= FLOOR_M_KIB && tuned.m_kib() <= CAP_M_KIB, "{ms0}");
            assert!(tuned.t() >= FLOOR_T && tuned.t() <= CAP_T, "{ms0}");
            assert_eq!(tuned.m_kib() % 1024, 0, "{ms0}");
        }
    }

    #[test]
    fn test_reject_memory_reserved_for_other_parameters() {
        let bigger = Params::new(FLOOR_M_KIB + 1024, 2).unwrap();
        let scratch = Scratch::reserve(Params::FLOOR).unwrap();
        assert!(stretch(scratch, b"synthetic", &[1; SALT_LEN], bigger).is_none());
    }
}
