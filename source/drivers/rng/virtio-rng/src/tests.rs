// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host tests of the virtio-rng driver against a mocked register window.
//! OWNERS: @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::*;
use nexus_hal::Bus;

/// Mock bus for testing that simulates a valid virtio-rng device.
struct MockRngBus {
    magic: u32,
    device_id: u32,
    status: u32,
}

impl MockRngBus {
    fn valid() -> Self {
        Self { magic: VIRTIO_MAGIC, device_id: VIRTIO_DEVICE_ID_RNG, status: 0xAB }
    }

    fn invalid_magic() -> Self {
        Self { magic: 0xDEADBEEF, device_id: VIRTIO_DEVICE_ID_RNG, status: 0 }
    }

    fn wrong_device() -> Self {
        Self {
            magic: VIRTIO_MAGIC,
            device_id: 0x01, // block device, not RNG
            status: 0,
        }
    }
}

impl Bus for MockRngBus {
    fn read(&self, addr: usize) -> u32 {
        match addr {
            regs::MAGIC_VALUE => self.magic,
            regs::DEVICE_ID => self.device_id,
            regs::STATUS => self.status,
            _ => 0,
        }
    }

    fn write(&self, _addr: usize, _value: u32) {}
}

#[test]
fn test_probe_valid_device() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    assert!(rng.probe().is_ok());
}

#[test]
fn test_probe_invalid_magic() {
    let mut rng = VirtioRng::new(MockRngBus::invalid_magic());
    assert_eq!(rng.probe(), Err(RngError::InvalidDevice));
}

#[test]
fn test_probe_wrong_device_type() {
    let mut rng = VirtioRng::new(MockRngBus::wrong_device());
    assert_eq!(rng.probe(), Err(RngError::InvalidDevice));
}

#[test]
fn test_reject_entropy_request_oversized() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    rng.probe().unwrap();

    // Request more than MAX_ENTROPY_BYTES should fail
    let result = rng.read_entropy(MAX_ENTROPY_BYTES + 1);
    assert_eq!(result, Err(RngError::Oversized));
}

#[test]
fn test_reject_zero_length_request() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    rng.probe().unwrap();

    let result = rng.read_entropy(0);
    assert_eq!(result, Err(RngError::ZeroLength));
}

#[test]
fn test_read_entropy_not_initialized() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    // Don't call probe()

    let result = rng.read_entropy(32);
    assert_eq!(result, Err(RngError::NotReady));
}

#[test]
fn test_read_entropy_valid() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    rng.probe().unwrap();

    let result = rng.read_entropy(32);
    assert!(result.is_ok());
    assert_eq!(result.unwrap().len(), 32);
}

#[test]
fn test_read_entropy_max_size() {
    let mut rng = VirtioRng::new(MockRngBus::valid());
    rng.probe().unwrap();

    let result = rng.read_entropy(MAX_ENTROPY_BYTES);
    assert!(result.is_ok());
    assert_eq!(result.unwrap().len(), MAX_ENTROPY_BYTES);
}
