// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A guest's first minute in a network, by hand: an address (DHCP), the router (ARP), echoes to it
//! in two sizes, then echoes in bursts: gathered frames, and more than the chip has room for. It
//! says times and counts; no address leaves this file.

const EVERYBODY: [u8; 6] = [0xFF; 6];
const COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
const MS: u64 = 1_000_000;
const ECHOES: u16 = 40;
/// Echoes of one burst, and how many bursts of 1,472 bytes there are.
const BURST: u16 = 90;
const BURSTS: u16 = 12;
/// How long the answers of a burst are waited for.
const QUIET: u64 = 700 * MS;

fn sum(parts: &[&[u8]]) -> [u8; 2] {
    let bytes = parts.concat();
    let words = bytes.chunks(2).map(|c| u32::from(c[0]) << 8 | u32::from(*c.get(1).unwrap_or(&0)));
    let mut total: u32 = words.sum();
    while total > 0xFFFF {
        total = (total & 0xFFFF) + (total >> 16);
    }
    (!(total as u16)).to_be_bytes()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Discover,
    Request,
    Router,
    Echo(u16),
    Burst(u16),
    Done,
}

pub struct Guest {
    mac: [u8; 6],
    step: Step,
    began: u64,
    asked: u64,
    own: [u8; 4],
    server: [u8; 4],
    router: [u8; 4],
    router_mac: [u8; 6],
    times: Vec<u64>,
    missed: u32,
    /// Frames of the burst that still have to go, and when each number of all bursts came back.
    left: u16,
    back: Vec<u16>,
}

impl Guest {
    pub fn new(mac: [u8; 6], now: u64) -> Self {
        Self {
            mac,
            step: Step::Discover,
            began: now,
            asked: 0,
            own: [0; 4],
            server: [0; 4],
            router: [0; 4],
            router_mac: EVERYBODY,
            times: Vec::new(),
            missed: 0,
            left: 0,
            back: Vec::new(),
        }
    }

    fn ethernet(&self, to: [u8; 6], kind: u16, payload: &[u8]) -> Vec<u8> {
        [&to[..], &self.mac, &kind.to_be_bytes(), payload].concat()
    }

    fn ip(&self, protocol: u8, to: [u8; 4], body: &[u8]) -> Vec<u8> {
        let mut head = vec![0x45, 0];
        head.extend_from_slice(&(20 + body.len() as u16).to_be_bytes());
        head.extend_from_slice(&[0, 1, 0, 0, 64, protocol, 0, 0]);
        head.extend_from_slice(&self.own);
        head.extend_from_slice(&to);
        let check = sum(&[&head]);
        head[10..12].copy_from_slice(&check);
        [&head[..], body].concat()
    }

    fn lease(&self, kind: u8) -> Vec<u8> {
        let mut body = vec![1, 1, 6, 0, 1, 2, 3, 4, 0, 0, 0x80, 0];
        body.resize(28, 0);
        body.extend_from_slice(&self.mac);
        body.resize(236, 0);
        body.extend_from_slice(&COOKIE);
        body.extend_from_slice(&[53, 1, kind, 55, 2, 1, 3]);
        if kind == 3 {
            body.extend_from_slice(&[50, 4]);
            body.extend_from_slice(&self.own);
            body.extend_from_slice(&[54, 4]);
            body.extend_from_slice(&self.server);
        }
        body.push(255);
        let mut udp = vec![0, 68, 0, 67];
        udp.extend_from_slice(&(8 + body.len() as u16).to_be_bytes());
        udp.extend_from_slice(&[0, 0]);
        let nobody = Guest { own: [0; 4], ..Guest::new(self.mac, 0) };
        self.ethernet(EVERYBODY, 0x0800, &nobody.ip(17, [255; 4], &[udp, body].concat()))
    }

    fn echo(&self, number: u16, len: usize) -> Vec<u8> {
        let mut echo = vec![8, 0, 0, 0, 0x4E, 0x58];
        echo.extend_from_slice(&number.to_be_bytes());
        echo.resize(8 + len, 0x5A);
        let check = sum(&[&echo]);
        echo[2..4].copy_from_slice(&check);
        self.ethernet(self.router_mac, 0x0800, &self.ip(1, self.router, &echo))
    }

    /// The next frame of a burst, or what became of it.
    fn burst(&mut self, burst: u16, now: u64) -> Option<Vec<u8>> {
        if self.left > 0 {
            self.left -= 1;
            self.asked = now;
            return Some(self.echo(burst * BURST + self.left, 1_472));
        }
        if usize::from(burst * BURST) + usize::from(BURST) > self.back.len()
            && now < self.asked + QUIET
        {
            return None;
        }
        if burst + 1 < BURSTS {
            self.step = Step::Burst(burst + 1);
            self.left = BURST;
            return None;
        }
        let (sent, back) = (usize::from(BURSTS * BURST), self.back.len());
        let whole = sent * 1_514 * 8 / 1_000;
        println!("  bursts: sent={sent} back={back} kbit_each_way={whole}");
        println!("  bursts took {} ms", (now - self.began) / MS);
        self.step = Step::Done;
        None
    }

    /// The frame to send now, if one is due.
    pub fn next(&mut self, now: u64) -> Option<Vec<u8>> {
        if let Step::Burst(burst) = self.step {
            return self.burst(burst, now);
        }
        let wait = if let Step::Echo(_) = self.step { 300 * MS } else { 1_000 * MS };
        if self.step == Step::Done || self.asked != 0 && now < self.asked + wait {
            return None;
        }
        if self.asked != 0 {
            self.missed += 1;
            if let Step::Echo(number) = self.step {
                self.step = Step::Echo(number + 1);
            }
        }
        self.asked = now;
        Some(match self.step {
            Step::Discover => self.lease(1),
            Step::Request => self.lease(3),
            Step::Router => {
                let mut ask = vec![0, 1, 8, 0, 6, 4, 0, 1];
                ask.extend_from_slice(&self.mac);
                ask.extend_from_slice(&self.own);
                ask.extend_from_slice(&[0; 6]);
                ask.extend_from_slice(&self.router);
                self.ethernet(EVERYBODY, 0x0806, &ask)
            }
            Step::Echo(number) if number < 2 * ECHOES => {
                let len = if number < ECHOES { 56 } else { 1_472 };
                self.echo(number, len)
            }
            _ => {
                self.step = Step::Burst(0);
                self.left = BURST;
                self.began = now;
                for (name, times) in ["56", "1472"].iter().zip(self.times.chunks(ECHOES.into())) {
                    let mut times = times.to_vec();
                    times.sort_unstable();
                    let at = |part: usize| times[(times.len() - 1) * part / 100] / 1_000;
                    let (n, half, most) = (times.len(), at(50), at(95));
                    println!("  echo {name} bytes: n={n} p50_us={half} p95_us={most}");
                }
                println!("  missed={}", self.missed);
                return None;
            }
        })
    }

    /// The stack's ring had no place for the last frame: it comes again.
    pub fn again(&mut self) {
        self.left += u16::from(matches!(self.step, Step::Burst(_)));
    }

    /// A frame came in.
    pub fn heard(&mut self, frame: &[u8], now: u64) {
        let kind = frame.get(12..14).unwrap_or(&[]);
        let body = frame.get(14..).unwrap_or(&[]);
        let passed = now - self.began;
        match self.step {
            Step::Discover | Step::Request if kind == [8, 0] && body.get(9) == Some(&17) => {
                let Some(said) = body.get(28..).filter(|said| said.len() > 240) else { return };
                if said[4..8] != [1, 2, 3, 4] || said[236..240] != COOKIE {
                    return;
                }
                let mut at = 240;
                let mut told = 0;
                while at + 1 < said.len() && said[at] != 255 {
                    let (tag, len) = (said[at], usize::from(said[at + 1]));
                    let value = said.get(at + 2..at + 2 + len).unwrap_or(&[]);
                    match (tag, value) {
                        (53, [kind]) => told = *kind,
                        (54, [a, b, c, d]) => self.server = [*a, *b, *c, *d],
                        (3, [a, b, c, d, ..]) => self.router = [*a, *b, *c, *d],
                        _ => {}
                    }
                    at += 2 + len;
                }
                self.own.copy_from_slice(&said[16..20]);
                self.step = match (self.step, told) {
                    (Step::Discover, 2) => Step::Request,
                    (Step::Request, 5) => {
                        println!("  a lease after {} ms", passed / MS);
                        Step::Router
                    }
                    (step, _) => return self.step = step,
                };
                self.asked = 0;
            }
            Step::Router if kind == [8, 6] && body.get(14..18) == Some(&self.router[..]) => {
                self.router_mac.copy_from_slice(&body[8..14]);
                println!("  the router answered after {} ms", passed / MS);
                self.step = Step::Echo(0);
                self.asked = 0;
            }
            Step::Echo(number) if kind == [8, 0] && body.get(20) == Some(&0) => {
                if body.get(26..28) == Some(&number.to_be_bytes()[..]) {
                    self.times.push(now - self.asked);
                    self.step = Step::Echo(number + 1);
                    self.asked = 0;
                }
            }
            Step::Burst(_) if kind == [8, 0] && body.get(20) == Some(&0) => {
                let number = body.get(26..28).map_or(0, |n| u16::from_be_bytes([n[0], n[1]]));
                if !self.back.contains(&number) {
                    self.back.push(number);
                }
            }
            _ => {}
        }
    }
}
