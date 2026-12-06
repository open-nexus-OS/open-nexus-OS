// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the swap stage's kernel half (RFC-0100 §5, TASK-0333 6f-2, ADR-0088) — the boot's key
//! and the seal's counter, the export batch over a process's lazy regions, the page-in, and the
//! notices the pager hears on the pressure sink. The key is seeded ONCE per boot by the RNG
//! service (syscall 70); without it every export is refused: no entropy, no swap. An export seals
//! each record under a fresh counter with the page's identity as associated data
//! (`crate::lazy::seal`), so the pager and its disk hold ciphertext alone and a record opens only
//! as the page — and the export — it was sealed for. A thread that touches a swapped page parks
//! (`BlockReason::PageIn`); the first asks the pager (`OP_PAGE_IN`, one request per page), and the
//! pager's answer (syscall 73) wakes every thread parked on it. An object that dies or is purged
//! with swapped pages tells the pager its slots (`OP_SWAP_DROP`). Notices go out where the
//! pressure level does (`pressure_endpoint::dispatch`) and stay queued until the sink takes them:
//! a full sink loses no request.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional (TASK-0333 6f-2)
//! API_STABILITY: Internal (syscalls 70–73; the notices are `nexus-abi`'s `OP_PAGE_IN` and
//!   `OP_SWAP_DROP`, the export buffer `nexus-abi`'s `SwapExport` v1)
//! TEST_COVERAGE: the seal, the swap map, the buffer and the notices on the host (`crate::lazy`,
//!   `crate::pressure`); `KSELFTEST: swap ok (…)` on every lane and the board
//! INVARIANTS: one key per boot, never readable and never logged; a counter seals one export
//!   only; a parked thread's request stays queued until its page is back, gone or the pager is;
//!   the notices are a leaf; no lock is held across a cipher call (the key is read with none,
//!   a nonce is one atomic add, each call has its own buffer); a thread parks on a page in the
//!   two steps of a block (`park`)

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use super::address_space::{AddressSpace, AddressSpaceManager, AsHandle};
use super::page_table::PAGE_SIZE;
use super::squeeze::SCAN_PAGES;
use crate::lazy::page_index;
use crate::lazy::seal::{Sealer, KEY_LEN, MAX_SEALED, TAG_LEN};
use crate::lazy::swap::{self as wire, SwapEntry};
use crate::pressure;
use crate::sched::Scheduler;
use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;
use crate::task::{self, BlockReason, Pid};

/// An entry's bytes at most (the buffer an entry is built and a record opened in).
const ENTRY_MAX: usize = wire::entry_len(MAX_SEALED);

/// The boot's sealer — the swap key, kept inside the cipher — installed once and read with no
/// lock (null: none). A lock around it would be held across a cipher call (TASK-0330 P10: no
/// kernel lock makes one export or page-in run at a time, and nothing has to): the key does
/// not change while a task runs, a nonce is one atomic add ([`NONCE`]), and each call seals or
/// opens in a buffer of its own.
static KEY: AtomicPtr<Sealer> = AtomicPtr::new(core::ptr::null_mut());
/// The next export's nonce: never reused within the boot (the counter only grows, across the
/// boot proof's key and the real one).
static NONCE: AtomicU64 = AtomicU64::new(1);
/// Two installs look and write one at a time.
static KEY_WRITERS: RankedLock<()> = RankedLock::new(Class::Leaf, ());

/// The boot's sealer, if it has its key.
fn sealer() -> Option<&'static Sealer> {
    // SAFETY: null, or a sealer `install_key` leaked for the boot; only the boot proof takes
    // one back, before any task runs (`selftest_remove_key`).
    unsafe { KEY.load(Ordering::Acquire).as_ref() }
}

/// A buffer of [`ENTRY_MAX`] zeroes for one call, or `None`: the kernel heap has none now.
fn entry_buf() -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(ENTRY_MAX).ok()?;
    buf.resize(ENTRY_MAX, 0);
    Some(buf)
}

/// Why a key was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The boot has its key already.
    Held,
}

/// Install the boot's key (the RNG service's seed, syscall 70). Once per boot.
pub fn install_key(key: &[u8; KEY_LEN]) -> Result<(), KeyError> {
    if has_key() {
        return Err(KeyError::Held);
    }
    // The cipher's key schedule is made before the look that decides, outside the lock.
    let new = Box::new(Sealer::new(key));
    let _writers = KEY_WRITERS.lock();
    if has_key() {
        return Err(KeyError::Held);
    }
    KEY.store(Box::into_raw(new), Ordering::Release);
    Ok(())
}

/// Whether the boot has its key (swap is possible).
pub fn has_key() -> bool {
    !KEY.load(Ordering::Acquire).is_null()
}

/// The boot proof removes its own key when it is done: a key compiled into the image must never
/// seal a real record, and the RNG service's seed must find the place free. The boot proof
/// alone: it runs before any task does, so no export or page-in reads the key beside it.
pub fn selftest_remove_key() {
    let old = KEY.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: `install_key`'s box, taken out of the word above; nobody else holds it (the
        // boot proof runs alone).
        drop(unsafe { Box::from_raw(old) });
    }
}

/// Why an export was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// No key: swap is off.
    NoKey,
    /// The buffer cannot hold the header and the largest entry.
    Short,
    /// The pager's buffer refused a write.
    Fault,
    /// The kernel heap has no buffer for an entry now.
    NoMemory,
}

/// What one export batch did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exported {
    /// Entries written.
    pub records: u32,
    /// Bytes of the buffer used, the header included.
    pub bytes: usize,
    /// The address the next batch starts at (`0`: the walk reached the end).
    pub next: usize,
}

/// One export batch from `from_va` over the lazy regions of the space `handle` — `pid`'s —
/// whose object `allowed` names: every record that is not swapped is sealed under a fresh
/// counter and handed to `emit` as one entry at its offset in the pager's buffer of `buf_len`
/// bytes (the header is the caller's, written last). At most `EXPORT_BATCH` records and
/// `SCAN_PAGES` page words a batch. The space is held to find a record and copy it out
/// ([`look`]), never across the cipher or the write to the pager (TASK-0330 P10: a batch in
/// one hold was 2-4 ms on the counted lanes). A space that is gone, or another's, ends the
/// walk.
pub fn export(
    spaces: &AddressSpaceManager,
    (handle, pid): (AsHandle, Pid),
    from_va: usize,
    allowed: &[u32],
    buf_len: usize,
    emit: &mut dyn FnMut(usize, &[u8]) -> bool,
) -> Result<Exported, ExportError> {
    if buf_len < wire::EXPORT_MIN_BUF {
        return Err(ExportError::Short);
    }
    let sealer = sealer().ok_or(ExportError::NoKey)?;
    let mut buf = entry_buf().ok_or(ExportError::NoMemory)?;
    let mut done = Exported { records: 0, bytes: wire::EXPORT_HEADER, next: from_va };
    let mut scanned = 0usize;
    while (done.records as usize) < wire::EXPORT_BATCH
        && buf_len - done.bytes >= ENTRY_MAX
        && scanned < SCAN_PAGES
    {
        let found = match spaces.get(handle).ok().filter(|space| space.owned_by(pid)) {
            Some(space) => {
                let scan = (SCAN_PAGES - scanned).min(STEP_SCAN);
                look(&space, done.next, allowed, scan, &mut buf[wire::ENTRY_HEAD..])
            }
            None => Look { record: None, next: 0, scanned: 0 },
        };
        (done.next, scanned) = (found.next, scanned + found.scanned);
        let Some(record) = found.record else {
            if done.next == 0 {
                break;
            }
            continue;
        };
        // Nothing held from here: the page is exported under its counter, and what follows
        // needs the copied block alone — a page whose object died meanwhile, or was touched,
        // is refused at the commit by that counter. A failed seal or write leaves the page
        // exported; the next export supersedes it.
        let body = &mut buf[wire::ENTRY_HEAD..];
        let Ok(sealed) = sealer.seal(record.nonce, record.vmo, record.page, body, record.len)
        else {
            continue;
        };
        let token = wire::token(record.vmo, record.page);
        let Some(bytes) = wire::finish_entry(&mut buf[..], token, record.nonce, sealed) else {
            continue;
        };
        if !emit(done.bytes, &buf[..bytes]) {
            return Err(ExportError::Fault);
        }
        done.records += 1;
        done.bytes += bytes;
    }
    Ok(done)
}

/// A record one look exported: its block is in the caller's entry body.
struct Record {
    vmo: u32,
    page: u32,
    nonce: u64,
    len: usize,
}

/// What one hold of the space found.
struct Look {
    record: Option<Record>,
    /// Where the next look starts; 0: the walk reached the end.
    next: usize,
    scanned: usize,
}

/// Page words one hold scans at most.
const STEP_SCAN: usize = 64;

/// One hold's part of [`export`]: the first record at or after `from_va` in the regions
/// `allowed` names, within `scan` page words — its block copied into `body`, its page exported
/// under a fresh counter. The space is held, so every region read here names a live object.
/// The counter is taken before the look and consumed whatever follows — a page that had no
/// record to export too — so no two seals ever share a nonce.
fn look(
    space: &AddressSpace,
    from_va: usize,
    allowed: &[u32],
    scan: usize,
    body: &mut [u8],
) -> Look {
    let mut scanned = 0usize;
    let regions =
        space.va_space().regions().iter().filter(|r| {
            r.lazy && !r.unsettled && allowed.contains(&r.vmo) && r.va + r.len > from_va
        });
    for region in regions {
        let mut va = from_va.max(region.va);
        while va < region.va + region.len {
            if scanned == scan {
                return Look { record: None, next: va, scanned };
            }
            scanned += 1;
            let index = page_index(region.va, region.offset, va);
            va += PAGE_SIZE;
            let Ok(page) = u32::try_from(index) else { continue };
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            if let Some(len) = super::vmo::swap::export(region.vmo, index, nonce, body) {
                let record = Record { vmo: region.vmo, page, nonce, len };
                return Look { record: Some(record), next: va, scanned };
            }
        }
    }
    Look { record: None, next: 0, scanned }
}

/// Why a page-in did not bring the page back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageInError {
    /// The page is not swapped in that slot (any more): the answer is stale.
    Stale,
    /// The record did not open (a changed byte, another page's or export's record, a bad length).
    Forged,
    /// It opened but did not decode to one page.
    Damaged,
    /// No frame for the page now.
    Exhausted,
    /// No key (nothing can be swapped).
    NoKey,
    /// The pager's buffer could not be read.
    Fault,
}

/// The pager's answer for `token`: the `len` bytes `fill` reads are the sealed record it wrote
/// to `slot`. Opened under the page's own counter and identity, decoded into a fresh frame,
/// entered while the page is still swapped as it was looked at.
pub fn page_in(
    token: u64,
    slot: u32,
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> bool,
) -> Result<(), PageInError> {
    let (id, page) = wire::token_parts(token);
    let index = page as usize;
    let entry: SwapEntry = super::vmo::swap::entry(id, index)
        .filter(|e| e.slot == Some(slot))
        .ok_or(PageInError::Stale)?;
    if !(TAG_LEN..=MAX_SEALED).contains(&len) {
        return Err(PageInError::Forged);
    }
    let sealer = sealer().ok_or(PageInError::NoKey)?;
    let mut buf = entry_buf().ok_or(PageInError::Exhausted)?;
    if !fill(&mut buf[..len]) {
        return Err(PageInError::Fault);
    }
    let block =
        sealer.open(entry.ctr, id, page, &mut buf[..len]).map_err(|_| PageInError::Forged)?;
    super::vmo::swap::page_in(id, index, entry, &buf[..block]).map_err(|e| match e {
        super::vmo::swap::PageInError::Stale => PageInError::Stale,
        super::vmo::swap::PageInError::Damaged => PageInError::Damaged,
        super::vmo::swap::PageInError::Exhausted => PageInError::Exhausted,
    })
}

/// One page-in request: the page, the pager's slot, whether the sink has it.
struct Request {
    token: u64,
    slot: u32,
    sent: bool,
}

/// What waits for the pager: the requests (one per page), the slots to free, and the pages whose
/// parked threads are to be woken (their page went away with its object).
struct Notices {
    requests: Vec<Request>,
    drops: Vec<u32>,
    wake: Vec<u64>,
}

/// A leaf: nothing is sent or woken under it. What goes out is taken (or marked) first, outside
/// is sent, and what the sink refused goes back.
static NOTICES: RankedLock<Notices> = RankedLock::new(
    Class::Leaf,
    Notices { requests: Vec::new(), drops: Vec::new(), wake: Vec::new() },
);

/// Something waits for a delivery (0 or 1; a word, so its swap is one atomic instruction).
static PENDING: AtomicU32 = AtomicU32::new(0);
/// Threads parked on a swapped page since boot (`MmStats::parked_faults`).
static PARKED: AtomicU64 = AtomicU64::new(0);

/// Whether a thread that touched swapped page `token` (in the pager's `slot`) may park: the
/// pager is asked once per page. `false`: no pager holds the sink — the page cannot come back.
/// The request goes out with the asking hart's next delivery (`pressure_endpoint::dispatch`).
pub fn ask(token: u64, slot: u32) -> bool {
    if super::pressure_endpoint::binding().is_none() {
        return false;
    }
    let mut notices = NOTICES.lock();
    if !notices.requests.iter().any(|r| r.token == token) {
        notices.requests.push(Request { token, slot, sent: false });
        PENDING.store(1, Ordering::SeqCst);
    }
    drop(notices);
    PARKED.fetch_add(1, Ordering::Relaxed);
    true
}

/// What became of a thread that found its page swapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Park {
    /// It is blocked: the pager's answer wakes it, and it touches the page again.
    Parked,
    /// It runs on and touches the page again: the page moved on since it looked (it is back,
    /// or gone with its object), or its answer came while it was parking.
    Again,
    /// No pager holds the sink: the page cannot come back.
    NoPager,
}

/// Parks the running thread `pid` on swapped page `token` (in the pager's `slot`), in the two
/// steps of a block (ADR-0102) — no kernel lock makes ask-then-block one step (TASK-0330 P10).
/// Its saved frame is complete before this: blocked, another hart may take it.
///
/// Prepared first: from then on the pager's answer finds the thread (`wake_parked` reads a wait
/// that is only prepared) and its commit runs on. Then the ask, then the look that decides: an
/// answer before that look left the page not swapped as the thread saw it — it does not wait;
/// an answer after it finds the request and the thread. The request such a late ask may have
/// queued names a slot the pager no longer holds for the page, and the pager answers only what
/// it holds: the request is taken back, and who parked on it meanwhile looks again.
pub fn park(
    pid: Pid,
    token: u64,
    slot: u32,
    tasks: &mut task::TaskTable,
    scheduler: &mut Scheduler,
) -> Park {
    task::wake::prepare_block(pid, BlockReason::PageIn { token });
    if !ask(token, slot) {
        task::wake::abort_block(pid);
        return Park::NoPager;
    }
    let (id, page) = wire::token_parts(token);
    let swapped = super::vmo::swap::entry(id, page as usize).is_some_and(|e| e.slot == Some(slot));
    if !swapped {
        task::wake::abort_block(pid);
        NOTICES.lock().requests.retain(|r| !(r.token == token && r.slot == slot));
        wake_parked(tasks, scheduler, token);
        return Park::Again;
    }
    match task::wake::commit_block(pid, scheduler, crate::sched::class::off_space) {
        crate::sync::wait_word::Commit::Blocked => Park::Parked,
        crate::sync::wait_word::Commit::Woken => Park::Again,
    }
}

/// The request for `token` is answered (the page is back, stale, or failed).
pub fn answered(token: u64) {
    NOTICES.lock().requests.retain(|r| r.token != token);
}

/// Object `id` died or was purged with its swapped pages in `slots`: the pager frees them. A
/// thread parked on one of its pages is woken at the next delivery (it retries and finds its page
/// gone — it cannot have been parked on a page of an object no space maps).
pub fn dropped(id: u32, slots: &[u32]) {
    let mut notices = NOTICES.lock();
    let Notices { requests, drops, wake } = &mut *notices;
    let before = wake.len();
    requests.retain(|r| {
        let gone = wire::token_parts(r.token).0 == id;
        if gone {
            wake.push(r.token);
        }
        !gone
    });
    drops.extend_from_slice(slots);
    if !slots.is_empty() || wake.len() != before {
        PENDING.store(1, Ordering::SeqCst);
    }
}

/// The next request the sink has not heard, marked as sent before it goes out.
fn next_request() -> Option<(u64, u32)> {
    let mut notices = NOTICES.lock();
    let next = notices.requests.iter_mut().find(|r| !r.sent)?;
    next.sent = true;
    Some((next.token, next.slot))
}

/// The sink refused `token`: its request waits again (unless it was answered meanwhile).
fn refused(token: u64) {
    let mut notices = NOTICES.lock();
    if let Some(request) = notices.requests.iter_mut().find(|r| r.token == token) {
        request.sent = false;
    }
}

/// Up to one frame of dropped slots, taken out; how many.
fn next_drops(slots: &mut [u32; pressure::DROP_BATCH]) -> usize {
    let mut notices = NOTICES.lock();
    let n = notices.drops.len().min(slots.len());
    for (out, slot) in slots.iter_mut().zip(notices.drops.drain(..n)) {
        *out = slot;
    }
    n
}

/// Whether a notice waits for the sink.
pub fn pending() -> bool {
    PENDING.load(Ordering::SeqCst) != 0
}

/// Deliver what waits — called by `pressure_endpoint::dispatch` (one delivery at a time, no
/// lock held). The unsent requests and the drops go to the sink frame by frame until it is full
/// (the rest stays queued); the threads whose page went away are woken. With no sink nothing can
/// come back: every request is dropped and its threads woken (they retry, find no pager and
/// fail).
pub fn deliver(
    router: &crate::ipc::Router,
    tasks: &mut task::TaskTable,
    scheduler: &mut Scheduler,
) {
    if PENDING.swap(0, Ordering::SeqCst) == 0 {
        return;
    }
    let endpoint = super::pressure_endpoint::binding();
    let woken: Vec<u64> = {
        let mut notices = NOTICES.lock();
        let Notices { requests, drops, wake } = &mut *notices;
        let mut woken = core::mem::take(wake);
        if endpoint.is_none() {
            woken.extend(requests.drain(..).map(|r| r.token));
            drops.clear();
        }
        woken
    };
    if let Some(endpoint) = endpoint {
        while let Some((token, slot)) = next_request() {
            let frame = pressure::encode_page_in(token, slot);
            if !super::pressure_endpoint::send_frame(router, tasks, scheduler, endpoint, &frame) {
                refused(token);
                break;
            }
        }
        let mut slots = [0u32; pressure::DROP_BATCH];
        loop {
            let n = next_drops(&mut slots);
            if n == 0 {
                break;
            }
            let mut frame = [0u8; pressure::DROP_MAX_LEN];
            let len = pressure::encode_drops(&slots[..n], &mut frame);
            let frame = &frame[..len];
            if !super::pressure_endpoint::send_frame(router, tasks, scheduler, endpoint, frame) {
                NOTICES.lock().drops.extend_from_slice(&slots[..n]);
                break;
            }
        }
        let notices = NOTICES.lock();
        if notices.requests.iter().any(|r| !r.sent) || !notices.drops.is_empty() {
            PENDING.store(1, Ordering::SeqCst);
        }
    }
    for token in woken {
        wake_parked(tasks, scheduler, token);
    }
}

/// The threads parked on swapped page `token` — blocked, or between the two steps of that
/// block ([`park`]): a wake of the latter is kept for its commit.
pub fn parked_on(tasks: &task::TaskTable, token: u64) -> Vec<Pid> {
    tasks
        .all()
        .filter(|(_, t)| t.wait_reason() == Some(BlockReason::PageIn { token }))
        .map(|(pid, _)| pid)
        .collect()
}

/// Wake every thread parked on `token` (its page is back, or went away): each re-executes the
/// instruction or the syscall that touched it. Answers how many.
pub fn wake_parked(tasks: &mut task::TaskTable, scheduler: &mut Scheduler, token: u64) -> usize {
    let parked = parked_on(tasks, token);
    for &pid in &parked {
        let _ = tasks.wake(pid, scheduler);
    }
    parked.len()
}

/// Threads parked on a swapped page since boot.
pub fn parked() -> u64 {
    PARKED.load(Ordering::Relaxed)
}
