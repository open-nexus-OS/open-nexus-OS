// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The bounded HTTP/1.1 response parser (RFC-0129 §Fetch, §Invariants): fed bytes as they
//! arrive, it yields the status head once and the body by callback. Every bound refuses before
//! the parse that would cross it; the body cap delivers its prefix, then ends labelled.

use crate::{FetchError, MAX_CHUNK_LINE, MAX_HEADERS, MAX_HEAD_BYTES, MAX_URL_LEN};
use alloc::string::String;
use alloc::vec::Vec;

/// The response head the caller sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub code: u16,
    /// `Location` of a 3xx, returned and never followed.
    pub location: Option<String>,
    /// The body length when the server declared one.
    pub content_length: Option<u64>,
}

/// What one `push` produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Push {
    pub head: Option<Status>,
    pub done: bool,
}

#[derive(Debug)]
enum Body {
    Length(u64),
    Chunked(Chunk),
    Close,
}

#[derive(Debug)]
enum Chunk {
    Size(Vec<u8>),
    Data(u64),
    DataEnd(u8),
    Trailer(Vec<u8>, usize),
}

#[derive(Debug)]
enum State {
    Head(Vec<u8>),
    Body(Body),
    Done,
}

pub struct ResponseParser {
    state: State,
    body_cap: u64,
    delivered: u64,
}

impl ResponseParser {
    pub fn new(body_cap: u64) -> Self {
        Self { state: State::Head(Vec::new()), body_cap, delivered: 0 }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Feeds bytes; body bytes go to `body`. Bytes after the end of the response refuse.
    pub fn push(
        &mut self,
        mut input: &[u8],
        body: &mut dyn FnMut(&[u8]),
    ) -> Result<Push, FetchError> {
        let mut out = Push::default();
        while !input.is_empty() {
            match &mut self.state {
                State::Done => return Err(FetchError::Malformed),
                State::Head(buf) => {
                    let room = MAX_HEAD_BYTES - buf.len();
                    let take = input.len().min(room);
                    let start = buf.len().saturating_sub(3);
                    buf.extend_from_slice(&input[..take]);
                    let Some(end) = find_head_end(buf, start) else {
                        if buf.len() >= MAX_HEAD_BYTES {
                            return Err(FetchError::HeaderBlockOversize);
                        }
                        input = &input[take..];
                        continue;
                    };
                    let used = end - (buf.len() - take);
                    let (status, mode) = parse_head(&buf[..end])?;
                    input = &input[used..];
                    if (100..200).contains(&status.code) {
                        self.state = State::Head(Vec::new());
                        continue;
                    }
                    self.state = match mode {
                        _ if matches!(status.code, 204 | 304) => State::Done,
                        Some(Body::Length(0)) => State::Done,
                        Some(m) => State::Body(m),
                        None => State::Body(Body::Close),
                    };
                    out.head = Some(status);
                }
                State::Body(Body::Close) => {
                    self.deliver(input, body)?;
                    input = &[];
                }
                State::Body(Body::Length(left)) => {
                    let n = (*left).min(input.len() as u64) as usize;
                    *left -= n as u64;
                    let finished = *left == 0;
                    let (now, rest) = input.split_at(n);
                    input = rest;
                    self.deliver(now, body)?;
                    if finished {
                        self.state = State::Done;
                    }
                }
                State::Body(Body::Chunked(_)) => {
                    input = self.chunked(input, body)?;
                }
            }
        }
        out.done = self.is_done();
        Ok(out)
    }

    /// The connection ended. Complete only for a close-delimited body or an already complete one.
    pub fn eof(&mut self) -> Result<(), FetchError> {
        match self.state {
            State::Done => Ok(()),
            State::Body(Body::Close) => {
                self.state = State::Done;
                Ok(())
            }
            _ => Err(FetchError::Truncated),
        }
    }

    fn deliver(&mut self, bytes: &[u8], body: &mut dyn FnMut(&[u8])) -> Result<(), FetchError> {
        let room = self.body_cap - self.delivered;
        if bytes.len() as u64 > room {
            body(&bytes[..room as usize]);
            self.delivered = self.body_cap;
            return Err(FetchError::BodyOverCap);
        }
        if !bytes.is_empty() {
            body(bytes);
        }
        self.delivered += bytes.len() as u64;
        Ok(())
    }

    fn chunked<'a>(
        &mut self,
        input: &'a [u8],
        body: &mut dyn FnMut(&[u8]),
    ) -> Result<&'a [u8], FetchError> {
        let State::Body(Body::Chunked(chunk)) = &mut self.state else {
            return Err(FetchError::Malformed);
        };
        match chunk {
            Chunk::Size(line) => {
                let (consumed, complete) =
                    take_line(line, input, MAX_CHUNK_LINE, FetchError::BadChunkSize)?;
                if complete {
                    let size = chunk_size(line)?;
                    *chunk =
                        if size == 0 { Chunk::Trailer(Vec::new(), 0) } else { Chunk::Data(size) };
                }
                Ok(&input[consumed..])
            }
            Chunk::Data(left) => {
                let n = (*left).min(input.len() as u64) as usize;
                *left -= n as u64;
                if *left == 0 {
                    *chunk = Chunk::DataEnd(0);
                }
                let (now, rest) = input.split_at(n);
                self.deliver(now, body)?;
                Ok(rest)
            }
            Chunk::DataEnd(seen) => {
                let want = if *seen == 0 { b'\r' } else { b'\n' };
                if input[0] != want {
                    return Err(FetchError::BadChunkSize);
                }
                *seen += 1;
                if *seen == 2 {
                    *chunk = Chunk::Size(Vec::new());
                }
                Ok(&input[1..])
            }
            Chunk::Trailer(line, total) => {
                let (consumed, complete) =
                    take_line(line, input, MAX_HEAD_BYTES, FetchError::HeaderBlockOversize)?;
                *total += consumed;
                if *total > MAX_HEAD_BYTES {
                    return Err(FetchError::HeaderBlockOversize);
                }
                if complete {
                    if line.is_empty() {
                        self.state = State::Done;
                    } else {
                        line.clear();
                    }
                }
                Ok(&input[consumed..])
            }
        }
    }
}

/// Appends up to a CRLF into `line` (without it); returns bytes consumed and whether the line
/// ended. A line above `max` refuses with `err`.
fn take_line(
    line: &mut Vec<u8>,
    input: &[u8],
    max: usize,
    err: FetchError,
) -> Result<(usize, bool), FetchError> {
    for (i, &b) in input.iter().enumerate() {
        if b == b'\n' {
            if line.last() != Some(&b'\r') {
                return Err(FetchError::Malformed);
            }
            line.pop();
            return Ok((i + 1, true));
        }
        if line.len() >= max {
            return Err(err);
        }
        line.push(b);
    }
    Ok((input.len(), false))
}

fn chunk_size(line: &[u8]) -> Result<u64, FetchError> {
    let digits = line.split(|&b| b == b';').next().unwrap_or(&[]);
    let digits = digits.strip_suffix(b" ").unwrap_or(digits);
    if digits.is_empty() || digits.len() > 15 {
        return Err(FetchError::BadChunkSize);
    }
    let mut n: u64 = 0;
    for &d in digits {
        let v = (d as char).to_digit(16).ok_or(FetchError::BadChunkSize)?;
        n = (n << 4) | u64::from(v);
    }
    Ok(n)
}

fn find_head_end(buf: &[u8], from: usize) -> Option<usize> {
    buf.get(from..)?.windows(4).position(|w| w == b"\r\n\r\n").map(|p| from + p + 4)
}

fn parse_head(head: &[u8]) -> Result<(Status, Option<Body>), FetchError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut resp = httparse::Response::new(&mut headers);
    match resp.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(FetchError::Malformed),
        Err(httparse::Error::TooManyHeaders) => return Err(FetchError::TooManyHeaders),
        Err(_) => return Err(FetchError::Malformed),
    }
    if resp.version != Some(1) {
        return Err(FetchError::Malformed);
    }
    let code = resp.code.ok_or(FetchError::Malformed)?;
    let mut length: Option<u64> = None;
    let mut chunked = false;
    let mut location = None;
    for h in resp.headers.iter() {
        if h.name.eq_ignore_ascii_case("content-length") {
            let v = parse_length(h.value)?;
            if length.is_some_and(|l| l != v) {
                return Err(FetchError::Malformed);
            }
            length = Some(v);
        } else if h.name.eq_ignore_ascii_case("transfer-encoding") {
            if !trim(h.value).eq_ignore_ascii_case(b"chunked") || chunked {
                return Err(FetchError::Malformed);
            }
            chunked = true;
        } else if h.name.eq_ignore_ascii_case("location") {
            if h.value.len() > MAX_URL_LEN {
                return Err(FetchError::UrlTooLong);
            }
            let v = core::str::from_utf8(trim(h.value)).map_err(|_| FetchError::Malformed)?;
            location = Some(String::from(v));
        }
    }
    if chunked && length.is_some() {
        return Err(FetchError::Malformed);
    }
    let mode = if chunked {
        Some(Body::Chunked(Chunk::Size(Vec::new())))
    } else {
        length.map(Body::Length)
    };
    let location = if (300..400).contains(&code) { location } else { None };
    Ok((Status { code, location, content_length: length }, mode))
}

fn parse_length(v: &[u8]) -> Result<u64, FetchError> {
    let v = trim(v);
    if v.is_empty() || v.len() > 19 || !v.iter().all(u8::is_ascii_digit) {
        return Err(FetchError::Malformed);
    }
    v.iter()
        .try_fold(0u64, |n, &d| n.checked_mul(10)?.checked_add(u64::from(d - b'0')))
        .ok_or(FetchError::Malformed)
}

fn trim(v: &[u8]) -> &[u8] {
    let s = v.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(v.len());
    let e = v.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(s, |i| i + 1);
    &v[s..e]
}
