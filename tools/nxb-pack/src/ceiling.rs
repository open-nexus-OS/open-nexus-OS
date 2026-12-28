// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The privilege ceiling of a bundle (TASK-0080C): a permission that belongs to a system
//! role is granted only to a bundle of that role's type. A plain `app` can not ship `SESSION` or
//! `LAUNCH`, so an app can never drive the login or start other apps. The check runs at pack time,
//! the earliest point there is; the product manifest still says which bundle plays the role.
//! OWNERS: @tools-team @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 2 tests below; the repository's own bundles in `tests/repo_bundles.rs`

use nexus_idl_runtime::manifest_capnp::BundleType;

type Role = (&'static str, BundleType);

const GREETER: Role = ("greeter", BundleType::Greeter);
const SHELL: Role = ("shell", BundleType::Shell);
const SETTINGS: Role = ("settings", BundleType::Settings);
const FILEMANAGER: Role = ("filemanager", BundleType::Filemanager);
const IME: Role = ("ime", BundleType::Ime);

/// Who may hold a permission.
enum Holder {
    /// A bundle of any type.
    Anyone,
    /// A bundle of one of these types.
    Roles(&'static [Role]),
    /// Nobody yet, and why.
    Nobody(&'static str),
}

fn holder(permission: &str) -> Holder {
    match permission {
        // NETWORK_STATUS (TASK-0139 P3): link, addressed, medium — the login screen's bar and nobody
        // else's; the stack gives its holder no socket and no address.
        "nexus.permission.SESSION" | "nexus.permission.NETWORK_STATUS" => Holder::Roles(&[GREETER]),
        "nexus.permission.LAUNCH" | "nexus.permission.ENUMERATE" => Holder::Roles(&[SHELL]),
        // SETTINGS: the control center writes `ui.theme.*` and `ui.shell.mode` through settingsd,
        // the one authority (RFC-0083). SCREENCAP (RFC-0095): the shell's screenshot UI and
        // Settings. NETWORK (ADR-0111): the level names the MAC.
        "nexus.permission.SETTINGS" | "nexus.permission.SCREENCAP" | "nexus.permission.NETWORK" => {
            Holder::Roles(&[SETTINGS, SHELL])
        }
        // VAULT (RFC-0138): where a login password is typed.
        "nexus.permission.VAULT" => Holder::Roles(&[SETTINGS, GREETER]),
        "nexus.permission.FILES" => Holder::Roles(&[FILEMANAGER]),
        "nexus.permission.IME" => Holder::Roles(&[IME]),
        // UPDATES (TASK-0140): the Updates page reads what `updated` knows; a change stays
        // policy-gated inside `updated`, for the holder too.
        "nexus.permission.UPDATES" => Holder::Roles(&[SETTINGS]),
        // INPUT_STREAM (RFC-0113 §8): every pointer sample at the device's rate. Every bundle gets
        // the `frame` class until its phase lands.
        "nexus.permission.INPUT_STREAM" => {
            Holder::Nobody("the `stream` input class (RFC-0113 §8) is declared, not grantable yet")
        }
        _ => Holder::Anyone,
    }
}

/// Refuses a bundle that asks for a permission its type may not hold.
pub(crate) fn validate(capabilities: &[String], bundle_type: BundleType) -> Result<(), String> {
    for cap in capabilities {
        match holder(cap) {
            Holder::Anyone => {}
            Holder::Nobody(why) => return Err(format!("manifest.toml capability `{cap}`: {why}")),
            Holder::Roles(roles) => {
                if !roles.iter().any(|(_, needed)| *needed == bundle_type) {
                    let names: Vec<String> =
                        roles.iter().map(|(name, _)| format!("\"{name}\"")).collect();
                    return Err(format!(
                        "manifest.toml capability `{cap}` requires bundle_type = {} \
                         (a normal app may not hold a system-role permission)",
                        names.join(" or ")
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(permission: &str, bundle_type: BundleType) -> Result<(), String> {
        validate(&[permission.to_string()], bundle_type)
    }

    #[test]
    fn test_reject_a_role_permission_on_another_bundle_type() {
        for (permission, holders) in [
            ("nexus.permission.SESSION", &[GREETER][..]),
            ("nexus.permission.NETWORK_STATUS", &[GREETER]),
            ("nexus.permission.LAUNCH", &[SHELL]),
            ("nexus.permission.ENUMERATE", &[SHELL]),
            ("nexus.permission.SETTINGS", &[SETTINGS, SHELL]),
            ("nexus.permission.SCREENCAP", &[SETTINGS, SHELL]),
            ("nexus.permission.NETWORK", &[SETTINGS, SHELL]),
            ("nexus.permission.VAULT", &[SETTINGS, GREETER]),
            ("nexus.permission.FILES", &[FILEMANAGER]),
            ("nexus.permission.IME", &[IME]),
            ("nexus.permission.UPDATES", &[SETTINGS]),
        ] {
            for (name, ty) in [
                GREETER,
                SHELL,
                SETTINGS,
                FILEMANAGER,
                IME,
                ("app", BundleType::App),
                ("service", BundleType::Service),
            ] {
                let may = holders.iter().any(|(_, h)| *h == ty);
                assert_eq!(asks(permission, ty).is_ok(), may, "{permission} on {name}");
            }
        }
    }

    #[test]
    fn test_reject_the_stream_input_class_for_everyone() {
        for (name, ty) in [SHELL, SETTINGS, ("app", BundleType::App)] {
            assert!(asks("nexus.permission.INPUT_STREAM", ty).is_err(), "{name}");
        }
        assert!(asks("nexus.permission.WINDOW", BundleType::App).is_ok());
    }
}
