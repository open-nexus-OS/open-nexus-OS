// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0138 part 2: a store field a `secure` text field binds is never `@persist` — what was
//! typed into a password field must not reach the app's record on disk. The rule is read from
//! every app's sources: the fields declared `@persist`, and the `value: $state.<field>` of every
//! `TextField` that has a `secure` property (also one that toggles it: the eye of a passphrase
//! field). The runtime refuses to write such a field as well (`persist_snapshot`); this is the
//! gate that says so before an app ships.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn apps_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../userspace/apps")
}

fn nx_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            nx_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "nx") {
            out.push(path);
        }
    }
}

/// A source without its `//` comments.
fn code(source: &str) -> String {
    source.lines().map(|line| line.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

fn ident(text: &str) -> &str {
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(text.len());
    &text[..end]
}

/// The fields a source declares `@persist`: `name: Type = default @persist`.
fn persisted(source: &str) -> BTreeSet<String> {
    code(source)
        .lines()
        .filter(|line| line.contains("@persist"))
        .filter_map(|line| line.split(':').next())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && ident(name) == name)
        .collect()
}

/// The store fields the `secure` text fields of a source bind.
fn secure_bindings(source: &str) -> BTreeSet<String> {
    let code = code(source);
    let mut found = BTreeSet::new();
    let mut rest = code.as_str();
    while let Some(at) = rest.find("TextField") {
        rest = &rest[at + "TextField".len()..];
        let Some(open) = rest.find('{') else { break };
        if !rest[..open].trim().is_empty() {
            continue;
        }
        let mut depth = 0usize;
        let mut end = rest.len();
        for (i, c) in rest[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &rest[open + 1..end];
        let secure = body
            .split("secure:")
            .nth(1)
            .is_some_and(|value| !value.trim_start().starts_with("false"));
        if secure {
            for value in body.split("value:").skip(1) {
                if let Some(field) = value.trim_start().strip_prefix("$state.") {
                    found.insert(ident(field).to_string());
                }
            }
        }
        rest = &rest[end..];
    }
    found
}

/// The secure-bound fields of an app that are persisted, and how many secure bindings it has.
fn offenders(sources: &[String]) -> (Vec<String>, usize) {
    let persisted: BTreeSet<String> = sources.iter().flat_map(|s| persisted(s)).collect();
    let bound: BTreeSet<String> = sources.iter().flat_map(|s| secure_bindings(s)).collect();
    (bound.intersection(&persisted).cloned().collect(), bound.len())
}

#[test]
fn no_app_persists_what_a_secure_field_binds() {
    let mut apps: Vec<PathBuf> = std::fs::read_dir(apps_dir())
        .expect("the apps directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    apps.sort();
    let mut secure_fields = 0;
    for app in &apps {
        let mut files = Vec::new();
        nx_files(app, &mut files);
        let sources: Vec<String> =
            files.iter().map(|f| std::fs::read_to_string(f).expect("a readable source")).collect();
        let (bad, bound) = offenders(&sources);
        assert!(
            bad.is_empty(),
            "{}: a secure text field binds {bad:?}, which is @persist",
            app.file_name().unwrap_or_default().to_string_lossy()
        );
        secure_fields += bound;
    }
    assert!(secure_fields >= 2, "the scan found {secure_fields} secure bindings in all apps");
}

#[test]
fn test_reject_persist_on_a_secure_binding() {
    let store = "Store S {\n    secret: Str = \"\" @persist,\n    note: Str = \"\" @persist,\n\
                 passphrase: Str = \"\" @persist, // kept\n    plain: Str = \"\",\n}\n";
    let page = "Page P {\n    Stack {\n        TextField {\n            value: $state.secret,\n\
                secure: true,\n        }\n\
                TextField { value: $state.passphrase, secure: !$state.show }\n\
                TextField { value: $state.note }\n\
                TextField { value: $state.plain, secure: true }\n\
                TextField { value: $state.note, secure: false }\n    }\n}\n";
    let (bad, bound) = offenders(&[store.to_string(), page.to_string()]);
    assert_eq!(bad, ["passphrase", "secret"], "both secure bindings are persisted");
    assert_eq!(bound, 3, "`plain` is bound too and is not persisted");
    // A comment is no declaration, and a field that is never secure may be persisted.
    let commented =
        "Store S {\n    // secret: Str = \"\" @persist,\n    note: Str = \"\" @persist,\n}\n";
    assert!(offenders(&[commented.to_string(), page.to_string()]).0.is_empty());
}
