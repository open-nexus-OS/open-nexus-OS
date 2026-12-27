// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What settingsd holds between two requests — the keys, the known networks, the watchers
//!   and the persister — and the two things every change does: tell who watches, owe the disk.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: its parts on the host (`registry`, `nets`, `watch`, `persist`); QEMU
//!   `SELFTEST: settings watch ok`

use alloc::format;
use alloc::string::String;

use crate::gate::{self, Refusal};
use crate::nets::Networks;
use crate::persist::{Blob, Persister};
use crate::registry::SettingsRegistry;
use crate::watch::{Delivery, WatchTable};
use crate::world_os::OsWorld;
use crate::{policy_os, store_os};

pub(crate) struct Desk {
    pub(crate) registry: SettingsRegistry,
    pub(crate) networks: Networks,
    /// The disk said which networks are known. Until it has, none is changed: a blob written then
    /// would forget the ones nobody read.
    networks_read: bool,
    pub(crate) watchers: WatchTable,
    pub(crate) persister: Persister,
}

impl Desk {
    /// Reads both blobs. A statefsd that cannot be reached leaves the code's defaults: never a boot
    /// failure.
    pub(crate) fn open() -> Self {
        let mut desk = Self {
            registry: SettingsRegistry::new(),
            networks: Networks::new(),
            networks_read: false,
            watchers: WatchTable::new(),
            persister: Persister::new(),
        };
        let prefs = store_os::load(Blob::Prefs).ok().flatten();
        let prefs = prefs.and_then(|bytes| String::from_utf8(bytes).ok());
        let loaded = prefs.map_or(0, |blob| desk.registry.load_prefs_blob(&blob));
        let _ = nexus_abi::debug_println(&format!("settingsd: load prefs (n={loaded})"));
        desk.read_networks();
        desk
    }

    /// Whether the known networks are read; reads them if they are not. Not while a PUT is owed an
    /// answer: this read takes the inbox for itself.
    pub(crate) fn read_networks(&mut self) -> bool {
        if self.networks_read || self.persister.in_flight() {
            return self.networks_read;
        }
        let Ok(blob) = store_os::load(Blob::Networks) else {
            let _ = nexus_abi::debug_println("settingsd: load networks FAIL (store)");
            return false;
        };
        self.networks_read = true;
        match blob.as_deref().map(Networks::from_blob) {
            None => {}
            Some(Some(networks)) => self.networks = networks,
            // It is no list: the networks are saved again, one by one.
            Some(None) => {
                let _ = nexus_abi::debug_println("settingsd: load networks FAIL (unreadable)");
            }
        }
        // An item a power cut left behind is deleted once the disk has the list again.
        if self.networks.owes_deletions() {
            self.persister.mark_dirty(Blob::Networks);
        }
        let known = self.networks.len();
        let _ = nexus_abi::debug_println(&format!("settingsd: load networks (n={known})"));
        true
    }

    /// Tells who watches `key` its value. A watcher that missed an event before is healed with its
    /// full matching state instead of only this key (RFC-0083).
    pub(crate) fn tell(&mut self, key: &str) {
        let Some(value) = self.registry.get(key) else { return };
        let current = current_values(&self.registry);
        self.watchers.notify(key, value, &current, send_event);
        self.watchers.release(close_channel);
    }

    /// A subscriber's push channel: kept, and given its full matching state at once (the
    /// subscriber's boot restore). False = the table is full, the channel is still the caller's.
    pub(crate) fn watch(&mut self, chan: u32, prefix: &str) -> bool {
        if !self.watchers.register(chan, prefix) {
            return false;
        }
        let current = current_values(&self.registry);
        let (matching, delivered) = self.watchers.sync(chan, &current, send_event);
        self.watchers.release(close_channel);
        let line = format!("settingsd: watch registered (sync {delivered}/{matching})");
        let _ = nexus_abi::debug_println(&line);
        true
    }

    /// Whether policyd allows `sender` the capability `cap`; no capability asks nobody.
    pub(crate) fn may(&mut self, cap: Option<&str>, sender: u64) -> Result<(), Refusal> {
        let mut answer = None;
        let allowed = gate::may_set(cap, sender, |who, cap| policy_os::ask(who, cap, &mut answer));
        self.settle(answer);
        allowed
    }

    /// A PUT's answer that another exchange found on the inbox they share.
    pub(crate) fn settle(&mut self, answer: Option<bool>) {
        if let Some(ok) = answer {
            self.on_put_answer(ok);
        }
    }

    /// statefsd answered the PUT in flight, or died with it.
    pub(crate) fn on_put_answer(&mut self, ok: bool) {
        let blob = self.persister.on_reply(ok, nexus_abi::nsec().unwrap_or(0));
        if ok {
            let _ = nexus_abi::debug_println("settingsd: persist ok");
        } else if self.persister.failures() <= 4 {
            let _ = nexus_abi::debug_println("settingsd: persist fail (statefsd status)");
        }
        // No PUT is in flight now: the vault's answers are the only ones to come.
        if ok && blob == Some(Blob::Networks) && self.networks.saved(&mut OsWorld::default()) {
            self.persister.mark_dirty(Blob::Networks);
        }
    }
}

/// Every key and its value, for a watcher's burst or heal.
fn current_values(registry: &SettingsRegistry) -> alloc::vec::Vec<(&'static str, &str)> {
    SettingsRegistry::keys().filter_map(|k| registry.get(k).map(|v| (k, v))).collect()
}

/// The one NONBLOCK event send. A failure flags the watcher for the heal and is said, bounded,
/// with its errno: an undelivered event was invisible before.
fn send_event(chan: u32, ev: &[u8]) -> Delivery {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static LOGGED: AtomicUsize = AtomicUsize::new(0);
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, ev.len() as u32);
    match nexus_abi::ipc_send_v1(chan, &hdr, ev, nexus_abi::IPC_SYS_NONBLOCK, 0) {
        Ok(_) => Delivery::Sent,
        // The holder died (RFC-0112: a restarted compositor's old watch): the watcher goes.
        Err(nexus_abi::IpcError::NoSuchEndpoint | nexus_abi::IpcError::PeerClosed) => {
            Delivery::Gone
        }
        Err(e) => {
            if LOGGED.fetch_add(1, Ordering::Relaxed) < 6 {
                let line = format!("settingsd: event send FAIL chan={chan} err={e:?}");
                let _ = nexus_abi::debug_println(&line);
            }
            Delivery::Missed
        }
    }
}

/// A subscriber that went: its push channel's capability goes back.
fn close_channel(chan: u32) {
    let _ = nexus_abi::cap_close(chan);
}
