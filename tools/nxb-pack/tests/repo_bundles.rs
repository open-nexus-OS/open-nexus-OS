// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// CONTEXT: Proves the repo app bundles (`userspace/apps/<app>/manifest.toml`) pack into
// a real `.nxb` with a valid Cap'n Proto `manifest.nxb` carrying the app id +
// launch ability — the data `bundlemgrd` enumerates and `abilitymgr` resolves
// from (RFC-0065 — chat/search as real apps).

use std::path::PathBuf;
use std::process::Command;

use capnp::message::ReaderOptions;
use capnp::serialize;
use nexus_idl_runtime::manifest_capnp::bundle_manifest;

/// Repo root (two levels up from this crate: `tools/nxb-pack`).
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("repo root")
}

/// Packs `userspace/apps/<app>/manifest.toml` with a placeholder payload and returns the
/// parsed manifest fields `(name, abilities, capabilities)`.
fn pack_and_read(app: &str) -> (String, Vec<String>, Vec<String>) {
    let root = repo_root();
    let toml = root.join("userspace/apps").join(app).join("manifest.toml");
    assert!(toml.is_file(), "missing bundle manifest: {}", toml.display());

    let tmp = tempfile::tempdir().expect("tempdir");
    let payload = tmp.path().join("placeholder.elf");
    std::fs::write(
        &payload,
        &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
    )
    .expect("write payload");
    let out = tmp.path().join(format!("{app}.nxb"));

    let status = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
        .arg("--toml")
        .arg(&toml)
        .arg(&payload)
        .arg(&out)
        .status()
        .expect("run nxb-pack");
    assert!(status.success(), "nxb-pack failed for {app}");

    let manifest_path = out.join("manifest.nxb");
    assert!(manifest_path.is_file(), "no manifest.nxb produced for {app}");
    let bytes = std::fs::read(&manifest_path).expect("read manifest.nxb");

    let mut cursor = std::io::Cursor::new(bytes);
    let message = serialize::read_message(&mut cursor, ReaderOptions::new()).expect("capnp read");
    let m = message.get_root::<bundle_manifest::Reader<'_>>().expect("manifest root");

    let name = m.get_name().expect("name").to_str().expect("name utf8").to_string();
    let abilities_reader = m.get_abilities().expect("abilities");
    let abilities = (0..abilities_reader.len())
        .map(|i| abilities_reader.get(i).unwrap().to_str().unwrap().to_string())
        .collect();
    let caps_reader = m.get_capabilities().expect("caps");
    let caps = (0..caps_reader.len())
        .map(|i| caps_reader.get(i).unwrap().to_str().unwrap().to_string())
        .collect();
    (name, abilities, caps)
}

#[test]
fn chat_bundle_packs_with_launch_ability() {
    let (name, abilities, caps) = pack_and_read("chat");
    assert_eq!(name, "chat");
    assert_eq!(abilities, vec!["chat.MainAbility".to_string()]);
    // CLIPBOARD (TASK-0067B): the message field copies and pastes over chat's own route.
    assert_eq!(
        caps,
        vec!["nexus.permission.WINDOW".to_string(), "nexus.permission.CLIPBOARD".to_string()]
    );
}

#[test]
fn calculator_bundle_packs_with_window_and_clipboard_only() {
    // CLIPBOARD (the operator's grant, TASK-0353): the ⋮ menu's "copy result" writes over the
    // calculator's own route. Holding the route is the WRITE capability only — a read stays
    // focus-gated and the history stays the shell's and the keyboard's (clipboardd:
    // `test_reject_read_from_an_unfocused_app`, `test_reject_history_for_a_focused_app`). The
    // pin is exact: any further grant fails here first.
    let (name, abilities, caps) = pack_and_read("calculator");
    assert_eq!(name, "calculator");
    assert_eq!(abilities, vec!["calculator.MainAbility".to_string()]);
    assert_eq!(
        caps,
        vec!["nexus.permission.WINDOW".to_string(), "nexus.permission.CLIPBOARD".to_string()]
    );
}

#[test]
fn images_bundle_packs_with_window_and_files_only() {
    // The picture viewer reads the home's pictures (RFC-0123): FILES under the `filemanager`
    // ceiling, and nothing else — it links no decoder and holds no other route. The pin is
    // exact: any further grant fails here first.
    let (name, abilities, caps) = pack_and_read("images");
    assert_eq!(name, "images");
    assert_eq!(abilities, vec!["images.MainAbility".to_string()]);
    assert_eq!(
        caps,
        vec!["nexus.permission.WINDOW".to_string(), "nexus.permission.FILES".to_string()]
    );
}

#[test]
fn stash_bundle_packs_as_filemanager_with_files_cap() {
    // The filemanager role (RFC-0073/TASK-0291): stash packs with FILES
    // because its bundle_type ceiling allows it.
    let (name, abilities, caps) = pack_and_read("stash");
    assert_eq!(name, "stash");
    assert_eq!(abilities, vec!["stash.MainAbility".to_string()]);
    assert!(caps.contains(&"nexus.permission.FILES".to_string()), "caps: {caps:?}");
}

#[test]
fn test_reject_files_cap_for_plain_app_bundle_type() {
    // Privilege ceiling: a plain `app` may not ship FILES — pack fails closed.
    let tmp = tempfile::tempdir().expect("tempdir");
    let toml = tmp.path().join("manifest.toml");
    std::fs::write(
        &toml,
        r#"name = "rogue"
version = "0.1.0"
min_sdk = "1.0.0"
bundle_type = "app"
abilities = ["rogue.MainAbility"]
caps = ["nexus.permission.FILES"]
"#,
    )
    .expect("write manifest");
    let payload = tmp.path().join("placeholder.elf");
    std::fs::write(
        &payload,
        &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
    )
    .expect("write payload");
    let out = tmp.path().join("rogue.nxb");

    let status = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
        .arg("--toml")
        .arg(&toml)
        .arg(&payload)
        .arg(&out)
        .status()
        .expect("run nxb-pack");
    assert!(!status.success(), "FILES on bundle_type=app must fail the pack");
}

#[test]
fn test_reject_screencap_cap_outside_shell_and_settings() {
    // Privilege ceiling (TASK-0068): reading the screen is the shell's and settings' alone.
    for bundle_type in ["app", "filemanager", "greeter"] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let toml = tmp.path().join("manifest.toml");
        std::fs::write(
            &toml,
            format!(
                "name = \"rogue\"\nversion = \"0.1.0\"\nmin_sdk = \"1.0.0\"\n\
                 bundle_type = \"{bundle_type}\"\nabilities = [\"rogue.MainAbility\"]\n\
                 caps = [\"nexus.permission.SCREENCAP\"]\n"
            ),
        )
        .expect("write manifest");
        let payload = tmp.path().join("placeholder.elf");
        std::fs::write(
            &payload,
            &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
        )
        .expect("write payload");
        let out = tmp.path().join("rogue.nxb");
        let status = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
            .arg("--toml")
            .arg(&toml)
            .arg(&payload)
            .arg(&out)
            .status()
            .expect("run nxb-pack");
        assert!(!status.success(), "SCREENCAP on bundle_type={bundle_type} must fail the pack");
    }
}

#[test]
fn test_reject_network_cap_outside_shell_and_settings() {
    // Privilege ceiling (TASK-0139, ADR-0111): the interface's level names the MAC — Settings'
    // page and the shell's connection dropdown read it, no other bundle type.
    for bundle_type in ["app", "filemanager", "greeter"] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let toml = tmp.path().join("manifest.toml");
        std::fs::write(
            &toml,
            format!(
                "name = \"rogue\"\nversion = \"0.1.0\"\nmin_sdk = \"1.0.0\"\n\
                 bundle_type = \"{bundle_type}\"\nabilities = [\"rogue.MainAbility\"]\n\
                 caps = [\"nexus.permission.NETWORK\"]\n"
            ),
        )
        .expect("write manifest");
        let payload = tmp.path().join("placeholder.elf");
        std::fs::write(
            &payload,
            &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
        )
        .expect("write payload");
        let out = tmp.path().join("rogue.nxb");
        let status = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
            .arg("--toml")
            .arg(&toml)
            .arg(&payload)
            .arg(&out)
            .status()
            .expect("run nxb-pack");
        assert!(!status.success(), "NETWORK on bundle_type={bundle_type} must fail the pack");
    }
}

#[test]
fn test_reject_network_status_cap_outside_the_greeter() {
    // Privilege ceiling (TASK-0139 P3): the status-only right is the lock screen's. No other
    // bundle type ships it — not Settings and not the shell either, which hold NETWORK: the two
    // rights share the child's slots (nexus-sdk-routes) and no bundle may hold both.
    let pack = |bundle_type: &str, caps: &str| {
        let tmp = tempfile::tempdir().expect("tempdir");
        let toml = tmp.path().join("manifest.toml");
        std::fs::write(
            &toml,
            format!(
                "name = \"rogue\"\nversion = \"0.1.0\"\nmin_sdk = \"1.0.0\"\n\
                 bundle_type = \"{bundle_type}\"\nabilities = [\"rogue.MainAbility\"]\n\
                 caps = [{caps}]\n"
            ),
        )
        .expect("write manifest");
        let payload = tmp.path().join("placeholder.elf");
        std::fs::write(
            &payload,
            &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
        )
        .expect("write payload");
        let out = tmp.path().join("rogue.nxb");
        Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
            .arg("--toml")
            .arg(&toml)
            .arg(&payload)
            .arg(&out)
            .status()
            .expect("run nxb-pack")
            .success()
    };
    const STATUS: &str = "\"nexus.permission.NETWORK_STATUS\"";
    for bundle_type in ["app", "filemanager", "ime", "shell", "settings"] {
        assert!(!pack(bundle_type, STATUS), "NETWORK_STATUS on {bundle_type} must fail the pack");
    }
    // The greeter may hold it — and never the full right beside it.
    assert!(pack("greeter", STATUS), "the greeter's own right packs");
    let both = format!("{STATUS}, \"nexus.permission.NETWORK\"");
    for bundle_type in ["greeter", "shell", "settings"] {
        assert!(!pack(bundle_type, &both), "both network rights on {bundle_type} must fail");
    }
}

#[test]
fn test_reject_vault_cap_outside_greeter_and_settings() {
    // Privilege ceiling (RFC-0138): a login password is typed at the greeter and in Settings; no
    // other bundle type reaches the vault, not even the shell.
    for bundle_type in ["app", "filemanager", "ime", "shell"] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let toml = tmp.path().join("manifest.toml");
        std::fs::write(
            &toml,
            format!(
                "name = \"rogue\"\nversion = \"0.1.0\"\nmin_sdk = \"1.0.0\"\n\
                 bundle_type = \"{bundle_type}\"\nabilities = [\"rogue.MainAbility\"]\n\
                 caps = [\"nexus.permission.VAULT\"]\n"
            ),
        )
        .expect("write manifest");
        let payload = tmp.path().join("placeholder.elf");
        std::fs::write(
            &payload,
            &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
        )
        .expect("write payload");
        let out = tmp.path().join("rogue.nxb");
        let status = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
            .arg("--toml")
            .arg(&toml)
            .arg(&payload)
            .arg(&out)
            .status()
            .expect("run nxb-pack");
        assert!(!status.success(), "VAULT on bundle_type={bundle_type} must fail the pack");
    }
}

#[test]
fn test_reject_stream_class_without_a_grant() {
    // RFC-0113 §8: the `stream` input class is declared and refused for every bundle type until
    // its phase lands — no manifest can ship it.
    for bundle_type in ["app", "shell", "settings", "filemanager", "ime", "greeter"] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let toml = tmp.path().join("manifest.toml");
        std::fs::write(
            &toml,
            format!(
                "name = \"painter\"\nversion = \"0.1.0\"\nmin_sdk = \"1.0.0\"\n\
                 bundle_type = \"{bundle_type}\"\nabilities = [\"painter.MainAbility\"]\n\
                 caps = [\"nexus.permission.INPUT_STREAM\"]\n"
            ),
        )
        .expect("write manifest");
        let payload = tmp.path().join("placeholder.elf");
        std::fs::write(
            &payload,
            &exec_image::tiny::build_elf(&exec_image::tiny::print_and_exit(0, b"x\0")),
        )
        .expect("write payload");
        let out = tmp.path().join("painter.nxb");
        let run = Command::new(env!("CARGO_BIN_EXE_nxb-pack"))
            .arg("--toml")
            .arg(&toml)
            .arg(&payload)
            .arg(&out)
            .output()
            .expect("run nxb-pack");
        assert!(!run.status.success(), "INPUT_STREAM on bundle_type={bundle_type} must fail");
        let said = String::from_utf8_lossy(&run.stderr);
        assert!(said.contains("INPUT_STREAM"), "refused for the stream class: {said}");
        assert!(!out.exists(), "no bundle is written");
    }
}
