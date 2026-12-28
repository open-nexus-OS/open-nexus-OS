// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Settings' passwords page and the eye on a network's page (RFC-0138 part 2), against the fake vault
// (`common/vault.rs`). Pinned here: the page draws what the vault said and says when it said
// nothing; what cannot work is off; every typed password and every shown secret leaves the store
// in every arm — answered, refused, closed, left, and when the answer comes after the user is gone.
//
// The passwords, items and networks are made up.

#[path = "settings_passwords/app.rs"]
mod app;
mod common;

use app::{App, LANE_AT};
use common::vault::{self, Item, Vault, HARBOUR, LIGHTHOUSE, NOT_IT, PASSWORD, PIER};
use nexus_dsl_runtime::Value;

const LOGIN: &str = "Login password";
const OLD: &str = "Current password";
const NEW: &str = "New password";
const AGAIN: &str = "New password again";
/// Synthetic: the password that takes the place of the first one.
const NEXT: &str = "tern-on-the-buoy";
const STRANGE: Item = Item { id: 11, kind: "", label: "Sextant", ..HARBOUR };

/// The controls of a kept item, left to right.
const EYE: usize = 0;
const COPY: usize = 1;
const DELETE: usize = 2;

// ---- what the vault said ----------------------------------------------------------------

#[test]
fn the_page_lists_what_the_vault_keeps() {
    let mut vault = Vault::with_password();
    vault.items.push(STRANGE);
    let mut app = App::page(vault);
    assert_eq!(app.deeds(), Vec::<String>::new(), "a look needs no password");
    for line in ["Set", "Harbour", "Lighthouse", "Old Pier", "Wi-Fi", "Sextant", "Unknown kind"] {
        assert!(app.shows(line), "{line}: {:?}", app.texts());
    }
    assert!(app.shows("saved before anyone was logged in"));
    assert!(!app.shows("Set a login password to show it"));
    assert_eq!(app.controls("Harbour").len(), 3);
}

/// The app may come back on this page (`NavStore` is `@persist`): it asks at its start.
#[test]
fn the_vault_is_asked_at_the_start() {
    let mut app = App::start(Vault::with_password());
    // The state twice: `WaitOver` has an effect and no dispatcher, so the runtime starts it too.
    assert_eq!(app.calls(), ["vault.state", "vault.list", "vault.state"]);
}

/// "Nothing is kept" is only said when the vault said so.
#[test]
fn test_reject_a_list_that_did_not_come_as_an_empty_one() {
    let mut app = App::page(Vault { gone: true, ..Vault::with_password() });
    assert!(app.shows("The list is not available"), "{:?}", app.texts());
    assert!(app.shows("The password store does not answer right now."));
    assert!(!app.shows("No saved passwords") && !app.shows("Not set"));
    app.tap_text("Set login password");
    assert_eq!(app.sheet(), "", "nothing is offered on a guess");

    let app = App::page(Vault { items: Vec::new(), ..Vault::new() });
    assert!(app.shows("No saved passwords") && app.shows("Not set"), "{:?}", app.texts());
}

#[test]
fn a_damaged_record_offers_nothing() {
    let mut app = App::page(Vault { damaged: true, ..Vault::with_password() });
    assert!(app.shows("Damaged"), "{:?}", app.texts());
    assert!(app.shows("The login password can no longer be read."));
    app.tap_text("Set login password");
    app.tap_control("Harbour", EYE);
    app.tap_control("Harbour", COPY);
    assert_eq!((app.sheet(), app.deeds().len()), (String::new(), 0));
    assert!(!app.shows("Set a login password to show it"), "that would not help");
}

// ---- the login password -----------------------------------------------------------------

#[test]
fn the_first_password_is_typed_twice_and_the_button_says_what_is_missing() {
    let mut app = App::page(Vault::new());
    app.tap_text("Set login password");
    assert!(app.shows("It protects the login and showing your passwords."), "{:?}", app.texts());
    assert!(app.field(OLD).is_none(), "there is no current one");
    app.type_into(NEW, "gull");
    app.tap_text("At least 6 characters");
    app.type_into(NEW, "-on-the-pier");
    app.tap_text("The passwords differ");
    app.type_into(AGAIN, NOT_IT);
    app.tap_text("The passwords differ");
    app.enter();
    assert!(app.deeds().is_empty(), "nothing but the whole form is sent");

    app.escape();
    app.holds_no_password();
    app.tap_text("Set login password");
    app.type_into(NEW, PASSWORD);
    app.type_into(AGAIN, PASSWORD);
    app.tap_text("Save");
    assert_eq!(app.deeds(), ["vault.setPassword - ***"]);
    assert_eq!(app.host.vault.password.as_deref(), Some(PASSWORD));
    assert_eq!(app.sheet(), "");
    app.holds_no_password();
    assert!(app.shows("Set") && app.shows("Change login password"), "{:?}", app.texts());
}

#[test]
fn test_reject_a_change_or_a_removal_with_a_wrong_password() {
    let mut app = App::page(Vault::with_password());
    app.tap_text("Change login password");
    app.tap_text("Current password missing");
    app.type_into(OLD, NOT_IT);
    app.type_into(NEW, NEXT);
    app.type_into(AGAIN, NEXT);
    app.tap_text("Save");
    assert!(app.shows("The password is wrong."), "{:?}", app.texts());
    assert_eq!((app.sheet().as_str(), app.host.vault.failed), ("change", 1));
    app.holds_no_password();
    app.type_into(OLD, PASSWORD);
    app.type_into(NEW, NEXT);
    app.type_into(AGAIN, NEXT);
    app.tap_text("Save");
    assert_eq!(app.host.vault.password.as_deref(), Some(NEXT));
    app.holds_no_password();

    app.tap_text("Remove login password");
    assert!(app.field(NEW).is_none());
    app.type_into(OLD, PASSWORD);
    app.tap_text("Remove");
    assert!(app.shows("The password is wrong.") && app.host.vault.password.is_some());
    app.holds_no_password();
    app.type_into(OLD, NEXT);
    app.tap_text("Remove");
    assert_eq!(app.host.vault.password, None);
    assert!(app.shows("Not set") && app.shows("Set a login password to show it"));
    app.holds_no_password();
}

// ---- showing, copying, deleting ---------------------------------------------------------

#[test]
fn the_eye_asks_and_the_secret_stands_in_its_row() {
    let mut app = App::page(Vault::with_password());
    app.tap_control("Harbour", EYE);
    assert!(app.shows("Enter your login password."), "{:?}", app.texts());
    app.type_into(LOGIN, NOT_IT);
    app.tap_text("Show");
    assert!(app.shows("The password is wrong."), "{:?}", app.texts());
    app.holds_nothing();
    app.type_into(LOGIN, PASSWORD);
    app.enter();
    assert_eq!(app.deeds(), ["vault.reveal 7 ***", "vault.reveal 7 ***"]);
    assert!(app.shows(HARBOUR.secret) && app.sheet().is_empty(), "{:?}", app.texts());
    app.holds_no_password();
    let (shown, row, next) =
        (app.at(HARBOUR.secret).1, app.at("Harbour").1, app.at("Lighthouse").1);
    assert!(row < shown && shown < next, "under its own row: {row} {shown} {next}");
    app.tap_control("Harbour", EYE);
    app.holds_nothing();
    app.tap_control("Harbour", EYE);
    assert_eq!(app.sheet(), "show", "showing it again asks again");
}

#[test]
fn test_reject_a_shown_secret_that_outlives_its_time_or_its_page() {
    let word = |s: &str| vec![Value::Str(s.into())];
    let ways: [(&str, &str, Vec<Value>); 7] = [
        ("VaultEvent", "ShownExpired", Vec::new()),
        ("NavEvent", "Back", Vec::new()),
        ("NavEvent", "GoOverview", Vec::new()),
        ("NavEvent", "SearchMode", Vec::new()),
        ("NavEvent", "EnterSearch", Vec::new()),
        ("NavEvent", "Goto", word("accounts")),
        ("WindowEvent", "WinMenuPick", word("sound")),
    ];
    for (event, case, payload) in ways {
        let mut app = App::page(Vault::with_password());
        app.tap_control("Harbour", EYE);
        app.type_into(LOGIN, PASSWORD);
        app.enter();
        assert!(app.shows(HARBOUR.secret), "{case}");
        app.send(event, case, payload);
        app.holds_nothing();
    }
}

#[test]
fn a_typed_password_leaves_with_the_sheet_and_with_the_page() {
    for which in [EYE, COPY] {
        for leave in [
            App::escape,
            |app: &mut App| app.tap_text("Cancel"),
            |app: &mut App| app.send("NavEvent", "Back", Vec::new()),
        ] {
            let mut app = App::page(Vault::with_password());
            app.tap_control("Harbour", which);
            app.type_into(LOGIN, PASSWORD);
            assert_eq!(app.held("PasswordsStore", "pwSecret"), PASSWORD);
            leave(&mut app);
            app.holds_nothing();
            assert!(app.sheet().is_empty() && app.deeds().is_empty());
        }
    }
}

/// The secret goes to the clipboard and to no store.
#[test]
fn a_copy_never_brings_the_secret_here() {
    let mut app = App::page(Vault::with_password());
    app.tap_control("Lighthouse", COPY);
    app.type_into(LOGIN, NOT_IT);
    app.enter();
    assert!(app.shows("The password is wrong.") && app.host.vault.copied.is_none());
    app.type_into(LOGIN, PASSWORD);
    app.tap_text("Copy");
    assert_eq!(app.deeds(), ["vault.copy 9 ***", "vault.copy 9 ***"]);
    assert_eq!(app.host.vault.copied.as_deref(), Some(LIGHTHOUSE.secret));
    assert!(app.shows("On the clipboard for one minute"), "{:?}", app.texts());
    app.holds_nothing();
    app.send("NavEvent", "Back", Vec::new());
    app.tap_text("Passwords");
    assert!(!app.shows("On the clipboard for one minute"));
}

/// A device takes its time over a password: whoever closed the sheet or left does not get the
/// answer, and it does not land on the next item either.
#[test]
fn test_reject_a_secret_that_comes_too_late() {
    let leave: [fn(&mut App); 3] = [
        App::escape,
        |app| app.send("NavEvent", "Back", Vec::new()),
        |app| {
            app.escape();
            app.tap_control("Lighthouse", EYE);
        },
    ];
    for leave in leave {
        let mut app = App::page(Vault::with_password());
        app.host.hold = true;
        app.tap_control("Harbour", EYE);
        app.type_into(LOGIN, PASSWORD);
        app.enter();
        assert_eq!(app.host.held.len(), 1);
        assert!(!app.focuses(LOGIN), "nothing is typed or sent while the vault works");
        app.enter();
        app.tap_text("Show");
        assert_eq!(app.host.held.len(), 1, "one attempt, not two");
        leave(&mut app);
        app.answers_arrive();
        app.holds_nothing();
    }
    // Who waited gets it.
    let mut app = App::page(Vault::with_password());
    app.host.hold = true;
    app.tap_control("Harbour", EYE);
    app.type_into(LOGIN, PASSWORD);
    app.enter();
    app.answers_arrive();
    assert!(app.shows(HARBOUR.secret), "{:?}", app.texts());
    app.holds_no_password();
}

#[test]
fn the_wait_is_said_once_and_ends_with_its_event() {
    let mut app = App::page(Vault::with_password());
    app.tap_control("Harbour", EYE);
    for _ in 0..5 {
        app.type_into(LOGIN, NOT_IT);
        app.enter();
    }
    let line = "Too many attempts. The next one is in 30 seconds.";
    assert!(app.shows(line) && !app.shows("The password is wrong."), "{:?}", app.texts());
    assert!(!app.focuses(LOGIN), "the field is off");
    app.deeds();
    app.tap_text("Show");
    assert!(app.deeds().is_empty());
    // The same wait holds for every sheet.
    app.escape();
    app.tap_text("Change login password");
    assert!(app.shows(line) && !app.focuses(OLD), "{:?}", app.texts());
    app.escape();
    app.tap_control("Harbour", EYE);
    app.host.vault.rest();
    app.send("VaultEvent", "WaitOver", Vec::new());
    assert!(!app.shows(line), "{:?}", app.texts());
    app.type_into(LOGIN, PASSWORD);
    app.enter();
    assert!(app.shows(HARBOUR.secret));

    app.host.vault.wait = 3541;
    app.tap_control("Lighthouse", COPY);
    assert!(app.shows("Too many attempts. The next one is in 60 minutes."), "{:?}", app.texts());
}

#[test]
fn test_reject_showing_without_a_password_or_an_owner() {
    let mut app = App::page(Vault::new());
    assert!(app.shows("Set a login password to show it"), "{:?}", app.texts());
    for which in [EYE, COPY] {
        app.tap_control("Harbour", which);
        assert_eq!(app.sheet(), "", "off without a login password");
    }
    let (button, row) = (app.at("Set"), app.at("Old Pier").1);
    assert!(button.1 > row, "the hint's own button");
    app.tap(button);
    assert_eq!(app.sheet(), "set");

    let mut app = App::page(Vault::with_password());
    for which in [EYE, COPY] {
        app.tap_control(PIER.label, which);
        assert_eq!(app.sheet(), "", "kept while nobody was logged in");
    }
    let mut app =
        App::page(Vault { items: vec![Item { secret: "", ..HARBOUR }], ..Vault::with_password() });
    app.tap_control("Harbour", EYE);
    assert_eq!(app.sheet(), "", "there is nothing to show");
}

#[test]
fn a_delete_asks_once_and_works_without_a_password() {
    let mut vault = Vault::new();
    vault.items.push(STRANGE);
    let mut app = App::page(vault);
    app.tap_control("Sextant", DELETE);
    assert_eq!(app.sheet(), "", "nobody to ask for a kind this version does not know");
    app.tap_control("Harbour", DELETE);
    assert!(app.shows("Delete password?") && app.shows("“Harbour” will be forgotten."));
    app.tap_text("Cancel");
    assert!(app.deeds().is_empty() && app.sheet().is_empty());
    app.tap_control("Harbour", DELETE);
    app.tap_text("Delete");
    assert_eq!(app.deeds(), ["vault.remove 7 wlan"]);
    assert!(!app.shows("Harbour") && app.shows("Lighthouse"), "{:?}", app.texts());

    app.tap_control("Lighthouse", DELETE);
    app.host.vault.gone = true;
    app.tap_text("Delete");
    assert!(app.shows("The password store does not answer right now."), "{:?}", app.texts());
}

/// Every code of `svc.vault` has its words in the sheet.
#[test]
fn test_reject_a_refusal_that_is_not_said() {
    for (code, words) in [
        (vault::WRONG, "The password is wrong."),
        (vault::WAIT, "Too many attempts. Please wait a moment."),
        (vault::NO_PASSWORD, "No login password is set."),
        (vault::DAMAGED, "The login password can no longer be read."),
        (vault::UNAVAILABLE, "The password store does not answer right now."),
        (vault::DENIED, "This password cannot be shown."),
        (vault::LENGTH, "The length does not fit: 6 to 128 characters."),
        (99, "That did not work."),
    ] {
        let mut app = App::page(Vault::with_password());
        app.host.hold = true;
        app.tap_control("Harbour", EYE);
        app.type_into(LOGIN, PASSWORD);
        app.enter();
        app.host.held[0].1 = Err(code);
        app.answers_arrive();
        assert!(app.shows(words), "{code}: {:?}", app.texts());
        app.holds_nothing();

        app.escape();
        app.tap_text("Remove login password");
        app.type_into(OLD, PASSWORD);
        app.tap_text("Remove");
        app.host.held[0].1 = Err(code);
        app.answers_arrive();
        assert!(app.shows(words), "{code}: {:?}", app.texts());
        app.holds_nothing();
    }
}

/// What survives the app (`@persist`) carries neither a password nor a secret.
#[test]
fn test_reject_a_password_in_the_persisted_state() {
    let has = |app: &App, text: &str| {
        let bytes = app.view.runtime().persist_snapshot().expect("Settings persists its place");
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    };
    let mut app = App::page(Vault::with_password());
    assert!(has(&app, "passwords"), "the page itself is remembered");
    app.tap_control("Harbour", EYE);
    app.type_into(LOGIN, PASSWORD);
    assert!(!has(&app, PASSWORD));
    app.enter();
    assert!(app.shows(HARBOUR.secret) && !has(&app, HARBOUR.secret));
    app.tap_text("Change login password");
    app.type_into(OLD, PASSWORD);
    app.type_into(NEW, NEXT);
    assert!(!has(&app, PASSWORD) && !has(&app, NEXT));
}

// ---- a network's page and the search ----------------------------------------------------

#[test]
fn a_networks_eye_opens_the_same_sheet_for_its_item() {
    let mut app = App::network(Vault::with_password());
    app.tap_control("Password", EYE);
    assert!(app.shows("Enter your login password."), "{:?}", app.texts());
    app.type_into(LOGIN, PASSWORD);
    app.enter();
    assert_eq!(app.deeds(), ["vault.reveal 9 ***"], "the item with this network's name");
    assert!(app.shows(LIGHTHOUSE.secret), "{:?}", app.texts());
    app.holds_no_password();
    app.send("NavEvent", "Back", Vec::new());
    app.holds_nothing();
}

#[test]
fn test_reject_a_networks_eye_without_a_password_or_an_item() {
    let mut app = App::network(Vault::new());
    app.tap_control("Password", EYE);
    assert_eq!(app.sheet(), "");
    assert!(app.shows("Set a login password to show it"), "{:?}", app.texts());
    app.tap_text("Passwords");
    assert!(app.shows("Not set") && app.shows("Harbour"), "its page: {:?}", app.texts());

    let early = Item { can_show: false, ..LIGHTHOUSE };
    let mut app = App::network(Vault { items: vec![early], ..Vault::with_password() });
    app.tap_control("Password", EYE);
    assert_eq!(app.sheet(), "");
    assert!(app.shows("saved before anyone was logged in"), "{:?}", app.texts());

    let app = App::network(Vault { items: vec![HARBOUR], ..Vault::with_password() });
    assert!(app.controls("Password").is_empty(), "another network's item is not offered");
}

/// A network that was just kept can be shown without leaving its page first.
#[test]
fn a_kept_network_brings_its_item() {
    let mut app = App::network(Vault { items: Vec::new(), ..Vault::with_password() });
    app.host.vault.items.push(LIGHTHOUSE);
    app.send("WlanWishEvent", "WlanTaken", vec![Value::Bool(true)]);
    app.tap_control("Password", EYE);
    assert_eq!(app.sheet(), "show");
}

// ---- the window -------------------------------------------------------------------------

/// The lane's way, in the window it opens, from the page of the network its user just joined: the
/// points of `proof-manifest/scenarios/targets.toml` hit what they name without scrolling, and
/// every text is typed without another press. A wrong password first, as in the lane.
#[test]
fn the_injectors_points_lead_to_a_shown_secret() {
    let mut app = App::lane(Vault { items: vec![HARBOUR], ..Vault::new() }, None);
    app.show_network();
    let press = |app: &mut App, name: &str| {
        let (x, y) = common::inject_point(name);
        app.tap((x - LANE_AT.0, y - LANE_AT.1));
    };
    // The window is too narrow for a standing sidebar: it lies over the page until a press on the
    // page puts it away. That press does nothing else.
    press(&mut app, "settings_sidebar");
    press(&mut app, "settings_privacy");
    press(&mut app, "settings_page");
    let page = app.texts();
    assert!(!page.iter().any(|t| t == "Displays"), "the sidebar is away: {page:?}");
    press(&mut app, "settings_page");
    assert_eq!(app.texts(), page);
    press(&mut app, "settings_passwords_row");
    press(&mut app, "settings_password_set");
    assert_eq!(app.sheet(), "set", "{:?}", app.texts());
    assert!(app.view.autofocus_box().is_some(), "{:?}", app.view.text_focus());
    app.type_into(NEW, PASSWORD);
    press(&mut app, "settings_password_again");
    app.type_into(AGAIN, PASSWORD);
    press(&mut app, "settings_password_save");
    assert_eq!(app.host.vault.password.as_deref(), Some(PASSWORD), "{:?}", app.texts());
    press(&mut app, "settings_password_eye");
    assert!(app.view.autofocus_box().is_some(), "typed without another press");
    app.type_into(LOGIN, NOT_IT);
    // While the vault derives, the field is off and has no keyboard; the refusal brings it back.
    app.host.hold = true;
    app.enter();
    assert_eq!((app.view.text_focus(), app.view.autofocus_box()), (None, None));
    app.host.hold = false;
    app.answers_arrive();
    assert!(app.shows("The password is wrong."), "{:?}", app.texts());
    assert!(app.view.autofocus_box().is_some(), "the next try is typed without a press too");
    app.type_into(LOGIN, PASSWORD);
    app.enter();
    assert!(app.shows(HARBOUR.secret), "{:?}", app.texts());
    app.at(HARBOUR.secret);
}

/// A text is one line: a longer one would end in an ellipsis, in a sheet that says why.
#[test]
fn every_line_fits_in_every_language() {
    let word = |s: &str| Value::Str(s.into());
    /// The longest passphrase a network takes.
    const LONGEST: &str = "wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww";
    let ask = |which: &str| vec![word(which), Value::Int(7), word("wlan"), word("Harbour")];
    assert_eq!(LONGEST.len(), 63);
    for tag in ["en", "de", "ja", "ko", "zh"] {
        let item = Item { secret: LONGEST, ..HARBOUR };
        let mut app = App::lane(Vault { items: vec![item, PIER], ..Vault::new() }, Some(tag));
        let before = app.cut_texts();
        let mut cut = Vec::new();
        let mut look = |app: &App| {
            cut.extend(app.cut_texts().into_iter().filter(|text| !before.contains(text)));
        };
        app.send("PasswordsEvent", "PwOpen", Vec::new());
        look(&app);
        app.send("LoginEvent", "LoginAsk", vec![word("set")]);
        look(&app);
        app.host.vault.password = Some(PASSWORD.into());
        app.send("VaultSaysEvent", "VaultCheck", Vec::new());
        for sheet in ["change", "remove"] {
            app.send("LoginEvent", "LoginAsk", vec![word(sheet)]);
            look(&app);
        }
        app.send("LoginEvent", "LoginClose", Vec::new());
        for sheet in ["show", "copy", "delete"] {
            app.send("PasswordsEvent", "PwAsk", ask(sheet));
            look(&app);
        }
        for code in 1..=8 {
            app.send("PasswordsEvent", "PwAsk", ask("show"));
            app.send("PasswordsEvent", "PwRefused", vec![Value::Int(code)]);
            look(&app);
        }
        for wait in [30, 3600] {
            app.host.vault.wait = wait;
            app.send("VaultSaysEvent", "VaultCheck", Vec::new());
            look(&app);
        }
        app.host.vault.rest();
        app.send("PasswordsEvent", "PwAsk", ask("show"));
        app.send("PasswordsEvent", "PwRevealed", vec![word(LONGEST)]);
        look(&app);
        cut.sort();
        cut.dedup();
        assert!(cut.is_empty(), "{tag}: {cut:?}");
    }
}

#[test]
fn the_search_finds_the_page() {
    let mut app = App::start(Vault::with_password());
    app.send("NavEvent", "EnterSearch", Vec::new());
    app.send("SectionSearchEvent", "SectionsFilter", vec![Value::Str("password".into())]);
    let hits = app.view.runtime().field("SectionSearchStore", "hitIds").cloned();
    assert_eq!(hits, Some(Value::List(vec![Value::Str("passwords".into())])));
    app.send("PasswordsEvent", "PwFound", Vec::new());
    assert!(app.shows("Login password") && app.shows("Harbour"), "{:?}", app.texts());
}
