// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The `time.server` setting (RFC-0131): empty, an address or a name, an optional port; every
//! malformed form refused before anything uses it.

use time_sync::server::{parse, BadServer, Host, Server, DEFAULT_SERVER, NTP_PORT};

#[test]
fn an_empty_setting_names_no_server() {
    assert_eq!(parse(""), Ok(None));
}

#[test]
fn an_address_or_a_name_with_or_without_a_port() {
    assert_eq!(
        parse("10.0.2.2:12300"),
        Ok(Some(Server { host: Host::Addr([10, 0, 2, 2]), port: 12300 }))
    );
    assert_eq!(
        parse("192.168.1.1"),
        Ok(Some(Server { host: Host::Addr([192, 168, 1, 1]), port: NTP_PORT }))
    );
    assert_eq!(
        parse("time.example.test"),
        Ok(Some(Server { host: Host::Name("time.example.test"), port: NTP_PORT }))
    );
    assert_eq!(parse(DEFAULT_SERVER).map(|s| s.map(|s| s.port)), Ok(Some(NTP_PORT)));
}

#[test]
fn test_reject_time_server_malformed() {
    let long = "a".repeat(260);
    for (setting, why) in [
        (long.as_str(), BadServer::TooLong),
        ("10.0.2.2:", BadServer::Port),
        ("10.0.2.2:0", BadServer::Port),
        ("10.0.2.2:65536", BadServer::Port),
        ("10.0.2.2:12a", BadServer::Port),
        ("-bad.test", BadServer::Name),
        ("bad-.test", BadServer::Name),
        ("a..b", BadServer::Name),
        ("has space.test", BadServer::Name),
        ("256.1.1.1", BadServer::Name),
        ("01.2.3.4", BadServer::Name),
        ("1.2.3", BadServer::Name),
        ("[::1]:123", BadServer::Name),
    ] {
        assert_eq!(parse(setting), Err(why), "{setting}");
    }
    let label = "a".repeat(64);
    assert_eq!(parse(&format!("{label}.test")), Err(BadServer::Name), "a label of 64");
}
