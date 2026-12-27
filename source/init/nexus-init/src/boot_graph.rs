// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

//! CONTEXT: Boot-target service graphs (TASK-0050 PR-5, RFC-0087 §4).
//! A target selects WHICH of the fully provisioned services actually RUN:
//! init always spawns and wires the complete topology (identical mints,
//! identical declared slot layout), then
//! materializes the target as a RESUME SET. `recovery` resumes only the
//! core graph; `safe` is the session graph minus non-essential services;
//! `normal` resumes everything. Suspended services cost their provisioned
//! memory but never execute — an explicit trade against re-deriving the
//! slot layout per target, which is exactly the boot-layout drift class
//! this repo keeps paying for.
//! OWNERS: @reliability @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host tests below (core ⊆ safe ⊆ normal, critical-boot
//!   tier always present, driver split honest).
//! ADR: docs/adr/0055-bootctld-single-boot-state-authority.md

use crate::service_topology::{driver_plane, DevicePlane, Planes, ServiceId};

/// Boot target as carried on the bootctld wire (0/1/2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootGraph {
    /// Full service set.
    Normal,
    /// Core-only ops graph (== wave 1).
    Recovery,
    /// Session graph minus non-essential services.
    Safe,
}

impl BootGraph {
    /// Maps the wire byte (bootctld target encoding); unknown = Normal is
    /// deliberately NOT offered — the caller must fail closed upstream.
    pub fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Normal),
            1 => Some(Self::Recovery),
            2 => Some(Self::Safe),
            _ => None,
        }
    }

    /// Marker label (`init: stage graph target=<label>`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Recovery => "recovery",
            Self::Safe => "safe",
        }
    }
}

/// The CORE graph: resumed in wave 1 on EVERY boot, before the target is
/// known — the boot-state authority and everything it needs to answer,
/// plus the storage/policy floor recovery operations stand on. This set
/// IS the recovery graph.
const CORE: &[&str] = &[
    // TASK-0315: the block plane underneath statefs — recovery ops (fsck,
    // record persistence) are dead without it.
    "blkd",
    "statefsd",
    "logd",
    "policyd",
    "bootctld",
    "execd",
    "samgrd",
    "keystored",
    "rngd",
    // RFC-0106: the SoC glue owner — every board driver in the recovery graph needs it.
    "socd",
    "bundlemgrd",
    "packagefsd",
    "vfsd",
    // The proof harness is part of the image's topology; a shipped
    // recovery image simply would not contain it.
    "selftest-client",
];

/// Non-essential services withheld from the `safe` graph (session works,
/// networking/telemetry/compute-batch stay down), besides the network's drivers
/// ([`drives_the_network`]).
const SAFE_EXCLUDED: &[&str] =
    &["netstackd", "ingressd", "fetchd", "dsoftbusd", "metricsd", "pinched"];

/// `true` for a driver of a network device and for the owner of the bus such a device is behind:
/// read from the topology, so a new network driver is withheld from `safe` by being declared.
fn drives_the_network(service: &str) -> bool {
    let plane = ServiceId::from_name(service.as_bytes()).and_then(driver_plane);
    matches!(plane, Some(DevicePlane::Net | DevicePlane::Sdio))
}

/// `true` if `service` is in wave 1 (the always-on core).
pub fn in_core(service: &str) -> bool {
    CORE.contains(&service)
}

/// `true` if `service` runs under `graph` (wave 2 + drivers consult this
/// AFTER the boot-attempt handshake resolved the one-shot target).
pub fn includes(graph: BootGraph, service: &str) -> bool {
    match graph {
        BootGraph::Normal => true,
        BootGraph::Recovery => in_core(service),
        BootGraph::Safe => !SAFE_EXCLUDED.contains(&service) && !drives_the_network(service),
    }
}

/// What actually runs: the target's graph on THIS machine. The target withholds what the mode
/// does not want; the machine withholds what it cannot carry — a service standing on a device
/// plane the device tree lacks (`service_topology::PLANE_NEEDS`) stays suspended, exactly like a
/// service the target excludes. So no service ever probes for its device: it runs only where
/// the plane exists, and its window is granted before its resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct ResumeSet {
    graph: BootGraph,
    planes: Planes,
}

impl ResumeSet {
    /// The resume set of `graph` on a machine with `planes`.
    pub const fn of(graph: BootGraph, planes: Planes) -> Self {
        Self { graph, planes }
    }

    /// The target's graph.
    #[must_use]
    pub const fn graph(self) -> BootGraph {
        self.graph
    }

    /// The plane the target would run `service` on and the machine lacks.
    #[must_use]
    pub fn withheld_for(self, service: &str) -> Option<DevicePlane> {
        if !includes(self.graph, service) {
            return None;
        }
        self.planes.missing_for(ServiceId::from_name(service.as_bytes())?)
    }

    /// `true` if `service` is resumed.
    #[must_use]
    pub fn runs(self, service: &str) -> bool {
        includes(self.graph, service) && self.withheld_for(service).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_supervision::{Criticality, SUPERVISION};
    use crate::service_topology::{needs_plane, PLANE_DRIVERS, PLANE_NEEDS};

    const GRAPHS: [BootGraph; 3] = [BootGraph::Normal, BootGraph::Safe, BootGraph::Recovery];

    fn every_plane() -> Planes {
        PLANE_DRIVERS.iter().fold(Planes::NONE, |set, (svc, _)| set.with_driver(*svc))
    }

    /// With every plane present the machine withholds nothing: the resume set IS the graph.
    #[test]
    fn a_machine_with_every_plane_runs_the_graph() {
        for graph in GRAPHS {
            let set = ResumeSet::of(graph, every_plane());
            for id in &ServiceId::ALL {
                assert_eq!(set.runs(id.name()), includes(graph, id.name()), "{}", id.name());
            }
        }
    }

    /// Without a plane exactly the services standing on it stay suspended, named with the plane.
    #[test]
    fn a_machine_without_a_plane_withholds_exactly_its_services() {
        let set = ResumeSet::of(BootGraph::Normal, Planes::NONE);
        for id in &ServiceId::ALL {
            let needs = needs_plane(*id);
            assert_eq!(set.withheld_for(id.name()), needs, "{}", id.name());
            assert_eq!(set.runs(id.name()), needs.is_none(), "{}", id.name());
        }
    }

    /// A machine may lack a plane; it may never lack the floor. A core service standing on an
    /// optional plane would make that machine unbootable, and a stage barrier waiting on one
    /// would hang it.
    #[test]
    fn test_reject_a_plane_need_in_the_core_or_behind_a_stage_barrier() {
        for (svc, plane) in PLANE_DRIVERS.iter().chain(PLANE_NEEDS) {
            assert!(!in_core(svc.name()), "core {} needs {}", svc.name(), plane.name());
            for graph in GRAPHS {
                for stage in crate::service_topology::Stage::ALL {
                    assert!(
                        !crate::stage::gates(stage, *svc, graph),
                        "{stage:?} waits on {} which needs {}",
                        svc.name(),
                        plane.name()
                    );
                }
            }
        }
    }

    /// The machine never adds a service the target excludes.
    #[test]
    fn test_reject_a_plane_running_what_the_target_excludes() {
        for graph in GRAPHS {
            for planes in [Planes::NONE, every_plane()] {
                for id in &ServiceId::ALL {
                    if ResumeSet::of(graph, planes).runs(id.name()) {
                        assert!(includes(graph, id.name()), "{} under {graph:?}", id.name());
                    }
                }
            }
        }
    }

    /// Every critical-boot service must run in EVERY graph — a target that
    /// drops the boot floor is a brick, not a mode.
    #[test]
    fn critical_boot_tier_present_in_all_graphs() {
        for (id, crit, _) in SUPERVISION {
            if *crit == Criticality::CriticalBoot {
                for graph in [BootGraph::Normal, BootGraph::Recovery, BootGraph::Safe] {
                    assert!(
                        includes(graph, id.name()),
                        "critical-boot {id:?} missing from {graph:?}"
                    );
                }
            }
        }
    }

    /// core ⊆ safe ⊆ normal — the graphs nest, they never fork.
    #[test]
    fn graphs_nest() {
        for id in &ServiceId::ALL {
            let name = id.name();
            if includes(BootGraph::Recovery, name) {
                assert!(includes(BootGraph::Safe, name), "{name} in recovery but not safe");
            }
            if includes(BootGraph::Safe, name) {
                assert!(includes(BootGraph::Normal, name), "{name} in safe but not normal");
            }
        }
    }

    /// The `safe` graph has no network, whichever device the machine has: not one driver of it
    /// runs, on whatever bus. The other planes' drivers stay (the I2C owner reads the clock).
    #[test]
    fn test_reject_a_network_driver_in_the_safe_graph() {
        for name in ["virtionetd", "emacd", "wifid", "sdhostd", "wlansimd"] {
            assert!(!includes(BootGraph::Safe, name), "{name} runs in safe");
            assert!(includes(BootGraph::Normal, name));
        }
        assert!(includes(BootGraph::Safe, "i2cd"));
    }

    /// Every core entry is a real service name (typo guard).
    #[test]
    fn core_names_resolve() {
        for name in CORE {
            assert!(
                ServiceId::from_name(name.as_bytes()).is_some(),
                "unknown core service `{name}`"
            );
        }
        for name in SAFE_EXCLUDED {
            assert!(
                ServiceId::from_name(name.as_bytes()).is_some(),
                "unknown safe-excluded service `{name}`"
            );
        }
    }

    #[test]
    fn wire_mapping_matches_bootctld() {
        assert_eq!(BootGraph::from_wire(0), Some(BootGraph::Normal));
        assert_eq!(BootGraph::from_wire(1), Some(BootGraph::Recovery));
        assert_eq!(BootGraph::from_wire(2), Some(BootGraph::Safe));
        assert_eq!(BootGraph::from_wire(7), None);
    }
}
