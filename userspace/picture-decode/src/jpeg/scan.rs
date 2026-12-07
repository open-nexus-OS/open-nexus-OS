// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the entropy stage of a JPEG scan (ITU T.81 annex F and G): Huffman-coded blocks in
//! MCU order, restart markers, and for a progressive picture the four kinds of pass — the first
//! and the refining pass of the DC coefficient and of a band of AC coefficients. A scan is
//! decoded a few MCU rows at a time and remembers where it stands, so a caller stops between
//! rows.
//!
//! A block the window does not keep is still read — the stream has no other way past it — but
//! its AC symbols are stepped over in one lookup each.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the JPEG conformance corpus (baseline, progressive, restart intervals,
//!   scans per component); tests/reject.rs; tests/fidelity.rs (windows)

use super::bits::Bits;
use super::coef::{Store, Target};
use super::huff::{extend, Huff};
use super::{Head, ScanHead};
use crate::Error;

/// What a scan codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Whole blocks (a sequential picture).
    Whole,
    DcFirst,
    DcRefine,
    AcFirst,
    AcRefine,
}

/// A component in a scan: its tables and its blocks per MCU.
#[derive(Debug, Clone, Copy, Default)]
struct Part {
    ci: usize,
    dc: usize,
    ac: usize,
    bh: usize,
    bv: usize,
}

/// The blocks of a picture: per component (columns, rows), and the MCUs of an interleaved scan.
pub(crate) struct Blocks {
    pub(crate) comp: [(usize, usize); 3],
    pub(crate) mcus: (usize, usize),
}

pub(crate) struct Scan<'a> {
    bits: Bits<'a>,
    parts: [Part; 3],
    nparts: usize,
    pass: Pass,
    ss: usize,
    se: usize,
    al: u32,
    mcu_cols: usize,
    mcu_rows: usize,
    /// The next MCU row.
    row: usize,
    pred: [i32; 3],
    /// Blocks still to come whose band is ended (ITU T.81 G.1.2.2).
    eobrun: u32,
    interval: u32,
    to_restart: u32,
    next_restart: u32,
}

impl<'a> Scan<'a> {
    /// A scan of `head`'s picture as `sh` states it. The caller has admitted the scan's place
    /// in the picture's progression.
    pub(crate) fn new(head: &Head<'a>, sh: &ScanHead, blocks: &Blocks) -> Result<Self, Error> {
        let pass = match (head.progressive, sh.ss == 0, sh.ah == 0) {
            (false, ..) => Pass::Whole,
            (true, true, true) => Pass::DcFirst,
            (true, true, false) => Pass::DcRefine,
            (true, false, true) => Pass::AcFirst,
            (true, false, false) => Pass::AcRefine,
        };
        let mut parts = [Part::default(); 3];
        for (part, &(ci, dc, ac)) in parts.iter_mut().zip(&sh.comps[..sh.ncomp]) {
            let needs_dc = matches!(pass, Pass::Whole | Pass::DcFirst);
            let needs_ac = matches!(pass, Pass::Whole | Pass::AcFirst | Pass::AcRefine);
            if (needs_dc && !head.huff_set[dc]) || (needs_ac && !head.huff_set[4 + ac]) {
                return Err(Error::Malformed("jpeg: huffman table missing"));
            }
            // A DC symbol is a count of bits.
            if needs_dc && head.huff[dc].max_symbol > 16 {
                return Err(Error::Malformed("jpeg: huffman table"));
            }
            let (bh, bv) =
                if sh.ncomp == 1 { (1, 1) } else { (head.comps[ci].h, head.comps[ci].v) };
            *part = Part { ci, dc, ac: 4 + ac, bh, bv };
        }
        let (mcu_cols, mcu_rows) =
            if sh.ncomp == 1 { blocks.comp[parts[0].ci] } else { blocks.mcus };
        Ok(Self {
            bits: Bits::new(head.data, sh.data),
            parts,
            nparts: sh.ncomp,
            pass,
            ss: sh.ss,
            se: sh.se,
            al: sh.al,
            mcu_cols,
            mcu_rows,
            row: 0,
            pred: [0; 3],
            eobrun: 0,
            interval: head.restart,
            to_restart: head.restart,
            next_restart: 0,
        })
    }

    /// The next MCU row.
    pub(crate) const fn row(&self) -> usize {
        self.row
    }

    pub(crate) const fn finished(&self) -> bool {
        self.row >= self.mcu_rows
    }

    /// MCU rows of this scan per MCU row of the picture: a scan of one component counts in
    /// that component's block rows.
    pub(crate) fn rows_per_picture_row(&self, head: &Head<'_>) -> usize {
        if self.nparts == 1 {
            head.comps[self.parts[0].ci].v
        } else {
            1
        }
    }

    /// Where the bytes after the scan's data are looked for.
    pub(crate) const fn position(&self) -> usize {
        self.bits.position()
    }

    /// Decodes up to `count` MCU rows into `stores` (one per component of the picture).
    pub(crate) fn rows(
        &mut self,
        count: usize,
        huff: &[Huff],
        stores: &mut [Store],
    ) -> Result<(), Error> {
        for _ in 0..count {
            if self.finished() {
                break;
            }
            for mx in 0..self.mcu_cols {
                if self.interval != 0 {
                    if self.to_restart == 0 {
                        self.bits.restart(self.next_restart)?;
                        self.next_restart = (self.next_restart + 1) & 7;
                        self.pred = [0; 3];
                        self.eobrun = 0;
                        self.to_restart = self.interval;
                    }
                    self.to_restart -= 1;
                }
                for p in 0..self.nparts {
                    let part = self.parts[p];
                    for j in 0..part.bv {
                        for i in 0..part.bh {
                            let (bx, by) = (mx * part.bh + i, self.row * part.bv + j);
                            self.block(part, huff, &mut stores[part.ci], bx, by)?;
                        }
                    }
                }
            }
            if self.bits.overran() {
                return Err(self.bits.overrun_error());
            }
            self.row += 1;
        }
        Ok(())
    }

    fn block(
        &mut self,
        part: Part,
        huff: &[Huff],
        store: &mut Store,
        bx: usize,
        by: usize,
    ) -> Result<(), Error> {
        let bits = &mut self.bits;
        match self.pass {
            Pass::Whole => {
                let keeps_ac = store.keeps_ac;
                let diff = dc_diff(bits, &huff[part.dc])?;
                let dc = self.pred[part.ci].wrapping_add(diff);
                self.pred[part.ci] = dc;
                whole(bits, &huff[part.ac], dc, store.target(bx, by), keeps_ac)
            }
            Pass::DcFirst => {
                let diff = dc_diff(bits, &huff[part.dc])?;
                let dc = self.pred[part.ci].wrapping_add(diff);
                self.pred[part.ci] = dc;
                if let Some((coefs, _)) = store.target(bx, by) {
                    coefs[0] = dc.wrapping_shl(self.al) as i16;
                }
                Ok(())
            }
            Pass::DcRefine => {
                if bits.get(1) != 0 {
                    if let Some((coefs, _)) = store.target(bx, by) {
                        coefs[0] |= 1 << self.al;
                    }
                }
                Ok(())
            }
            Pass::AcFirst | Pass::AcRefine => {
                let (nonzero, target) = store
                    .tracked(bx, by)
                    .ok_or(Error::Malformed("jpeg: block outside its component"))?;
                let mut band = Band { nonzero, target, ss: self.ss, se: self.se, al: self.al };
                if self.pass == Pass::AcFirst {
                    band.first(bits, &huff[part.ac], &mut self.eobrun)
                } else {
                    band.refine(bits, &huff[part.ac], &mut self.eobrun)
                }
            }
        }
    }
}

/// The difference a DC symbol and its bits state.
#[inline]
fn dc_diff(bits: &mut Bits<'_>, table: &Huff) -> Result<i32, Error> {
    let (len, size) = table.peek(bits)?;
    let size = u32::from(size);
    if size > 16 {
        return Err(Error::Malformed("jpeg: huffman code"));
    }
    let diff = extend(bits.value_after(len, size), size);
    bits.skip(len + size);
    Ok(diff)
}

/// The AC coefficients of a whole block, kept where the block has a place for them.
#[inline]
fn whole(
    bits: &mut Bits<'_>,
    ac: &Huff,
    dc: i32,
    target: Option<Target<'_>>,
    keeps_ac: bool,
) -> Result<(), Error> {
    let coefs = match target {
        Some((coefs, slots)) if keeps_ac => {
            coefs[0] = dc as i16;
            let mut k = 1;
            while k < 64 {
                // A symbol and its value are at most 31 bits: one refill serves both.
                let (len, symbol) = ac.peek(bits)?;
                let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
                let value = extend(bits.value_after(len, size), size);
                bits.skip(len + size);
                if size == 0 {
                    if run != 15 {
                        break;
                    }
                    k += 16;
                    continue;
                }
                k += run;
                if k > 63 {
                    return Err(Error::Malformed("jpeg: coefficient beyond the block"));
                }
                coefs[usize::from(slots[k])] = value as i16;
                k += 1;
            }
            return Ok(());
        }
        Some((coefs, _)) => Some(coefs),
        None => None,
    };
    if let Some(coefs) = coefs {
        coefs[0] = dc as i16;
    }
    let mut k = 1;
    while k < 64 {
        match ac.step_over(bits)? {
            0 => break,
            step => k += step,
        }
    }
    Ok(())
}

/// A band of AC coefficients of one block in a progressive pass.
struct Band<'s> {
    nonzero: &'s mut u64,
    target: Option<Target<'s>>,
    ss: usize,
    se: usize,
    al: u32,
}

impl Band<'_> {
    #[inline]
    fn set(&mut self, k: usize, value: i16) {
        *self.nonzero |= 1 << k;
        if let Some((coefs, slots)) = &mut self.target {
            coefs[usize::from(slots[k])] = value;
        }
    }

    /// One more bit of a coefficient that is nonzero already.
    #[inline]
    fn correct(&mut self, k: usize) {
        if let Some((coefs, slots)) = &mut self.target {
            let coef = &mut coefs[usize::from(slots[k])];
            let bit = 1i16 << self.al;
            if *coef & bit == 0 {
                *coef = if *coef >= 0 { coef.wrapping_add(bit) } else { coef.wrapping_sub(bit) };
            }
        }
    }

    /// The length of a run of ended bands a symbol and its bits state.
    #[inline]
    fn end_of_bands(bits: &mut Bits<'_>, run: usize) -> u32 {
        (1 << run) + bits.get(run as u32)
    }

    /// The first pass over the band (ITU T.81 G.1.2.2).
    fn first(&mut self, bits: &mut Bits<'_>, ac: &Huff, eobrun: &mut u32) -> Result<(), Error> {
        if *eobrun > 0 {
            *eobrun -= 1;
            return Ok(());
        }
        let mut k = self.ss;
        while k <= self.se {
            let symbol = ac.decode(bits)?;
            let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
            if size == 0 {
                if run != 15 {
                    *eobrun = Self::end_of_bands(bits, run) - 1;
                    break;
                }
                k += 16;
                continue;
            }
            k += run;
            if k > self.se {
                return Err(Error::Malformed("jpeg: coefficient beyond the band"));
            }
            let value = extend(bits.get(size), size);
            self.set(k, value.wrapping_shl(self.al) as i16);
            k += 1;
        }
        Ok(())
    }

    /// A refining pass over the band (ITU T.81 G.1.2.3): new coefficients of magnitude one,
    /// and one more bit for each that is nonzero already.
    fn refine(&mut self, bits: &mut Bits<'_>, ac: &Huff, eobrun: &mut u32) -> Result<(), Error> {
        let mut k = self.ss;
        if *eobrun == 0 {
            while k <= self.se {
                let symbol = ac.decode(bits)?;
                let (mut run, size) = (usize::from(symbol >> 4), symbol & 15);
                let mut value = 0i16;
                match size {
                    0 if run != 15 => {
                        *eobrun = Self::end_of_bands(bits, run);
                        break;
                    }
                    0 => {}
                    1 => value = if bits.get(1) != 0 { 1 << self.al } else { -1 << self.al },
                    _ => return Err(Error::Malformed("jpeg: refinement")),
                }
                // Past `run` coefficients that are still zero; each nonzero one on the way
                // takes its bit.
                while k <= self.se {
                    if (*self.nonzero >> k) & 1 != 0 {
                        if bits.get(1) != 0 {
                            self.correct(k);
                        }
                    } else {
                        if run == 0 {
                            break;
                        }
                        run -= 1;
                    }
                    k += 1;
                }
                if value != 0 {
                    if k > self.se {
                        return Err(Error::Malformed("jpeg: coefficient beyond the band"));
                    }
                    self.set(k, value);
                }
                k += 1;
            }
        }
        if *eobrun > 0 {
            while k <= self.se {
                if (*self.nonzero >> k) & 1 != 0 && bits.get(1) != 0 {
                    self.correct(k);
                }
                k += 1;
            }
            *eobrun -= 1;
        }
        Ok(())
    }
}
