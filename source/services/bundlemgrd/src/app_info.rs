// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What the registry knows about one installed app: the record, its parser (the sidecar
//! `meta/app.properties` of the verified volume) and the grants that follow from it (RFC-0111 §6).
//! Pure, so that the host tests run the code the service runs: `volume.rs` reads the bytes,
//! `grants_publish.rs` sends the grants.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: 2 tests below (the parser with its defaults, the grants)

use alloc::borrow::Cow;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use nexus_wire::policyd as wire;

/// One launchable-or-not app bundle on the volume (`meta/app.properties`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppInfo {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) bundle_type: String,
    pub(crate) icon: String,
    /// The manifest's `caps` (RFC-0111 §6): what this registry publishes to the one permission
    /// authority (policyd) — the lifecycle authority and the service launcher ask it, never us.
    pub(crate) permissions: Vec<String>,
    /// The manifest's `background = [...]` modes; non-empty becomes the one grant
    /// `nexus.permission.BACKGROUND` at publish (deny-by-default: absent = frozen when hidden).
    pub(crate) background: Vec<String>,
    /// The manifest's `restorable = true` (RFC-0100 §6, ADR-0086): becomes the one grant
    /// `nexus.permission.STATE` at publish — the app's own record in statefsd (deny-by-default:
    /// absent = no `svc.state` route, nothing of the app survives a kill).
    pub(crate) restorable: bool,
    /// The manifest's `memory_mib` (ADR-0118): the memory the app needs beyond the default limit;
    /// becomes the one grant `nexus.permission.MEMORY:<n>` at publish. A figure that does not read
    /// is no need: the app starts with the default.
    pub(crate) memory_mib: Option<u32>,
}

/// Parses `key=value` lines (`label`, `icon`, `bundle_type`, the comma-separated
/// `permissions` and `background`, `restorable`, `memory_mib`) — the sidecar `nx app compile --meta`
/// writes. Missing keys fall back to the id / empty / `app` / none; unknown keys are ignored (forward-compatible).
pub(crate) fn parse_app_properties(id: &str, text: &[u8]) -> AppInfo {
    let mut label: Option<String> = None;
    let mut icon = String::new();
    let mut bundle_type = "app".to_string();
    let mut permissions = Vec::new();
    let mut background = Vec::new();
    let mut restorable = false;
    let mut memory_mib = None;
    let list = |v: &str| -> Vec<String> {
        v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string).collect()
    };
    for line in text.split(|&b| b == b'\n') {
        let Ok(line) = core::str::from_utf8(line) else { continue };
        let line = line.trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "label" => label = Some(v.trim().to_string()),
            "icon" => icon = v.trim().to_string(),
            "bundle_type" => bundle_type = v.trim().to_string(),
            "permissions" => permissions = list(v),
            "background" => background = list(v),
            "restorable" => restorable = v.trim() == "true",
            "memory_mib" => memory_mib = v.trim().parse().ok(),
            _ => {}
        }
    }
    AppInfo {
        id: id.to_string(),
        label: label.unwrap_or_else(|| id.to_string()),
        bundle_type,
        icon,
        permissions,
        background,
        restorable,
        memory_mib,
    }
}

/// The grant names one app publishes: its `caps`, `nexus.permission.BACKGROUND` once when the
/// manifest declares any background mode (the modes themselves are the runtime's later),
/// `nexus.permission.STATE` once when it is `restorable` (RFC-0100 §6: its own record in statefsd),
/// and `nexus.permission.MEMORY:<n>` when it declares `memory_mib` (ADR-0118). A need outside the
/// grammar's bounds is no grant: the app starts with the default limit.
pub(crate) fn grant_set(app: &AppInfo) -> Vec<Cow<'_, str>> {
    let mut grants: Vec<Cow<'_, str>> =
        app.permissions.iter().map(|p| Cow::from(p.as_str())).collect();
    let derived = [
        (!app.background.is_empty(), wire::PERMISSION_BACKGROUND),
        (app.restorable, wire::PERMISSION_STATE),
    ];
    for (declared, grant) in derived {
        if declared && !grants.iter().any(|g| g == grant) {
            grants.push(Cow::from(grant));
        }
    }
    let mut name = [0u8; wire::MAX_GRANT_BYTES];
    let len = app.memory_mib.and_then(|mib| wire::memory_grant(mib, &mut name));
    if let Some(grant) = len.and_then(|len| core::str::from_utf8(&name[..len]).ok()) {
        grants.push(Cow::from(String::from(grant)));
    }
    grants
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_properties_parse_and_defaults() {
        let a = parse_app_properties(
            "calculator",
            b"label=Calculator\nicon=calculator|#3d4757|#1a202c\nbundle_type=app\nunknown=x\n\
              permissions=nexus.permission.WINDOW, nexus.permission.CLIPBOARD,\nbackground=audio\n\
              restorable=true\nmemory_mib=2048\n",
        );
        assert_eq!(a.id, "calculator");
        assert_eq!(a.label, "Calculator");
        assert_eq!(a.icon, "calculator|#3d4757|#1a202c");
        assert_eq!(a.bundle_type, "app");
        assert_eq!(a.permissions, ["nexus.permission.WINDOW", "nexus.permission.CLIPBOARD"]);
        assert_eq!(a.background, ["audio"]);
        assert!(a.restorable);
        assert_eq!(a.memory_mib, Some(2048));
        // Missing keys: label = id, icon empty, type app, no permissions. Garbage lines ignored.
        let b = parse_app_properties("stash", b"\xff\xfe\nnot a pair\npermissions=\n");
        assert_eq!(
            (b.label.as_str(), b.icon.as_str(), b.bundle_type.as_str()),
            ("stash", "", "app")
        );
        assert!(b.permissions.is_empty() && b.background.is_empty() && !b.restorable);
        assert_eq!(b.memory_mib, None);
        for unread in ["", "-1", "2 GiB", "99999999999"] {
            let text = alloc::format!("memory_mib={unread}\n");
            assert_eq!(parse_app_properties("x", text.as_bytes()).memory_mib, None, "{unread}");
        }
    }

    #[test]
    fn grant_set_is_caps_plus_background() {
        let mut app = parse_app_properties(
            "notes",
            b"permissions=nexus.permission.WINDOW,nexus.permission.NOTIFY\n",
        );
        assert_eq!(grant_set(&app), ["nexus.permission.WINDOW", "nexus.permission.NOTIFY"]);
        app.background = alloc::vec!["audio".to_string()];
        assert_eq!(
            grant_set(&app),
            ["nexus.permission.WINDOW", "nexus.permission.NOTIFY", "nexus.permission.BACKGROUND"]
        );
        // Declared twice over (a manifest that also lists the grant) stays one grant.
        app.permissions.push("nexus.permission.BACKGROUND".to_string());
        assert_eq!(grant_set(&app).len(), 3);
        // `restorable = true` is the STATE grant, once (RFC-0100 §6).
        app.restorable = true;
        assert_eq!(grant_set(&app).last().map(AsRef::as_ref), Some("nexus.permission.STATE"));
        assert_eq!(grant_set(&app).len(), 4);
        // `memory_mib = 2048` is the MEMORY grant with its figure (ADR-0118).
        app.memory_mib = Some(2048);
        assert_eq!(grant_set(&app).last().map(AsRef::as_ref), Some("nexus.permission.MEMORY:2048"));
        assert_eq!(grant_set(&app).len(), 5);
        for out_of_bounds in [0, wire::MEMORY_MIB_MAX + 1] {
            app.memory_mib = Some(out_of_bounds);
            assert_eq!(grant_set(&app).len(), 4, "{out_of_bounds}");
        }
    }
}
