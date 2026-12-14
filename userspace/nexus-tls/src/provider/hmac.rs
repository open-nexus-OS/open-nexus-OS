// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! HMAC-SHA-256 and HMAC-SHA-384 behind rustls's `Hmac` (RFC-0129 §Algorithms). HKDF is rustls's
//! `HkdfUsingHmac` over these two, so the key schedule has exactly one keyed primitive. The keyed
//! state zeroizes itself on drop (hmac's `zeroize` feature), rustls's `Tag` does the same.

use alloc::boxed::Box;
use hmac::{KeyInit, Mac};
use rustls::crypto::hmac::{Hmac, Key, Tag};

macro_rules! hmac {
    ($alg:ident, $key:ident, $digest:ty, $len:expr) => {
        pub(super) struct $alg;

        impl Hmac for $alg {
            fn with_key(&self, key: &[u8]) -> Box<dyn Key> {
                // HMAC takes a key of every length (RFC 2104 hashes a long one, pads a short one),
                // so this constructor has no failing input: the error arm is unreachable for any
                // byte string, the peer's included.
                match hmac::Hmac::<$digest>::new_from_slice(key) {
                    Ok(mac) => Box::new($key(mac)),
                    Err(_) => unreachable!("HMAC accepts a key of every length"),
                }
            }

            fn hash_output_len(&self) -> usize {
                $len
            }
        }

        struct $key(hmac::Hmac<$digest>);

        impl Key for $key {
            fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> Tag {
                let mut mac = self.0.clone();
                mac.update(first);
                for part in middle {
                    mac.update(part);
                }
                mac.update(last);
                Tag::new(&mac.finalize().into_bytes())
            }

            fn tag_len(&self) -> usize {
                $len
            }
        }
    };
}

hmac!(HmacSha256, HmacSha256Key, sha2::Sha256, 32);
hmac!(HmacSha384, HmacSha384Key, sha2::Sha384, 48);
