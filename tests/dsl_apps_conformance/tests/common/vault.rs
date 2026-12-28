// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The vault as app-host answers for it (`svc.vault.*`, `svc.session.login`; RFC-0138): one user, one
// password, made-up items, in the record shape of the device. It keeps the RULES a page meets —
// a wrong password, the wait after the fifth, a damaged record, an item nobody may see — and what
// it was asked, so a test can say what left the store. A password is never in `calls`, only that
// there was one.

use nexus_dsl_runtime::Value;

use super::wlan::record;

pub const WRONG: u32 = 1;
pub const WAIT: u32 = 2;
pub const NO_PASSWORD: u32 = 3;
pub const DAMAGED: u32 = 4;
pub const UNAVAILABLE: u32 = 5;
pub const DENIED: u32 = 6;
pub const LENGTH: u32 = 7;

/// Synthetic: what the user typed when the password was set, and another one.
pub const PASSWORD: &str = "gull-on-the-pier";
pub const NOT_IT: &str = "gull-on-the-mast";

/// Failures that cost no wait, and the first wait.
const FREE: u32 = 5;
const FIRST_WAIT: i64 = 30;

#[derive(Clone)]
pub struct Item {
    pub id: i64,
    pub kind: &'static str,
    pub label: &'static str,
    /// False: kept while nobody was logged in.
    pub can_show: bool,
    pub secret: &'static str,
}

pub const HARBOUR: Item =
    Item { id: 7, kind: "wlan", label: "Harbour", can_show: true, secret: "seagulls" };
pub const LIGHTHOUSE: Item = Item { id: 9, kind: "wlan", label: "Lighthouse", ..HARBOUR };
/// Kept before anybody had logged in.
pub const PIER: Item = Item { id: 4, label: "Old Pier", can_show: false, ..HARBOUR };

/// The vault, and sessiond as far as a login asks it.
pub struct Vault {
    pub password: Option<String>,
    pub items: Vec<Item>,
    pub failed: u32,
    pub wait: i64,
    pub damaged: bool,
    /// keystored does not answer.
    pub gone: bool,
    /// The secret on the clipboard.
    pub copied: Option<String>,
    /// Who logged in.
    pub session: Option<String>,
    /// `<service>.<method> <what it was about>`; a password reads as `***`, none as `-`.
    pub calls: Vec<String>,
}

impl Vault {
    /// No password, one item of each sort.
    pub fn new() -> Self {
        Self {
            password: None,
            items: vec![PIER, HARBOUR, LIGHTHOUSE],
            failed: 0,
            wait: 0,
            damaged: false,
            gone: false,
            copied: None,
            session: None,
            calls: Vec::new(),
        }
    }

    pub fn with_password() -> Self {
        Self { password: Some(PASSWORD.into()), ..Self::new() }
    }

    /// The wait is over; the app hears `VaultEvent::WaitOver` next.
    pub fn rest(&mut self) {
        self.wait = 0;
    }

    fn prove(&mut self, typed: &str) -> Result<(), u32> {
        if self.damaged {
            return Err(DAMAGED);
        }
        let Some(password) = &self.password else { return Err(NO_PASSWORD) };
        if typed.is_empty() || typed.len() > 128 {
            return Err(LENGTH);
        }
        if self.wait > 0 {
            return Err(WAIT);
        }
        if password == typed {
            self.failed = 0;
            return Ok(());
        }
        self.failed += 1;
        if self.failed >= FREE {
            self.wait = FIRST_WAIT << (self.failed - FREE);
        }
        Err(WRONG)
    }

    fn shown(&mut self, id: i64, typed: &str) -> Result<String, u32> {
        self.prove(typed)?;
        let item = self.items.iter().find(|item| item.id == id && item.can_show);
        item.map(|item| item.secret.to_string()).ok_or(DENIED)
    }

    fn set(&mut self, old: &str, new: &str) -> Result<(), u32> {
        if !new.is_empty() && !(6..=128).contains(&new.len()) {
            return Err(LENGTH);
        }
        if self.password.is_some() || !old.is_empty() || self.damaged {
            self.prove(old)?;
        } else if new.is_empty() {
            return Err(NO_PASSWORD);
        }
        self.password = (!new.is_empty()).then(|| new.to_string());
        Ok(())
    }

    /// The answer to a call of the vault or of a login; `None` = another service's.
    pub fn answer(
        &mut self,
        symbols: &[String],
        svc: &str,
        method: &str,
        args: &[Value],
    ) -> Option<Result<Value, u32>> {
        let text = |at: usize| match args.get(at) {
            Some(Value::Str(s)) => s.clone(),
            other => panic!("svc.{svc}.{method}: argument {at} is {other:?}"),
        };
        let int = |at: usize| match args.get(at) {
            Some(Value::Int(n)) => *n,
            other => panic!("svc.{svc}.{method}: argument {at} is {other:?}"),
        };
        let hidden = |s: &str| if s.is_empty() { "-" } else { "***" };
        let about = match (svc, method) {
            ("vault", "state") => text(0),
            ("vault", "list") => String::new(),
            ("vault", "reveal" | "copy") => format!("{} {}", int(0), hidden(&text(1))),
            ("vault", "remove") => format!("{} {}", int(0), text(1)),
            ("vault", "setPassword") => format!("{} {}", hidden(&text(0)), hidden(&text(1))),
            ("session", "login") => format!("{} {}", text(0), hidden(&text(1))),
            _ => return None,
        };
        self.calls.push(format!("{svc}.{method} {about}").trim_end().to_string());
        if self.gone {
            return Some(Err(UNAVAILABLE));
        }
        let done = Value::Bool(true);
        Some(match (svc, method) {
            ("vault", "state") => Ok(record(
                symbols,
                &[
                    ("set", Value::Bool(self.password.is_some() && !self.damaged)),
                    ("wait", Value::Int(self.wait)),
                    ("damaged", Value::Bool(self.damaged)),
                ],
            )),
            ("vault", "list") => {
                let rows = self.items.iter().map(|item| {
                    record(
                        symbols,
                        &[
                            ("id", Value::Int(item.id)),
                            ("kind", Value::Str(item.kind.into())),
                            ("label", Value::Str(item.label.into())),
                            ("canShow", Value::Bool(item.can_show)),
                            ("hasSecret", Value::Bool(!item.secret.is_empty())),
                        ],
                    )
                });
                Ok(Value::List(rows.collect()))
            }
            ("vault", "reveal") => self.shown(int(0), &text(1)).map(Value::Str),
            ("vault", "copy") => self.shown(int(0), &text(1)).map(|secret| {
                self.copied = Some(secret);
                done
            }),
            ("vault", "remove") => {
                self.items.retain(|item| item.id != int(0));
                Ok(done)
            }
            ("vault", "setPassword") => self.set(&text(0), &text(1)).map(|()| done),
            _ => {
                let (user, typed) = (text(0), text(1));
                let proof = if self.password.is_none() && !self.damaged {
                    Ok(())
                } else if typed.is_empty() && !self.damaged {
                    Err(WRONG)
                } else {
                    self.prove(&typed)
                };
                proof.map(|()| {
                    self.session = Some(user);
                    done
                })
            }
        })
    }
}
