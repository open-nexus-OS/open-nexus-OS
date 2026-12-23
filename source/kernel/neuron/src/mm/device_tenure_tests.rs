// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host proof of the device tenure rule (ADR-0109, RFC-0134, TASK-0377): the reject
//! matrix of the claim and the naming, and a model of the kernel around the rule — objects, a
//! pool, processes, a claim taken in the kernel's own steps — that also keeps what each device's
//! hardware may still address, and checks at every free that no device can reach the memory.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional

use super::*;

const NET: DeviceId = 3;
const GPU: DeviceId = 7;
const DISPLAY: DeviceId = 64;
const DRIVER: u32 = 40;
const NEXT: u32 = 41;
const STRANGER: u32 = 99;

/// An object of the model: `Some(waiting)` once it was parked.
struct Object {
    bytes: usize,
    named: DeviceMask,
    parked: Option<DeviceMask>,
}

/// The kernel around the rule: the object table, the pool, the live table, and the word of
/// unclaimed devices as `destroy` reads it. `reachable` is the truth the kernel cannot see: a
/// device addresses an object from its naming until its reset (the claim that follows one), or
/// until a living steward let go of the object (its close is its statement).
#[derive(Default)]
struct World {
    tenures: Tenures,
    unclaimed: DeviceMask,
    objects: Vec<Option<Object>>,
    pool: usize,
    reachable: Vec<(DeviceId, usize)>,
}

impl World {
    fn new() -> Self {
        let mut world = Self::default();
        world.unclaimed = world.tenures.unclaimed();
        world
    }

    fn object(&mut self, bytes: usize) -> usize {
        self.objects.push(Some(Object { bytes, named: DeviceMask::NONE, parked: None }));
        self.objects.len() - 1
    }

    fn name(&mut self, id: usize, dev: DeviceId, process: u32) -> Result<(), NotSteward> {
        self.tenures.may_name(dev, process)?;
        let object = self.objects[id].as_mut().expect("live object");
        assert!(object.parked.is_none(), "a parked object is named by nobody");
        object.named = object.named.with(dev);
        self.reachable.push((dev, id));
        Ok(())
    }

    fn free(&mut self, id: usize) -> usize {
        let object = self.objects[id].take().expect("live object");
        let reached: Vec<_> = self.reachable.iter().filter(|&&(_, object)| object == id).collect();
        assert!(
            reached.is_empty(),
            "memory a device may still write went to the pool: {reached:?}"
        );
        self.pool += object.bytes;
        object.bytes
    }

    /// The last capability and the last mapping are gone.
    fn destroy(&mut self, id: usize) {
        let ownerless = self.tenures.unclaimed();
        self.reachable.retain(|&(dev, object)| object != id || ownerless.contains(dev));
        let object = self.objects[id].as_mut().expect("live object");
        match dispose(object.named, self.unclaimed) {
            Disposal::Free => drop(self.free(id)),
            Disposal::Park(waiting) => object.parked = Some(waiting),
        }
    }

    /// The claim's first step: the tenure begins, the device leaves the unclaimed word.
    fn claim_begin(&mut self, dev: DeviceId, process: u32) -> Result<(), ClaimRefusal> {
        self.tenures.claim(dev, process)?;
        self.reachable.retain(|&(device, _)| device != dev);
        self.unclaimed = self.tenures.unclaimed();
        Ok(())
    }

    /// One step of the claim's walk: the slot `id` alone. Returns the bytes freed.
    fn claim_step(&mut self, dev: DeviceId, id: usize) -> usize {
        let Some(waiting) = self.objects[id].as_ref().and_then(|o| o.parked) else { return 0 };
        match after_claim(waiting, dev) {
            Disposal::Free => self.free(id),
            Disposal::Park(rest) => {
                self.objects[id].as_mut().expect("parked object").parked = Some(rest);
                0
            }
        }
    }

    fn claim(&mut self, dev: DeviceId, process: u32) -> Result<usize, ClaimRefusal> {
        self.claim_begin(dev, process)?;
        Ok((0..self.objects.len()).map(|id| self.claim_step(dev, id)).sum())
    }

    fn exit(&mut self, process: u32) -> DeviceMask {
        let left = self.tenures.steward_gone(process);
        self.unclaimed = self.tenures.unclaimed();
        left
    }

    fn parked_bytes(&self) -> usize {
        self.objects.iter().flatten().filter(|o| o.parked.is_some()).map(|o| o.bytes).sum()
    }
}

#[test]
fn a_device_is_born_unclaimed() {
    let tenures = Tenures::new();
    for dev in 1..=MAX_DEVICES as DeviceId {
        assert!(tenures.unclaimed().contains(dev), "device {dev}");
    }
}

#[test]
fn test_reject_naming_for_an_unclaimed_device() {
    let mut world = World::new();
    let ring = world.object(4096);
    assert_eq!(world.name(ring, NET, DRIVER), Err(NotSteward));
    // Neither does the driver of one device speak for another.
    world.claim(GPU, DRIVER).unwrap();
    assert_eq!(world.name(ring, NET, DRIVER), Err(NotSteward));
}

#[test]
fn test_reject_naming_by_a_process_that_is_not_the_steward() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let ring = world.object(4096);
    assert_eq!(world.name(ring, NET, STRANGER), Err(NotSteward));
    assert_eq!(world.name(ring, NET, DRIVER), Ok(()));
}

/// The dead driver's right to name ends with it, and the next driver's begins with its claim.
#[test]
fn test_reject_naming_after_the_steward_died() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    assert!(world.exit(DRIVER).contains(NET));
    let ring = world.object(4096);
    assert_eq!(world.name(ring, NET, DRIVER), Err(NotSteward));
    assert_eq!(world.name(ring, NET, NEXT), Err(NotSteward));
    world.claim(NET, NEXT).unwrap();
    assert_eq!(world.name(ring, NET, NEXT), Ok(()));
}

#[test]
fn test_reject_claim_of_a_device_with_a_live_steward() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    assert_eq!(world.claim(NET, STRANGER), Err(ClaimRefusal::Held));
    // The refused claim changed nothing.
    let ring = world.object(4096);
    assert_eq!(world.name(ring, NET, DRIVER), Ok(()));
    assert_eq!(world.claim(NET, DRIVER), Ok(0), "the steward's own claim again");
}

#[test]
fn test_reject_claim_without_the_device_capability() {
    assert_eq!(admit_claim(false, 0), Err(ClaimRefusal::NoDevice));
    assert_eq!(admit_claim(true, 0), Ok(()));
}

#[test]
fn test_reject_claim_unknown_flags() {
    for bit in 0..usize::BITS {
        assert_eq!(admit_claim(true, 1 << bit), Err(ClaimRefusal::Flags), "bit {bit}");
    }
}

/// Ids no record can have: 0, and one past the table.
#[test]
fn test_reject_claim_of_an_id_outside_the_table() {
    let mut tenures = Tenures::new();
    for dev in [0, MAX_DEVICES as DeviceId + 1, DeviceId::MAX] {
        assert_eq!(tenures.claim(dev, DRIVER), Err(ClaimRefusal::NoDevice));
        assert_eq!(tenures.may_name(dev, DRIVER), Err(NotSteward));
        assert!(DeviceMask::of(dev).is_empty());
    }
    assert!(DeviceMask::of(DISPLAY).contains(DISPLAY), "the last record has a bit");
}

/// A thread of the driver read the device capability, then its process's exit passed
/// `steward_gone`, then the thread's claim arrives: a dead process is never made the steward.
#[test]
fn test_reject_claim_committed_after_the_claimants_exit() {
    let mut tenures = Tenures::new();
    assert_eq!(
        tenures.commit_claim(tenures.exits(), NET, DRIVER),
        Ok(Commit::Steward { changed: true })
    );
    // The thread's claim again: the count read, the process seen alive, then the exit.
    let seen = tenures.exits();
    assert!(tenures.steward_gone(DRIVER).contains(NET));
    assert_eq!(tenures.commit_claim(seen, NET, DRIVER), Ok(Commit::LookAgain));
    assert_eq!(tenures.may_name(NET, DRIVER), Err(NotSteward), "nothing was written");
    assert!(tenures.unclaimed().contains(NET), "what it named still waits for the next claim");
    // The next driver is not locked out by the dead one.
    assert_eq!(
        tenures.commit_claim(tenures.exits(), NET, NEXT),
        Ok(Commit::Steward { changed: true })
    );
}

/// The look is void after ANY exit — whose it was the table cannot tell — and holds without one.
#[test]
fn a_claim_commits_only_when_no_exit_passed_since_its_look() {
    let mut tenures = Tenures::new();
    let seen = tenures.exits();
    assert!(tenures.steward_gone(STRANGER).is_empty(), "a thread, or a process without a device");
    assert_eq!(tenures.commit_claim(seen, NET, DRIVER), Ok(Commit::LookAgain));
    let seen = tenures.exits();
    assert_eq!(tenures.commit_claim(seen, NET, DRIVER), Ok(Commit::Steward { changed: true }));
    assert_eq!(tenures.commit_claim(seen, NET, DRIVER), Ok(Commit::Steward { changed: false }));
    assert_eq!(tenures.commit_claim(seen, NET, STRANGER), Err(ClaimRefusal::Held));
}

#[test]
fn a_named_object_of_a_dead_steward_is_parked_not_freed() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let ring = world.object(8192);
    world.name(ring, NET, DRIVER).unwrap();
    world.exit(DRIVER);
    world.destroy(ring);
    assert_eq!((world.pool, world.parked_bytes()), (0, 8192));
    assert_eq!(world.claim(NET, NEXT), Ok(8192), "the claim answers what it freed");
    assert_eq!((world.pool, world.parked_bytes()), (8192, 0));
}

/// The stack still maps the dead driver's ring object: it dies later, under no steward (parked)
/// or under the next one (freed at once — the device was reset before that claim).
#[test]
fn an_object_a_peer_kept_past_the_death_follows_the_device_at_its_own_end() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let (early, late) = (world.object(4096), world.object(8192));
    world.name(early, NET, DRIVER).unwrap();
    world.name(late, NET, DRIVER).unwrap();
    world.exit(DRIVER);
    world.destroy(early);
    assert_eq!(world.pool, 0);
    assert_eq!(world.claim(NET, NEXT), Ok(4096), "exactly what was parked");
    world.destroy(late);
    assert_eq!(world.pool, 4096 + 8192);
}

#[test]
fn a_claim_frees_what_only_this_device_held() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    world.claim(GPU, STRANGER).unwrap();
    let (ring, surface) = (world.object(4096), world.object(65536));
    world.name(ring, NET, DRIVER).unwrap();
    world.name(surface, GPU, STRANGER).unwrap();
    world.exit(DRIVER);
    world.exit(STRANGER);
    world.destroy(ring);
    world.destroy(surface);
    assert_eq!(world.claim(NET, NEXT), Ok(4096));
    assert_eq!(world.parked_bytes(), 65536, "the other device's memory stays parked");
}

/// A scanout buffer the GPU renders and the display engine reads.
#[test]
fn an_object_named_to_two_devices_waits_for_both() {
    for order in [[GPU, DISPLAY], [DISPLAY, GPU]] {
        let mut world = World::new();
        world.claim(GPU, DRIVER).unwrap();
        world.claim(DISPLAY, DRIVER).unwrap();
        let plane = world.object(1 << 20);
        world.name(plane, GPU, DRIVER).unwrap();
        world.name(plane, DISPLAY, DRIVER).unwrap();
        let left = world.exit(DRIVER);
        assert!(left.contains(GPU) && left.contains(DISPLAY), "every device it drove");
        world.destroy(plane);
        assert_eq!(world.claim(order[0], NEXT), Ok(0));
        assert_eq!(world.claim(order[1], NEXT), Ok(1 << 20));
    }
}

/// The object ends while one of its two devices has a living driver: that driver let go of it, so
/// its own death afterwards adds nothing to wait for.
#[test]
fn a_device_whose_driver_let_go_is_not_waited_for_after_that_driver_died() {
    let mut world = World::new();
    world.claim(GPU, DRIVER).unwrap();
    world.claim(DISPLAY, STRANGER).unwrap();
    let plane = world.object(4096);
    world.name(plane, GPU, DRIVER).unwrap();
    world.name(plane, DISPLAY, STRANGER).unwrap();
    world.exit(STRANGER);
    world.destroy(plane);
    world.exit(DRIVER);
    assert_eq!(world.claim(DISPLAY, NEXT), Ok(4096), "the GPU's driver had let go of it");
}

#[test]
fn a_live_steward_frees_its_named_object_at_once() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let ring = world.object(4096);
    world.name(ring, NET, DRIVER).unwrap();
    world.destroy(ring);
    assert_eq!((world.pool, world.parked_bytes()), (4096, 0));
}

/// RFC-0100 §1 unchanged: only memory a device was told waits for anything.
#[test]
fn an_unnamed_object_of_a_dead_driver_is_freed_at_once() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let heap = world.object(4096);
    world.exit(DRIVER);
    world.destroy(heap);
    assert_eq!((world.pool, world.parked_bytes()), (4096, 0));
}

/// The kernel walks the parked objects in holds of their own: a death between two of them meets
/// a device that already has its steward, so nothing is parked behind the walk.
#[test]
fn an_object_that_dies_during_the_walk_is_not_left_behind() {
    let mut world = World::new();
    world.claim(NET, DRIVER).unwrap();
    let (first, second) = (world.object(4096), world.object(8192));
    world.name(first, NET, DRIVER).unwrap();
    world.name(second, NET, DRIVER).unwrap();
    world.exit(DRIVER);
    world.destroy(second);
    world.claim_begin(NET, NEXT).unwrap();
    assert_eq!(world.claim_step(NET, first), 0, "still held by a peer: not parked");
    world.destroy(first);
    assert_eq!(world.pool, 4096, "behind the walk: freed at once");
    assert_eq!(world.claim_step(NET, second), 8192);
    assert_eq!(world.parked_bytes(), 0);
}

#[test]
fn a_retired_record_is_born_unclaimed_again() {
    let mut tenures = Tenures::new();
    tenures.claim(NET, DRIVER).unwrap();
    tenures.retired(NET);
    assert!(tenures.unclaimed().contains(NET));
    assert_eq!(tenures.claim(NET, STRANGER), Ok(()));
}

/// Drivers claim, name, free, die and come back in any order. [`World::free`] checks against what
/// the devices may still address at every free; at the end every device is claimed once more and nothing is lost.
#[test]
fn no_order_of_claims_deaths_and_frees_leaks_or_frees_early() {
    for seed in 1..=400u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let mut world = World::new();
        let devices = [NET, GPU, DISPLAY];
        let (mut total, mut pid) = (0, 100);
        let mut drivers = [100u32; 3];
        for _ in 0..200 {
            let d = next(3) as usize;
            match next(6) {
                0 => {
                    pid += 1;
                    if world.claim(devices[d], pid).is_ok() {
                        drivers[d] = pid;
                    }
                }
                1 => drop(world.exit(drivers[d])),
                2 | 3 => {
                    let bytes = 4096 * (1 + next(8) as usize);
                    total += bytes;
                    let id = world.object(bytes);
                    let _ = world.name(id, devices[d], drivers[d]);
                    let other = next(3) as usize;
                    let _ = world.name(id, devices[other], drivers[other]);
                }
                _ => {
                    let live: Vec<usize> = (0..world.objects.len())
                        .filter(|&i| world.objects[i].as_ref().is_some_and(|o| o.parked.is_none()))
                        .collect();
                    if !live.is_empty() {
                        world.destroy(live[next(live.len() as u64) as usize]);
                    }
                }
            }
        }
        for id in 0..world.objects.len() {
            if world.objects[id].as_ref().is_some_and(|o| o.parked.is_none()) {
                world.destroy(id);
            }
        }
        let (freed, parked) = (world.pool, world.parked_bytes());
        assert_eq!(freed + parked, total, "seed {seed}: every byte is in the pool or parked");
        for driver in drivers {
            world.exit(driver);
        }
        let returned: usize =
            devices.iter().map(|&dev| world.claim(dev, 9_000).expect("no steward left")).sum();
        assert_eq!((returned, world.parked_bytes()), (parked, 0), "seed {seed}");
        assert_eq!(world.pool, total, "seed {seed}");
    }
}
