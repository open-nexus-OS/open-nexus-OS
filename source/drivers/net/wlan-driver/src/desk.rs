// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The desk: the user's settings, the control that chooses, the station that joins, and the
//! questions between them. A chip's driver tells it what the air brought ([`Mind::handle`]) and
//! carries out the actions; the process around it brings the settings and the answers, and takes
//! the next question, the lines and the word that the record moved.
//!
//! INVARIANTS:
//! - The radio is off until the stack says that it is on and the settings said what is wanted.
//! - One question is out at a time. The key of a network is asked for when it is to be joined, goes
//!   into that join and is kept nowhere else; what nobody waits for any more is wiped.
//! - No line names a network, an address or a byte of a frame.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_wire::settingsd::networks::{KEY_JOIN, KEY_NETWORKS};
use nexus_wlan::addr::Addr;
use nexus_wlan::control::{self, Command, Control, Profile, Want};
use nexus_wlan::crypto::Secret;
use nexus_wlan::record::{Failure, Record};
use nexus_wlan::regulatory::{Band, Gate};
use nexus_wlan::scan::Security;
use nexus_wlan::secret::Use;
use nexus_wlan::station::{Action, Event, Join, Loss, Mind, Outcome, Station};

use crate::asks::{Answer, Ask};

const MILLISECOND: u64 = 1_000_000;

/// A network about to be joined, while what the join needs is fetched.
struct Fetching {
    profile: Profile,
    /// What the vault holds for it: the key of WPA2, the point of WPA3, or both.
    key: Option<Use>,
    seed: Option<Secret<32>>,
}

/// The join in work, for its lines.
struct Attempt {
    began: u64,
    security: Security,
    said: bool,
}

/// The scan that runs.
struct Scan {
    began: u64,
    stops: usize,
    /// It is a look for the network that was lost.
    look: bool,
}

/// The way back to a network that was lost (RFC-0136, "The look"), for its lines.
struct Lost {
    at: u64,
    /// Its first look was said.
    said: bool,
}

/// See the module.
pub struct Desk {
    /// The driver's name, in front of every line.
    name: &'static str,
    station: Station,
    control: Control,
    /// The radio's switch as the stack holds it.
    on: bool,
    want: Option<Want>,
    /// The networks the user keeps; `None` until the settings answered once.
    profiles: Option<Vec<Profile>>,
    /// The settings said that the networks moved.
    list_due: bool,
    /// Something of the above moved since the control was told.
    moved: bool,
    /// The user named the network again: another try.
    again: bool,
    fetching: Option<Fetching>,
    asked: Option<(Ask, u32)>,
    nonce: u32,
    actions: Vec<Action>,
    lines: Vec<String>,
    attempt: Option<Attempt>,
    scan: Option<Scan>,
    lost: Option<Lost>,
    /// The station is asked for a look: the scan it begins is one.
    looking: bool,
    /// The scan that just ended by itself was a look.
    looked: bool,
    /// The rules in force, for the lines.
    gate: Option<Gate>,
    /// The first address of a profile was set.
    addressed: bool,
    /// The record may differ from the one last told.
    stale: bool,
    told: u32,
}

impl Desk {
    #[must_use]
    pub fn new(name: &'static str, station: Station) -> Desk {
        Desk {
            name,
            station,
            control: Control::new(),
            on: false,
            want: None,
            profiles: None,
            list_due: false,
            moved: false,
            again: false,
            fetching: None,
            asked: None,
            nonce: 0,
            actions: Vec::new(),
            lines: Vec::new(),
            attempt: None,
            scan: None,
            lost: None,
            looking: false,
            looked: false,
            gate: None,
            addressed: false,
            stale: true,
            told: 0,
        }
    }

    // ---- what the settings and the stack say --------------------------------------------------

    /// The radio's switch, from the stack's word in the device ring. Off is at once, on waits for
    /// the settings.
    pub fn switch(&mut self, on: bool, now: u64) {
        if core::mem::replace(&mut self.on, on) == on {
            return;
        }
        self.moved = on;
        if on {
            return self.wish(now);
        }
        self.control(now, |control, out| control.wish(false, &[], Want::Auto, now, out));
    }

    /// The radio is to be on. While it is not, what listens and what sends may be without power.
    #[must_use]
    pub fn on(&self) -> bool {
        self.on
    }

    /// A setting below `net.wlan.`. `anew`: somebody set it just now, even to what it was; if not,
    /// it is the value as it stands.
    pub fn setting(&mut self, key: &str, value: &str, anew: bool, now: u64) {
        match key {
            KEY_JOIN => {
                let want = match value.parse() {
                    Ok(id) => Want::Network(id),
                    Err(_) => Want::Auto,
                };
                // Just saved, it is not in the list read last.
                let known = |id: u8| self.profiles.iter().flatten().any(|own| own.id == id);
                self.list_due |=
                    matches!(want, Want::Network(id) if !known(id)) && self.profiles.is_some();
                self.want = Some(want);
                self.again |= anew;
                self.moved = true;
            }
            // Its value is a counter; what moved is in the list.
            KEY_NETWORKS => self.list_due = true,
            _ => return,
        }
        self.wish(now);
    }

    /// Tells the control what the user wants, once all of it is known: a network that was just
    /// saved is named before the list with it is here.
    fn wish(&mut self, now: u64) {
        let listing = self.list_due || matches!(self.asked, Some((Ask::Networks, _)));
        let (true, true, false) = (self.on, self.moved, listing) else { return };
        let (Some(want), Some(profiles)) = (self.want, self.profiles.take()) else { return };
        self.moved = false;
        let again = core::mem::take(&mut self.again);
        self.control(now, |control, out| {
            control.wish(true, &profiles, want, now, out);
            if again {
                control.again(now, out);
            }
        });
        self.profiles = Some(profiles);
    }

    // ---- questions ----------------------------------------------------------------------------

    /// The next question and its number; it is out until [`Desk::answer`] or [`Desk::unanswered`].
    pub fn next_ask(&mut self) -> Option<(Ask, u32)> {
        if self.asked.is_some() {
            return None;
        }
        let ask = match &self.fetching {
            _ if core::mem::take(&mut self.list_due) => Ask::Networks,
            Some(fetching) if fetching.key.is_none() => Ask::Key(fetching.profile.item),
            Some(fetching) if fetching.seed.is_none() => Ask::Seed,
            _ => return None,
        };
        self.nonce = self.nonce.wrapping_add(1);
        self.asked = Some((ask, self.nonce));
        self.asked
    }

    /// A frame of the reply inbox; what is no answer to the question that is out is dropped.
    pub fn answer(&mut self, frame: &[u8], now: u64) {
        let Some((ask, nonce)) = self.asked else { return };
        if let Some(answer) = ask.decode(nonce, frame) {
            self.asked = None;
            self.answered(ask, answer, now);
        }
    }

    /// Who was asked is gone, or could not be asked. Nothing is out: nothing happens.
    pub fn unanswered(&mut self, now: u64) {
        if let Some((ask, _)) = self.asked.take() {
            self.answered(ask, ask.unanswered(), now);
        }
    }

    fn answered(&mut self, ask: Ask, answer: Answer, now: u64) {
        match answer {
            Answer::Networks(list) => {
                // Settings that cannot say what they keep leave a radio that still looks around:
                // the user can save a network again.
                self.profiles = Some(list.or(self.profiles.take()).unwrap_or_default());
                self.moved = true;
                self.wish(now);
            }
            Answer::Key(key) => {
                // For another key than the one wanted by now: it is wiped, that one is asked for.
                let wanted = |fetching: &Fetching| Ask::Key(fetching.profile.item) == ask;
                match (self.fetching.as_mut().filter(|fetching| wanted(fetching)), key) {
                    (Some(fetching), Some(key)) => fetching.key = Some(key),
                    (Some(fetching), None) => {
                        let id = fetching.profile.id;
                        self.control(now, |control, out| control.secret(id, false, now, out));
                    }
                    (None, _) => {}
                }
            }
            Answer::Seed(seed) => {
                let Some(fetching) = &mut self.fetching else { return };
                let (id, given) = (fetching.profile.id, seed.is_some());
                fetching.seed = seed;
                if fetching.key.is_some() || !given {
                    self.control(now, |control, out| control.secret(id, given, now, out));
                }
            }
        }
    }

    // ---- the control and the station ----------------------------------------------------------

    /// Says something to the control and does what it answers.
    fn control(&mut self, now: u64, say: impl FnOnce(&mut Control, &mut Vec<Command>)) {
        let mut out = Vec::new();
        say(&mut self.control, &mut out);
        self.stale = true;
        for command in out {
            self.command(command, now);
        }
        if self.control.looks_over() {
            self.lost = None;
            self.say(format_args!("looks over"));
        }
        // Given up meanwhile: its key is not kept.
        let awaited = self.control.awaits();
        self.fetching = self.fetching.take().filter(|own| awaited == Some(own.profile.id));
    }

    fn command(&mut self, command: Command, now: u64) {
        match command {
            // The chip's own start is its driver's.
            Command::RadioOn => {}
            Command::RadioOff | Command::Leave => {
                self.attempt = None;
                self.tell(Event::Leave, now);
            }
            Command::Scan => self.tell(Event::Scan, now),
            Command::Look => {
                self.looking = true;
                self.tell(Event::Look, now);
                self.looking = false;
            }
            Command::AskSecret(id) => {
                let profiles = self.control.profiles();
                let Some(profile) = profiles.iter().find(|profile| profile.id == id).copied()
                else {
                    return;
                };
                self.attempt =
                    Some(Attempt { began: now, security: profile.security, said: false });
                if profile.item == 0 {
                    return self.control(now, |control, out| control.secret(id, false, now, out));
                }
                self.fetching = Some(Fetching { profile, key: None, seed: None });
            }
            Command::Join(profile) => {
                let fetched = self.fetching.take().filter(|own| own.profile == profile);
                let (used, seed) = fetched.map_or((None, None), |own| (own.key, own.seed));
                // No secret goes to the station without the entropy of this join: WPA3's scalars
                // and the handshake's nonces come from the seed, and a seed of zeros is known.
                let held = used.filter(|_| seed.is_some());
                let Use { key, point } = held.unwrap_or(Use { key: None, point: None });
                if self.attempt.is_none() || profile.security == Security::Open {
                    self.attempt =
                        Some(Attempt { began: now, security: profile.security, said: false });
                }
                let join = Join {
                    name: profile.name,
                    security: profile.security,
                    key,
                    point,
                    address: profile.address,
                    // An open network has no handshake to make nonces for.
                    seed: seed.unwrap_or(Secret::new([0; 32])),
                };
                self.tell(Event::Join(join), now);
            }
        }
    }

    /// Says something to the station; what it wants done is the driver's, what became of a join or
    /// a scan is the control's.
    fn tell(&mut self, event: Event<'_>, now: u64) {
        let mut out = Vec::new();
        self.station.handle(event, now, &mut out);
        let mut outcomes = Vec::new();
        for action in out {
            match &action {
                Action::Outcome(outcome) => {
                    outcomes.push(*outcome);
                    continue;
                }
                Action::Rules(gate) => self.gate = Some(*gate),
                Action::Scan(stops) => self.say_look(stops.len(), now),
                Action::Tune { span, .. } => self.say_join(span.primary().band(), *span),
                Action::Address(_) if !core::mem::replace(&mut self.addressed, true) => {
                    self.say(format_args!("address from profile"));
                }
                _ => {}
            }
            self.actions.push(action);
        }
        for outcome in outcomes {
            self.outcome(outcome, now);
        }
    }

    fn outcome(&mut self, outcome: Outcome, now: u64) {
        let outcome = match outcome {
            Outcome::Scanned => {
                let networks = self.station.table().networks();
                let look = core::mem::take(&mut self.looked) && self.attempt.is_none();
                self.control(now, |control, out| control.scanned(networks, now, out));
                // The look heard the network: the control began to join it.
                let heard = self.lost.as_ref().filter(|_| look && self.attempt.is_some());
                if let Some(after) = heard.map(|lost| now.saturating_sub(lost.at) / MILLISECOND) {
                    self.say(format_args!("look heard (after_ms={after})"));
                }
                return;
            }
            Outcome::Joined { band, signal } => {
                self.lost = None;
                let began = self.attempt.take().map_or(now, |attempt| attempt.began);
                let ms = now.saturating_sub(began) / MILLISECOND;
                self.say(format_args!("joined (ms={ms})"));
                control::Outcome::Joined { band, signal }
            }
            Outcome::Failed(failure) => {
                self.attempt = None;
                self.say(format_args!("join failed (reason={})", reason(failure)));
                control::Outcome::Failed(failure)
            }
            Outcome::Lost(loss) => {
                match loss {
                    Loss::Told(code) => {
                        self.say(format_args!("link down (reason=told code={code})"));
                    }
                    Loss::Silent => self.say(format_args!("link down (reason=silent)")),
                    Loss::Moved => self.say(format_args!("link down (reason=moved)")),
                }
                self.lost = Some(Lost { at: now, said: false });
                control::Outcome::Lost { look: self.station.watches() }
            }
        };
        self.control(now, |control, out| control.outcome(outcome, now, out));
    }

    /// The scan is over: it was on `stops` channels, `well` = the chip says that it went well.
    pub fn scan_over(&mut self, stops: usize, well: bool, now: u64) {
        if let Some(scan) = self.scan.take() {
            let ms = now.saturating_sub(scan.began) / MILLISECOND;
            self.looked = scan.look && well;
            if !well {
                self.say(format_args!("scan failed (stops={stops} ms={ms})"));
            } else if !scan.look {
                // A look comes every few seconds: only what it heard is worth a line.
                self.say_scan(scan.began, stops, ms);
            }
        }
        self.tell(Event::ScanDone, now);
    }

    /// The user asks what is in reach; `false` = a scan runs, or the last one was a moment ago.
    pub fn user_scan(&mut self, now: u64) -> bool {
        let mut taken = false;
        self.control(now, |control, out| taken = control.user_scan(now, out).is_ok());
        taken
    }

    // ---- what the process around it takes -----------------------------------------------------

    /// What the chip is to do, in this order.
    pub fn take_actions(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.actions)
    }

    /// The driver has something to carry out.
    #[must_use]
    pub fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }

    /// The lines since the last time.
    pub fn take_lines(&mut self) -> Vec<String> {
        core::mem::take(&mut self.lines)
    }

    /// What the surfaces show.
    pub fn record(&mut self) -> &Record {
        self.control.record()
    }

    /// Whether the record is another one than at the last call.
    pub fn record_moved(&mut self) -> bool {
        if !core::mem::take(&mut self.stale) {
            return false;
        }
        let generation = self.control.record().generation;
        core::mem::replace(&mut self.told, generation) != generation
    }

    // ---- lines --------------------------------------------------------------------------------

    /// A line under the driver's name: no network's name, no address.
    pub fn say(&mut self, what: core::fmt::Arguments<'_>) {
        self.lines.push(format!("{}: {what}", self.name));
    }

    /// A scan begins on `stops` channels. The first look of a loss is said, the others are not.
    fn say_look(&mut self, stops: usize, now: u64) {
        let look = self.looking;
        self.scan = Some(Scan { began: now, stops, look });
        self.looked = false;
        let first = self.lost.as_mut().filter(|lost| look && !lost.said);
        if let Some(lost) = first {
            lost.said = true;
            self.say(format_args!("look (stops={stops})"));
        }
    }

    /// Once an attempt, at its first access point.
    fn say_join(&mut self, band: Band, span: nexus_wlan::regulatory::Span) {
        let Some(attempt) = self.attempt.as_mut().filter(|attempt| !attempt.said) else { return };
        attempt.said = true;
        // The way this access point is entered: a network saved with WPA2 is entered with WPA3
        // where that is offered. Before the station chose, the kind the network was saved as.
        let security = match self.station.enters().unwrap_or(attempt.security) {
            Security::Open => "open",
            Security::Passphrase => "wpa2",
            Security::Sae => "sae",
            Security::Unsupported => "none",
        };
        let radar = self.gate.as_ref().is_some_and(|gate| gate.is_radar(span.primary()));
        let (band, radar) = (ghz(band), u8::from(radar));
        self.say(format_args!("join (sec={security} band={band} dfs={radar})"));
    }

    fn say_scan(&mut self, since: u64, stops: usize, ms: u64) {
        let table = self.station.table();
        let rows = || table.rows().iter().filter(|row| row.heard >= since);
        let mut strongest = Vec::new();
        for band in [Band::Two, Band::Five] {
            let of_band = rows().filter(|row| row.channel.band() == band);
            if let Some(best) = of_band.max_by_key(|row| row.signal) {
                strongest.push((ghz(band), best.channel.number(), best.signal));
            }
        }
        let is_radar = |channel| self.gate.as_ref().is_some_and(|gate| gate.is_radar(channel));
        let radar = rows().filter(|row| is_radar(row.channel)).count();
        let (networks, points, bands) = (table.networks().len(), rows().count(), strongest.len());
        self.say(format_args!(
            "scan done (n={networks} bands={bands} ms={ms} points={points} radar={radar} stops={stops})"
        ));
        for (band, channel, signal) in strongest {
            self.say(format_args!("scan heard (band={band} ch={channel} dbm={signal})"));
        }
    }
}

impl Mind for Desk {
    /// What the air or the chip brought. A scan the driver has more to say about ends with
    /// [`Desk::scan_over`] instead.
    fn handle(&mut self, event: Event<'_>, now: u64, out: &mut Vec<Action>) {
        match event {
            Event::ScanDone => {
                let stops = self.scan.as_ref().map_or(0, |scan| scan.stops);
                self.scan_over(stops, true, now);
            }
            Event::Deadline => {
                self.control(now, |control, out| control.tick(now, out));
                if self.station.next_deadline().is_some_and(|due| due <= now) {
                    self.tell(Event::Deadline, now);
                }
            }
            event => self.tell(event, now),
        }
        if let Some(signal) = self.station.signal() {
            self.stale |= self.control.signal(signal);
        }
        out.append(&mut self.actions);
    }

    fn next_deadline(&self) -> Option<u64> {
        [self.control.next_deadline(), self.station.next_deadline()].into_iter().flatten().min()
    }

    fn probe(&self, address: Addr, band: Band) -> Vec<u8> {
        self.station.probe(address, band)
    }
}

fn ghz(band: Band) -> u8 {
    match band {
        Band::Two => 2,
        Band::Five => 5,
    }
}

/// A failure as the lines and RFC-0136 name it.
fn reason(failure: Failure) -> &'static str {
    match failure {
        Failure::None => "none",
        Failure::WrongKey => "wrong-key",
        Failure::NotInReach => "not-in-reach",
        Failure::Refused => "refused",
        Failure::Timeout => "timeout",
        Failure::Unsupported => "unsupported",
        Failure::Rules => "rules",
    }
}
