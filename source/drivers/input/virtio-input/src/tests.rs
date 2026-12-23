// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host tests of the virtio-input driver against a mocked register window.
//! OWNERS: @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::*;
use core::cell::{Cell, RefCell};

struct MockBus {
    magic: u32,
    version: u32,
    device_id: u32,
    select: Cell<u32>,
    subsel: Cell<u32>,
    rel_bits: Option<[u8; 1]>,
    abs_bits: Option<[u8; 1]>,
    abs_x: [u8; ABS_INFO_LEN],
    abs_y: [u8; ABS_INFO_LEN],
    writes: RefCell<Vec<(usize, u32)>>,
}

impl MockBus {
    fn keyboard() -> Self {
        Self {
            magic: VIRTIO_MMIO_MAGIC,
            version: VIRTIO_MMIO_VERSION_MODERN,
            device_id: VIRTIO_DEVICE_ID_INPUT,
            select: Cell::new(0),
            subsel: Cell::new(0),
            rel_bits: Some([0]),
            abs_bits: Some([0]),
            abs_x: [0; ABS_INFO_LEN],
            abs_y: [0; ABS_INFO_LEN],
            writes: RefCell::new(Vec::new()),
        }
    }

    fn keyboard_without_optional_configs() -> Self {
        Self { rel_bits: None, abs_bits: None, ..Self::keyboard() }
    }

    fn absolute_pointer(max_x: i32, max_y: i32) -> Self {
        let mut abs_x = [0u8; ABS_INFO_LEN];
        let mut abs_y = [0u8; ABS_INFO_LEN];
        abs_x[4..8].copy_from_slice(&max_x.to_le_bytes());
        abs_y[4..8].copy_from_slice(&max_y.to_le_bytes());
        Self { abs_bits: Some([0b11]), abs_x, abs_y, ..Self::keyboard() }
    }

    fn keyboard_without_optional_configs_but_with_absolute_axes(max_x: i32, max_y: i32) -> Self {
        let mut bus = Self::absolute_pointer(max_x, max_y);
        bus.abs_bits = None;
        bus
    }
}

impl Bus for MockBus {
    fn read(&self, addr: usize) -> u32 {
        match addr {
            REG_MAGIC => self.magic,
            REG_VERSION => self.version,
            REG_DEVICE_ID => self.device_id,
            REG_STATUS => {
                let writes = self.writes.borrow();
                writes
                    .iter()
                    .rev()
                    .find_map(|(offset, value)| (*offset == REG_STATUS).then_some(*value))
                    .unwrap_or(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK)
            }
            REG_CONFIG_SIZE => match (self.select.get(), self.subsel.get()) {
                (CONFIG_SELECT_EV_BITS, x) if x == EVENT_TYPE_REL as u32 => {
                    self.rel_bits.map_or(0, |bits| bits.len() as u32)
                }
                (CONFIG_SELECT_EV_BITS, x) if x == EVENT_TYPE_ABS as u32 => {
                    self.abs_bits.map_or(0, |bits| bits.len() as u32)
                }
                (CONFIG_SELECT_ABS_INFO, 0) => ABS_INFO_LEN as u32,
                (CONFIG_SELECT_ABS_INFO, 1) => ABS_INFO_LEN as u32,
                _ => 0,
            },
            offset if (REG_CONFIG_DATA..REG_CONFIG_DATA + ABS_INFO_LEN).contains(&offset) => {
                let bytes = match (self.select.get(), self.subsel.get()) {
                    (CONFIG_SELECT_EV_BITS, x) if x == EVENT_TYPE_REL as u32 => {
                        self.rel_bits.as_ref().map_or(&[][..], |bits| &bits[..])
                    }
                    (CONFIG_SELECT_EV_BITS, x) if x == EVENT_TYPE_ABS as u32 => {
                        self.abs_bits.as_ref().map_or(&[][..], |bits| &bits[..])
                    }
                    (CONFIG_SELECT_ABS_INFO, 0) => &self.abs_x[..],
                    (CONFIG_SELECT_ABS_INFO, 1) => &self.abs_y[..],
                    _ => &[],
                };
                let base = offset - REG_CONFIG_DATA;
                let mut word = [0u8; 4];
                for (idx, slot) in word.iter_mut().enumerate() {
                    *slot = bytes.get(base + idx).copied().unwrap_or(0);
                }
                u32::from_le_bytes(word)
            }
            _ => 0,
        }
    }

    fn write(&self, addr: usize, value: u32) {
        if addr == REG_CONFIG_SELECT {
            self.select.set(value);
        } else if addr == REG_CONFIG_SUBSEL {
            self.subsel.set(value);
        }
        self.writes.borrow_mut().push((addr, value));
    }
}

/// RFC-0134: the reset writes status 0 and nothing else; the queue's addresses are the
/// claimed device's, so no start reaches them on a device that did not finish its reset.
#[test]
fn test_start_names_nothing_before_the_reset_completed() {
    struct Stuck(MockBus);
    impl Bus for Stuck {
        fn read(&self, addr: usize) -> u32 {
            if addr == REG_STATUS {
                return STATUS_ACKNOWLEDGE | STATUS_DRIVER;
            }
            self.0.read(addr)
        }
        fn write(&self, addr: usize, value: u32) {
            self.0.write(addr, value);
        }
    }
    let dev = VirtioInputMmio::new(Stuck(MockBus::keyboard()));
    assert_eq!(dev.reset(), Err(VirtioInputError::ResetIncomplete));
    assert_eq!(*dev.bus.0.writes.borrow(), [(REG_STATUS, 0)]);

    let dev = VirtioInputMmio::new(MockBus::keyboard());
    assert!(dev.reset().is_ok());
    assert_eq!(*dev.bus.writes.borrow(), [(REG_STATUS, 0)]);
}

#[test]
fn probe_rejects_bad_magic() {
    let mut bus = MockBus::keyboard();
    bus.magic = 0;
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.probe(), Err(VirtioInputError::BadMagic));
}

#[test]
fn probe_rejects_non_input_device_id() {
    let mut bus = MockBus::keyboard();
    bus.device_id = 99;
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.probe(), Err(VirtioInputError::NotInputDevice));
}

#[test]
fn probe_rejects_legacy_version() {
    let mut bus = MockBus::keyboard();
    bus.version = 1;
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.probe(), Err(VirtioInputError::UnsupportedVersion));
}

#[test]
fn test_reject_queue_capacity_when_missing_or_too_small() {
    assert_eq!(
        validate_queue_capacity(0, DEFAULT_QUEUE_ENTRIES),
        Err(VirtioInputError::QueueUnavailable)
    );
    assert_eq!(
        validate_queue_capacity((DEFAULT_QUEUE_ENTRIES - 1) as u32, DEFAULT_QUEUE_ENTRIES),
        Err(VirtioInputError::QueueTooSmall)
    );
    assert_eq!(
        validate_queue_capacity(DEFAULT_QUEUE_ENTRIES as u32, DEFAULT_QUEUE_ENTRIES),
        Ok(())
    );
}

#[test]
fn detect_role_prefers_absolute_pointer_when_axes_are_present() {
    let bus = MockBus::absolute_pointer(1279, 799);
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.detect_role(), Ok(DeviceRole::AbsolutePointer));
    assert_eq!(dev.read_absolute_axis_info(0), Ok(AbsoluteAxisInfo::new(0, 1279)));
    assert_eq!(dev.read_absolute_axis_info(1), Ok(AbsoluteAxisInfo::new(0, 799)));
}

#[test]
fn detect_role_defaults_keyboard_when_optional_event_bitmaps_are_absent() {
    let bus = MockBus::keyboard_without_optional_configs();
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.detect_role(), Ok(DeviceRole::Keyboard));
}

#[test]
fn absolute_axis_info_remains_readable_when_optional_bitmaps_are_absent() {
    let bus = MockBus::keyboard_without_optional_configs_but_with_absolute_axes(32767, 32767);
    let dev = VirtioInputMmio::new(bus);
    assert_eq!(dev.detect_role(), Ok(DeviceRole::Keyboard));
    assert_eq!(dev.read_absolute_axis_info(0), Ok(AbsoluteAxisInfo::new(0, 32767)));
    assert_eq!(dev.read_absolute_axis_info(1), Ok(AbsoluteAxisInfo::new(0, 32767)));
}

#[test]
fn raw_input_event_decodes_little_endian_layout() {
    let event = RawInputEvent::from_le_bytes([0x03, 0x00, 0x01, 0x00, 0x40, 0x01, 0x00, 0x00]);
    assert_eq!(event.kind(), InputEventKind::Absolute);
    assert_eq!(event.code(), 1);
    assert_eq!(event.value(), 320);
}
