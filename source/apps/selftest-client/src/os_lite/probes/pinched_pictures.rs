// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a picture decoded on the running system, over the whole path an app's picture
//! takes (RFC-0123 §3/§8): a file's bytes in a memory object become a sealed source at the
//! broker, a probe answers the picture's size, a decode writes its pixels — the whole and a
//! tile — into an object the client made, in the session's worker process. The pixels are
//! compared by digest with what the SAME decoder gives on the host (`pinched::proof`, pinned
//! by the worker's test), and what is no picture, cut short, asked beyond its edges or into
//! too small an object is refused by name while the worker lives on.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: picture decode ok` / `picture reject ok`

extern crate alloc;

use pinched::broker::fnv1a;
use pinched::proof;
use pinched::protocol::{self as pn, picture_reason as reason, PictureDecode};

use super::pinched_session::{Object, Session};
use crate::markers::{emit_bytes, emit_line, emit_u64};

/// The sources of this proof, by number.
const PNG: u32 = 1;
const JPEG: u32 = 2;
const TEXT: u32 = 3;
const CUT: u32 = 4;
const NEVER: u32 = 9;

fn detail(what: &str, value: u64) {
    emit_bytes(b"picture-probe: ");
    emit_bytes(what.as_bytes());
    emit_bytes(b"=");
    emit_u64(value);
    emit_line("");
}

pub(crate) fn proofs(session: &Session) {
    emit_line(if decodes(session).is_some() {
        crate::markers::M_SELFTEST_PICTURE_DECODE_OK
    } else {
        crate::markers::M_SELFTEST_PICTURE_DECODE_FAIL
    });
    emit_line(if rejects(session).is_some() {
        crate::markers::M_SELFTEST_PICTURE_REJECT_OK
    } else {
        crate::markers::M_SELFTEST_PICTURE_REJECT_FAIL
    });
    for number in [PNG, JPEG, TEXT, CUT] {
        let _ = session.numbered(pn::OP_SOURCE_DROP, number);
    }
}

/// Hands the broker `bytes` as source `number`; its counters answer as the barrier that it
/// took them (a refused source is answered first, and is no counter).
fn source(session: &Session, number: u32, bytes: &[u8]) -> Option<()> {
    session.source(number, bytes).then_some(())?;
    session.stats().map(|_| ())
}

/// A probe's answer.
fn probe(session: &Session, number: u32) -> Option<pn::Event> {
    let object = Object::new(pn::HDR_LEN)?;
    session.run(pn::CLASS_VISIBLE, pn::JOB_PICTURE_PROBE, &number.to_le_bytes(), object.0)
}

/// A decode into an object of `room` pixel bytes: its event and the object.
fn decode(session: &Session, ask: &PictureDecode, room: usize) -> Option<(pn::Event, Object)> {
    let object = Object::new(pn::PIXELS_OFFSET + room)?;
    let event = session.run(pn::CLASS_VISIBLE, pn::JOB_PICTURE_DECODE, &ask.encode(), object.0)?;
    Some((event, object))
}

/// The digest of the `w` by `h` pixels a decode wrote.
fn digest(object: &Object, (w, h): (u32, u32)) -> Option<u64> {
    let mut pixels = alloc::vec![0u8; (w * h * 4) as usize];
    nexus_abi::vmo_read(object.0, pn::PIXELS_OFFSET, &mut pixels).ok()?;
    Some(fnv1a(&pixels))
}

fn decodes(session: &Session) -> Option<()> {
    source(session, PNG, proof::PNG)?;
    source(session, JPEG, proof::JPEG)?;
    let tile = (proof::JPEG_TILE.2, proof::JPEG_TILE.3);
    let asks = [
        (PNG, proof::PNG_SIZE, None, proof::PNG_SIZE, proof::PNG_DIGEST),
        (JPEG, proof::JPEG_SIZE, None, proof::JPEG_SIZE, proof::JPEG_DIGEST),
        (JPEG, proof::JPEG_SIZE, Some(proof::JPEG_TILE), tile, proof::JPEG_TILE_DIGEST),
    ];
    let mut ok = true;
    for (number, size, window, out, pinned) in asks {
        let headers = probe(session, number)?;
        let ask =
            PictureDecode { source: number, width: size.0, height: size.1, exact: true, window };
        let (event, object) = decode(session, &ask, (out.0 * out.1 * 4) as usize)?;
        let got = digest(&object, out)?;
        let this = (headers.status, headers.a, headers.b) == (pn::STATUS_OK, size.0, size.1)
            && (event.status, event.a, event.b) == (pn::STATUS_OK, out.0, out.1)
            && got == pinned;
        if !this {
            detail("source", u64::from(number));
            detail("probe status", u64::from(headers.status));
            detail("decode status", u64::from(event.status));
            detail("digest", got);
        }
        ok &= this;
    }
    ok.then_some(())
}

fn rejects(session: &Session) -> Option<()> {
    source(session, TEXT, b"These are the bytes of a text file, and of no picture at all.")?;
    source(session, CUT, &proof::PNG[..proof::PNG.len() / 2])?;
    let refused =
        |event: pn::Event, why: u32| (event.status, event.a) == (pn::STATUS_BAD_INPUT, why);
    let (w, h) = proof::PNG_SIZE;
    let room = (w * h * 4) as usize;
    let whole =
        |source: u32| PictureDecode { source, width: w, height: h, exact: true, window: None };
    // No picture; a picture cut short; a window beyond its edges; an object too small.
    let text = probe(session, TEXT)?;
    let (cut, _) = decode(session, &whole(CUT), room)?;
    let beyond = PictureDecode { window: Some((w, h, 4, 4)), ..whole(PNG) };
    let (outside, _) = decode(session, &beyond, room)?;
    // (An object is whole pages: only one that ends where the pixels begin has no room.)
    let (cramped, _) = decode(session, &whole(PNG), 0)?;
    // A source never given names no input.
    let (unknown, _) = decode(session, &whole(NEVER), room)?;
    // The worker that refused them all still decodes.
    let (after, object) = decode(session, &whole(PNG), room)?;
    let alive = after.status == pn::STATUS_OK && digest(&object, (w, h))? == proof::PNG_DIGEST;
    let verdicts = [
        ("no picture", refused(text, reason::NOT_A_PICTURE)),
        ("cut short", cut.status == pn::STATUS_BAD_INPUT),
        ("beyond the edges", refused(outside, reason::BAD_REQUEST)),
        ("too small an object", refused(cramped, reason::NO_ROOM)),
        ("unknown source", unknown.status == pn::STATUS_MALFORMED),
        ("alive after", alive),
    ];
    for (i, (_, ok)) in verdicts.iter().enumerate() {
        if !ok {
            detail("refusal not as named", i as u64);
        }
    }
    verdicts.iter().all(|(_, ok)| *ok).then_some(())
}
