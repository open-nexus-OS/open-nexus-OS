// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! [`Call`] on the OS: the request goes out on the service's send slot, the answer comes back on
//! the caller's reply inbox. No clock — the answer or the peer's death ends the exchange.

use nexus_ipc::exchange;
use nexus_service_topology::SlotPair;

use crate::Call;

/// The caller's reply inbox.
#[derive(Clone, Copy)]
pub struct Ipc {
    reply: SlotPair,
}

impl Ipc {
    pub const fn new(reply: SlotPair) -> Self {
        Self { reply }
    }
}

impl Call for Ipc {
    fn call(
        &self,
        to: u32,
        req: &[u8],
        out: &mut [u8],
        is_answer: &dyn Fn(&[u8]) -> bool,
    ) -> Option<usize> {
        exchange::call_matching(to, self.reply, req, out, |f| is_answer(f).then_some(f.len())).ok()
    }
}
