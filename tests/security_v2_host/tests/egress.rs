// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0043 P3 host proofs — the shipped `policies/base.toml`
//! `net.connect` profile of `selftest-client` compiled through the shared
//! grammar and evaluated by the real `nexus-abi` matcher, composed with the
//! seam decision (`seam_admits`): CIDR and port refusals, the allowed tuple,
//! and the unattributed-sender refusal. The QEMU proof (`SELFTEST: egress
//! deny/allow ok`) exercises exactly these tuples through netstackd.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: TASK-0043 P3 required `test_reject_*` host proofs

use nexus_abi::abi_filter::{AbiLimits, AbiProfile, AbiRule, AddrClass, PortRange, RuleAction};
use nexus_abi::policyd::{STATUS_ALLOW, STATUS_DENY, STATUS_UNSUPPORTED};
use nexus_ipc::policyd::seam_admits;
use nexus_policy::schema::{
    compile_for, is_nic_facing, Action, AddressClass, Profile, RawAbiProfile, RawBindRule, RawNet,
    Rule, SchemaError, NIC_FACING_SUBJECTS,
};
use nexus_policy::PolicyTree;

fn shipped_profile(subject: &str) -> AbiProfile {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies");
    let tree = PolicyTree::load_root(&root).unwrap();
    let p: &Profile = tree.policy().abi_profile(subject).expect("profile");
    let sid = nexus_abi::service_id_from_name(subject.as_bytes());
    let mut out = AbiProfile::empty(sid).with_epoch(p.epoch);
    if let Some(l) = p.limits {
        out = out.with_limits(AbiLimits { max_payload: l.max_payload, deadline_ms: l.deadline_ms });
    }
    let act = |a: Action| match a {
        Action::Allow => RuleAction::Allow,
        Action::Deny => RuleAction::Deny,
    };
    let ports = |v: &Vec<nexus_policy::schema::PortRange>| -> Vec<PortRange> {
        v.iter().map(|r| PortRange { min: r.min, max: r.max }).collect()
    };
    for r in &p.rules {
        let rule = match r {
            Rule::Statefs { action, prefix, max_payload } => {
                AbiRule::statefs(act(*action), prefix.as_bytes())
                    .unwrap()
                    .with_max_payload(*max_payload)
            }
            Rule::NetBind { action, address, ports: pr } => AbiRule::net_bind(
                act(*action),
                match address {
                    AddressClass::Loopback => AddrClass::Loopback,
                    AddressClass::Any => AddrClass::Any,
                },
                &ports(pr),
            )
            .unwrap(),
            Rule::NetConnect { action, cidr, cidr_len, ports: pr } => {
                AbiRule::net_connect(act(*action), *cidr, *cidr_len, &ports(pr)).unwrap()
            }
        };
        out.push_rule(rule).unwrap();
    }
    out
}

/// What policyd answers the seam for this tuple (ALLOW/DENY).
fn eval_status(profile: &AbiProfile, addr: [u8; 4], port: u16) -> u8 {
    match profile.check_net_connect(addr, port) {
        RuleAction::Allow => STATUS_ALLOW,
        RuleAction::Deny => STATUS_DENY,
    }
}

#[test]
fn test_reject_egress_cidr() {
    let p = shipped_profile("selftest-client");
    let sid = p.subject_service_id();
    // Outside 10.0.2.0/24 — every port, including an otherwise allowed one.
    for (addr, port) in [([192, 168, 1, 1], 80), ([10, 0, 3, 2], 443), ([1, 1, 1, 1], 53)] {
        assert_eq!(eval_status(&p, addr, port), STATUS_DENY, "{addr:?}:{port}");
        assert!(!seam_admits(sid, Some(eval_status(&p, addr, port))));
    }
}

#[test]
fn test_reject_egress_port() {
    let p = shipped_profile("selftest-client");
    let sid = p.subject_service_id();
    for port in [8090u16, 22, 8443, 1024] {
        assert_eq!(eval_status(&p, [10, 0, 2, 2], port), STATUS_DENY, "port {port}");
        assert!(!seam_admits(sid, Some(STATUS_DENY)));
    }
    // RFC-0092 (TASK-0052 P3): the selftest's own exposed ports are reachable
    // only inside the user-net /24 (the facade hairpin) — never elsewhere.
    for port in [8080u16, 8081, 8082] {
        assert_eq!(eval_status(&p, [10, 0, 2, 15], port), STATUS_ALLOW, "hairpin {port}");
        assert_eq!(eval_status(&p, [192, 168, 1, 1], port), STATUS_DENY, "remote {port}");
    }
}

#[test]
fn egress_allowed_target_passes() {
    let p = shipped_profile("selftest-client");
    let sid = p.subject_service_id();
    for port in [53u16, 80, 443] {
        assert_eq!(eval_status(&p, [10, 0, 2, 2], port), STATUS_ALLOW, "port {port}");
        assert!(seam_admits(sid, Some(STATUS_ALLOW)));
    }
    // The DNS probe's query from its client socket to the name server IF_INFO names.
    assert_eq!(eval_status(&p, [10, 0, 2, 3], 53), STATUS_ALLOW, "dns");
}

#[test]
fn test_reject_unattributed_connect() {
    let p = shipped_profile("selftest-client");
    // Even an allowed tuple is refused without a kernel-attributed sender.
    assert!(!seam_admits(0, Some(eval_status(&p, [10, 0, 2, 2], 53))));
    // The network seam governs every client (RFC-0091 §7 amendment 2026-12-10): a subject
    // without a profile is refused, attributed or not.
    assert!(!seam_admits(7, Some(STATUS_UNSUPPORTED)));
    assert!(!seam_admits(0, Some(STATUS_UNSUPPORTED)));
}

#[test]
fn test_reject_echo_needs_an_explicit_rule() {
    // `PING` is `net.connect` to (addr, echo = port 0): only a rule naming `echo` admits it.
    // ingressd's `127.0.0.0/8 1024-65535` connect rule does not.
    let ingressd = shipped_profile("ingressd");
    assert_eq!(eval_status(&ingressd, [127, 0, 0, 1], 0), STATUS_DENY);
    let p = shipped_profile("selftest-client");
    assert_eq!(eval_status(&p, [10, 0, 2, 2], 0), STATUS_ALLOW, "the gateway's echo");
    // The speed probe names `echo` for the private ranges its peer may be in (TASK-0249 P0);
    // nothing names it for a public address.
    assert_eq!(eval_status(&p, [192, 168, 1, 1], 0), STATUS_ALLOW, "the lab peer's echo");
    assert_eq!(eval_status(&p, [1, 1, 1, 1], 0), STATUS_DENY);
    assert!(!seam_admits(p.subject_service_id(), Some(eval_status(&p, [1, 1, 1, 1], 0))));
    // Rules on numeric ports never reach port 0, on the same ranges.
    let bus = shipped_profile("dsoftbusd");
    assert_eq!(eval_status(&bus, [192, 168, 1, 20], 50_000), STATUS_ALLOW);
    assert_eq!(eval_status(&bus, [192, 168, 1, 20], 0), STATUS_DENY);
    assert_eq!(eval_status(&bus, [10, 0, 2, 3], 0), STATUS_DENY);
}

#[test]
fn test_reject_dsoftbusd_outside_its_ports_and_ranges() {
    let p = shipped_profile("dsoftbusd");
    // Private ranges on the DSoftBus ports and the ephemeral range; never a public address,
    // never another port.
    assert_eq!(eval_status(&p, [1, 1, 1, 1], 34567), STATUS_DENY);
    assert_eq!(eval_status(&p, [10, 42, 0, 11], 34568), STATUS_ALLOW);
    assert_eq!(eval_status(&p, [239, 42, 0, 1], 37020), STATUS_ALLOW);
    assert_eq!(eval_status(&p, [10, 42, 0, 11], 22), STATUS_DENY);
    assert_eq!(eval_status(&p, [192, 168, 1, 20], 50000), STATUS_ALLOW, "a client socket");
    assert_eq!(eval_status(&p, [239, 42, 0, 1], 34567), STATUS_DENY, "multicast: discovery only");
    // Its NIC binds: exactly the discovery and session ports.
    for port in [37_020u16, 34_567, 34_568] {
        assert_eq!(p.check_net_bind(port, AddrClass::Any), RuleAction::Allow, "bind {port}");
    }
    for port in [40_000u16, 8080, 34_569] {
        assert_eq!(p.check_net_bind(port, AddrClass::Any), RuleAction::Deny, "bind {port}");
    }
}

#[test]
fn default_deny_without_connect_rules() {
    // A governed subject with no net.connect rule may connect nowhere.
    let sid = nexus_abi::service_id_from_name(b"demo.nonet");
    let p = AbiProfile::empty(sid).with_epoch(1);
    assert_eq!(eval_status(&p, [10, 0, 2, 2], 53), STATUS_DENY);
    assert_eq!(eval_status(&p, [127, 0, 0, 1], 80), STATUS_DENY);
}

#[test]
fn test_reject_nonloopback_bind_without_intent() {
    // Layer A (RFC-0092 §2): the shipped selftest profile allows loopback binds
    // ≥ 1024 — the same port on any address is refused by the matcher…
    let p = shipped_profile("selftest-client");
    let sid = p.subject_service_id();
    assert_eq!(p.check_net_bind(40_000, AddrClass::Loopback), RuleAction::Allow);
    assert_eq!(p.check_net_bind(40_000, AddrClass::Any), RuleAction::Deny);
    assert!(!seam_admits(sid, Some(STATUS_DENY)));
    // …and the grammar refuses to author such an allow for anyone but the NIC-facing fronts.
    let raw = RawAbiProfile {
        epoch: Some(1),
        net: Some(RawNet {
            bind: vec![RawBindRule {
                action: "allow".into(),
                ports: vec!["8080".into()],
                address: Some("any".into()),
            }],
            connect: vec![],
        }),
        ..Default::default()
    };
    assert!(matches!(compile_for("demo.web", &raw), Err(SchemaError::AnyBindNeedsGateway { .. })));
    for front in NIC_FACING_SUBJECTS {
        assert!(compile_for(front, &raw).is_ok(), "{front}");
    }
    // The shipped policy itself never grants an any-address bind outside the fronts — every
    // authored profile is checked, not a list.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies");
    let tree = PolicyTree::load_root(&root).unwrap();
    let mut profiles = 0;
    for (subject, profile) in tree.policy().abi_profiles() {
        profiles += 1;
        let binds_any = profile.rules.iter().any(|r| {
            matches!(r, Rule::NetBind { action: Action::Allow, address: AddressClass::Any, .. })
        });
        assert!(!binds_any || is_nic_facing(subject), "{subject} must not bind any");
    }
    assert!(profiles >= 3, "selftest-client, ingressd and dsoftbusd are authored");
    // dsoftbusd, a front: allowed on its ports, refused off them.
    let d = shipped_profile("dsoftbusd");
    assert_eq!(d.check_net_bind(37_020, AddrClass::Any), RuleAction::Allow);
    assert_eq!(d.check_net_bind(34_567, AddrClass::Any), RuleAction::Allow);
    assert_eq!(d.check_net_bind(40_000, AddrClass::Any), RuleAction::Deny);
    assert_eq!(d.check_net_bind(8080, AddrClass::Any), RuleAction::Deny);
}
