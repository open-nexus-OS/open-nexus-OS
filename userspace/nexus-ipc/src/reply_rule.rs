// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Which reply inbox a thread's exchange is answered on (TASK-0366 P1, RFC-0124) — the
//!   decision alone, with no kernel call in it, so the host proves it. `exchange::reply_of`
//!   feeds it the calling thread's facts and the mint.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (`test_reject_two_threads_share_a_reply_inbox`,
//!   `test_reject_a_thread_that_may_not_mint`); on the device `SELFTEST: thread reply inbox ok`.
//!
//! INVARIANTS:
//!   - The declared inbox answers the process's first thread and no other.
//!   - A thread that is not the first is answered on a channel of its own or not at all: a
//!     refused mint refuses the exchange, it never falls back to the declared inbox.
//!   - A thread mints at most once: a channel it holds is the one it uses.

/// A reply channel's two capability slots: `(send, recv)`.
pub(crate) type Pair = (u32, u32);

/// The exchange is refused: the thread has no inbox of its own and its process may mint none.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoInbox;

/// The inbox of the calling thread's exchange, and whether it was minted by this call (the
/// caller then keeps it in the thread's control block). `mint` runs only for a thread that is
/// not the first and holds no channel yet.
pub(crate) fn inbox_of(
    first: bool,
    declared: Pair,
    own: Option<Pair>,
    mint: impl FnOnce() -> Option<Pair>,
) -> Result<(Pair, bool), NoInbox> {
    if first {
        return Ok((declared, false));
    }
    if let Some(own) = own {
        return Ok((own, false));
    }
    mint().map(|minted| (minted, true)).ok_or(NoInbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECLARED: Pair = (5, 6);
    const OWN: Pair = (40, 41);

    fn never() -> Option<Pair> {
        panic!("this thread must not mint")
    }

    #[test]
    fn the_first_thread_is_answered_on_the_declared_inbox_and_mints_nothing() {
        assert_eq!(inbox_of(true, DECLARED, None, never), Ok((DECLARED, false)));
    }

    /// A second thread never waits on the inbox the first one reads: it is answered on a
    /// channel of its own — minted once, then kept.
    #[test]
    fn test_reject_two_threads_share_a_reply_inbox() {
        let (minted, fresh) =
            inbox_of(false, DECLARED, None, || Some(OWN)).unwrap_or((DECLARED, false));
        assert_ne!(minted, DECLARED);
        assert!(fresh, "the caller must keep what was minted");
        assert_eq!(inbox_of(false, DECLARED, Some(OWN), never), Ok((OWN, false)));
        // The split form names its inbox: the declared one is not what this thread resolves
        // to, which is how `send_call` refuses it.
        assert_ne!(inbox_of(false, DECLARED, Some(OWN), never).map(|(pair, _)| pair), Ok(DECLARED));
    }

    /// A process init allows no mint: its second thread's exchange is refused — not answered
    /// on the shared inbox.
    #[test]
    fn test_reject_a_thread_that_may_not_mint() {
        assert_eq!(inbox_of(false, DECLARED, None, || None), Err(NoInbox));
    }
}
