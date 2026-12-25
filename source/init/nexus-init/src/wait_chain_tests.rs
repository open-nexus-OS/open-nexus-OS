// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The services init waits for never ask init for a route (RFC-0093 §4). init answers
//! route asks in the same loop in which it persists a restart count, checks a policy or asks for
//! the update health; while it waits there it answers nobody. A service on that chain — one init
//! waits for, or one such a service sends to — that asks for a route then stands for good, and
//! the boot with it: statefsd's first refused write did exactly that (board, 2026-12-25). Its
//! legs are declared and pinned instead. Read from the sources, because the ask is a line of
//! code: neither the topology nor a boot that happens to go well shows it.
//! OWNERS: @runtime
//! STATUS: Experimental

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{ServiceId, SERVICE_SPECS};

/// Whom init's responder waits for (`call_matching` below `bootstrap/responder.rs`): policyd for
/// every check, statefsd for the restart counts, updated for the health, bundlemgrd for the image
/// of a service that comes back. blkd stands behind statefsd without a declared route (the block
/// plane's fixed slots).
const INIT_WAITS_FOR: [ServiceId; 5] = [
    ServiceId::Policyd,
    ServiceId::Statefsd,
    ServiceId::Updated,
    ServiceId::Bundlemgrd,
    ServiceId::Blkd,
];

/// The calls that ask init, the libraries' that hide one included.
const ASKS: [&str; 7] = [
    "route_with_nonce(",
    "KernelClient::new_for(",
    "KernelServer::new_for(",
    "MetricsClient::new(",
    "StatefsClient::new(",
    "check_cap_delegated(",
    "mint_reply_channel(",
];

/// The one ask that stays: the harness's `OP_ROUTE_STATUS` relays init's own answer, so asking is
/// its whole content. No service sends it.
const RELAY: (ServiceId, usize) = (ServiceId::Bundlemgrd, 1);

/// Library code the chain runs inside its handlers.
const SHARED: [&str; 1] = ["userspace/nexus-metrics/src/deny_counter.rs"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The chain: whom init waits for, and everyone they send to.
fn chain() -> BTreeSet<&'static str> {
    let mut open = INIT_WAITS_FOR.to_vec();
    let mut seen = BTreeSet::new();
    while let Some(id) = open.pop() {
        if seen.insert(id.name()) {
            let spec = SERVICE_SPECS.iter().find(|spec| spec.id == id).expect("declared");
            open.extend(spec.routes_to.iter().map(|route| route.to));
        }
    }
    seen
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The source directory of a service: a service's own, or a driver's under its class.
fn sources(service: &str) -> PathBuf {
    let own = root().join("source/services").join(service).join("src");
    if own.is_dir() {
        return own;
    }
    let classes = std::fs::read_dir(root().join("source/drivers")).unwrap();
    classes
        .map(|class| class.unwrap().path().join(service).join("src"))
        .find(|dir| dir.is_dir())
        .unwrap_or_else(|| panic!("no sources of {service}"))
}

/// The asks in `text`, comments and longer names apart, as `line: call`.
fn asks_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        for ask in ASKS {
            let whole = |at: usize| {
                !code[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && !code[..at].trim_end().ends_with("fn")
            };
            if code.match_indices(ask).any(|(at, _)| whole(at)) {
                found.push(format!("{}: {ask}", n + 1));
            }
        }
    }
    found
}

#[test]
fn test_reject_a_route_ask_on_the_chain_init_waits_for() {
    let chain = chain();
    for service in ["policyd", "statefsd", "logd", "metricsd", "keystored", "rngd", "blkd"] {
        assert!(chain.contains(service), "{service} belongs to the chain: {chain:?}");
    }
    let mut refused = Vec::new();
    for service in chain {
        let mut files = Vec::new();
        rust_files(&sources(service), &mut files);
        let mut found = Vec::new();
        for file in files {
            let asks = asks_in(&std::fs::read_to_string(&file).unwrap());
            found.extend(asks.into_iter().map(|ask| format!("{}:{ask}", file.display())));
        }
        let allowed = if service == RELAY.0.name() { RELAY.1 } else { 0 };
        if found.len() > allowed {
            refused.extend(found);
        }
    }
    for file in SHARED {
        let asks = asks_in(&std::fs::read_to_string(root().join(file)).unwrap());
        refused.extend(asks.into_iter().map(|ask| format!("{file}:{ask}")));
    }
    assert!(
        refused.is_empty(),
        "init waits for these services while it answers nobody: a route ask from them stands for \
         good. Declare the leg in nexus-service-topology and use its slots.\n{}",
        refused.join("\n")
    );
}

#[test]
fn the_scan_sees_an_ask_and_no_more() {
    let asks = asks_in(
        "let c = KernelClient::new_for(\"metricsd\");\n\
         // KernelClient::new_for(\"in a comment\")\n\
         nexus_ipc::policyd::encode_check_cap_delegated(nonce, sid, cap)\n\
         pub fn check_cap_delegated(subject: u64) {}\n\
         match nexus_ipc::policyd::check_cap_delegated(sid, cap) {",
    );
    assert_eq!(asks, ["1: KernelClient::new_for(", "5: check_cap_delegated("]);
}
