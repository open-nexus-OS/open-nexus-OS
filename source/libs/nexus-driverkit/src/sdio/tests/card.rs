// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A made-up SDIO function: bytes at addresses, a queue behind every fixed address, a
//! clock that moves when it is waited for, and a log of what reached it.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::SharedMem;

use crate::sdio::host::{At, Card, Fail};
use crate::sdio::model::ModelCard;
use crate::sdio::ops::Status;
use crate::shared_ring::HostMem;

/// One access that reached the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Byte(u32),
    Read(u32),
    Write(u32),
    ReadData(u32, u32),
    WriteData(u32, u32),
}

#[derive(Default)]
pub struct TestCard {
    pub did: Vec<Did>,
    pub ns: u64,
    pub line: bool,
    pub irq_on: bool,
    /// The access that fails, once, and how.
    pub fail_at: Option<(u32, Status)>,
    regs: BTreeMap<u32, u8>,
    queue: VecDeque<u8>,
    /// Reads of the address left until its bit 0 comes up.
    ready: Option<(u32, u32)>,
    mem: Option<Arc<HostMem>>,
}

impl TestCard {
    pub fn set32(&mut self, addr: u32, value: u32) {
        self.store(addr, &value.to_le_bytes());
    }

    pub fn get32(&self, addr: u32) -> u32 {
        self.load(addr, 4)
    }

    /// Bit 0 of `addr` comes up after `reads` more reads.
    pub fn ready_after(&mut self, addr: u32, reads: u32) {
        self.ready = Some((addr, reads));
    }

    fn store(&mut self, addr: u32, bytes: &[u8]) {
        for (i, byte) in bytes.iter().enumerate() {
            self.regs.insert(addr + i as u32, *byte);
        }
    }

    fn load(&self, addr: u32, len: u32) -> u32 {
        let byte = |i: u32| u32::from(self.regs.get(&(addr + i)).copied().unwrap_or(0));
        (0..len).fold(0, |v, i| v | byte(i) << (8 * i))
    }

    fn touch(&mut self, at: At, did: Did) -> Result<(), Fail> {
        assert_eq!(at.func, 1, "another function was touched");
        self.did.push(did);
        self.ns += 10_000;
        match self.fail_at {
            Some((addr, status)) if addr == at.addr => {
                self.fail_at = None;
                Err(Fail { status, aux: 0 })
            }
            _ => Ok(()),
        }
    }

    fn mem(&self) -> Arc<HostMem> {
        self.mem.clone().expect("attached")
    }
}

impl Card for TestCard {
    fn byte(&mut self, at: At, write: Option<u8>, _back: bool) -> Result<u8, Fail> {
        self.touch(at, Did::Byte(at.addr))?;
        if let Some(value) = write {
            self.store(at.addr, &[value]);
        }
        Ok(self.load(at.addr, 1) as u8)
    }

    fn read(&mut self, at: At, len: u32) -> Result<u32, Fail> {
        self.touch(at, Did::Read(at.addr))?;
        match &mut self.ready {
            Some((addr, 0)) if *addr == at.addr => return Ok(1),
            Some((addr, left)) if *addr == at.addr => *left -= 1,
            _ => {}
        }
        Ok(self.load(at.addr, len))
    }

    fn write(&mut self, at: At, len: u32, value: u32) -> Result<(), Fail> {
        self.touch(at, Did::Write(at.addr))?;
        self.store(at.addr, &value.to_le_bytes()[..len as usize]);
        Ok(())
    }

    fn read_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.touch(at, Did::ReadData(at.addr, len))?;
        let bytes: Vec<u8> = (0..len)
            .map(|i| {
                if at.fixed {
                    self.queue.pop_front().unwrap_or(0)
                } else {
                    self.load(at.addr + i, 1) as u8
                }
            })
            .collect();
        self.mem().write(offset, &bytes);
        Ok(())
    }

    fn write_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.touch(at, Did::WriteData(at.addr, len))?;
        let mut bytes = vec![0u8; len as usize];
        self.mem().read(offset, &mut bytes);
        if at.fixed {
            self.queue.extend(&bytes);
        } else {
            self.store(at.addr, &bytes);
        }
        Ok(())
    }

    fn card_irq(&mut self, on: bool) {
        self.irq_on = on;
    }

    fn now(&self) -> u64 {
        self.ns
    }

    fn pause_us(&mut self, us: u32) {
        assert!(us <= crate::sdio::host::SPIN_US, "a wait in place beyond its bound");
        self.ns += u64::from(us) * 1000;
    }
}

impl ModelCard for TestCard {
    fn attach(&mut self, mem: Arc<HostMem>) {
        self.mem = Some(mem);
    }

    fn advance_to(&mut self, ns: u64) {
        self.ns = self.ns.max(ns);
    }

    fn irq_line(&mut self) -> bool {
        self.line && self.irq_on
    }
}
