// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! SHA-256 and SHA-384 behind rustls's `Hash` (RFC-0129 §Algorithms): the transcript hash of the
//! three TLS 1.3 suites. No other digest is offered; SHA-1 and MD5 do not exist here.

use alloc::boxed::Box;
use rustls::crypto::hash::{Context, Hash, HashAlgorithm, Output};
use sha2::Digest;

macro_rules! hash {
    ($alg:ident, $ctx:ident, $digest:ty, $id:expr, $len:expr) => {
        pub(super) struct $alg;

        impl Hash for $alg {
            fn start(&self) -> Box<dyn Context> {
                Box::new($ctx(<$digest>::new()))
            }

            fn hash(&self, data: &[u8]) -> Output {
                Output::new(&<$digest>::digest(data))
            }

            fn output_len(&self) -> usize {
                $len
            }

            fn algorithm(&self) -> HashAlgorithm {
                $id
            }
        }

        struct $ctx($digest);

        impl Context for $ctx {
            fn fork_finish(&self) -> Output {
                Output::new(&self.0.clone().finalize())
            }

            fn fork(&self) -> Box<dyn Context> {
                Box::new($ctx(self.0.clone()))
            }

            fn finish(self: Box<Self>) -> Output {
                Output::new(&self.0.finalize())
            }

            fn update(&mut self, data: &[u8]) {
                self.0.update(data);
            }
        }
    };
}

hash!(Sha256, Sha256Context, sha2::Sha256, HashAlgorithm::SHA256, 32);
hash!(Sha384, Sha384Context, sha2::Sha384, HashAlgorithm::SHA384, 48);
