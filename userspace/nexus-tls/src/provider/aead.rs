// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The TLS 1.3 record protection (RFC 8446 §5.2, §5.3) for the three AEADs of RFC-0129
//! §Algorithms. One generic record key over the RustCrypto `AeadInOut` trait:
//! nonce = iv XOR the big-endian sequence number, AAD = the five-byte record header, the tag is
//! checked before a single byte is decrypted. A record that fails yields `DecryptError` and no
//! plaintext; a key of the wrong length yields a record key that refuses every record.

use alloc::boxed::Box;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::aead::consts::{U12, U16};
use chacha20poly1305::aead::{AeadInOut, KeyInit};
use rustls::crypto::cipher::{
    make_tls13_aad, AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, MessageDecrypter,
    MessageEncrypter, Nonce, OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload,
    Tls13AeadAlgorithm, UnsupportedOperationError,
};
use rustls::{ConnectionTrafficSecrets, ContentType, Error, ProtocolVersion};

/// Every AEAD of the v1 set has a 16-byte tag and a 12-byte nonce (the bounds below pin it).
const TAG_LEN: usize = 16;

pub(super) struct ChaCha20Poly1305;
pub(super) struct Aes128Gcm;
pub(super) struct Aes256Gcm;

macro_rules! algorithm {
    ($alg:ident, $cipher:ty, $key_len:expr, $secrets:ident) => {
        impl Tls13AeadAlgorithm for $alg {
            fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
                match <$cipher>::new_from_slice(key.as_ref()) {
                    Ok(cipher) => Box::new(RecordKey { cipher, iv }),
                    Err(_) => Box::new(Refusing),
                }
            }

            fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
                match <$cipher>::new_from_slice(key.as_ref()) {
                    Ok(cipher) => Box::new(RecordKey { cipher, iv }),
                    Err(_) => Box::new(Refusing),
                }
            }

            fn key_len(&self) -> usize {
                $key_len
            }

            fn extract_keys(
                &self,
                key: AeadKey,
                iv: Iv,
            ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
                Ok(ConnectionTrafficSecrets::$secrets { key, iv })
            }
        }
    };
}

algorithm!(ChaCha20Poly1305, chacha20poly1305::ChaCha20Poly1305, 32, Chacha20Poly1305);
algorithm!(Aes128Gcm, aes_gcm::Aes128Gcm, 16, Aes128Gcm);
algorithm!(Aes256Gcm, aes_gcm::Aes256Gcm, 32, Aes256Gcm);

/// One direction's traffic key. The cipher zeroizes its key schedule on drop (the crates'
/// `zeroize` feature).
struct RecordKey<A> {
    cipher: A,
    iv: Iv,
}

impl<A> MessageEncrypter for RecordKey<A>
where
    A: AeadInOut<NonceSize = U12, TagSize = U16> + Send + Sync,
{
    fn encrypt(
        &mut self,
        msg: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let nonce = Array::<u8, U12>::from(Nonce::new(&self.iv, seq).0);
        let aad = make_tls13_aad(total_len);

        // TLSInnerPlaintext = content || type, no padding.
        let mut payload = PrefixedPayload::with_capacity(total_len);
        payload.extend_from_chunks(&msg.payload);
        payload.extend_from_slice(&msg.typ.to_array());

        let tag = self
            .cipher
            .encrypt_inout_detached(&nonce, &aad, payload.as_mut().into())
            .map_err(|_| Error::EncryptError)?;
        payload.extend_from_slice(&tag);

        // RFC 8446 §5.1: the outer record is application_data with legacy version 0x0303.
        Ok(OutboundOpaqueMessage::new(
            ContentType::ApplicationData,
            ProtocolVersion::TLSv1_2,
            payload,
        ))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + TAG_LEN
    }
}

impl<A> MessageDecrypter for RecordKey<A>
where
    A: AeadInOut<NonceSize = U12, TagSize = U16> + Send + Sync,
{
    fn decrypt<'a>(
        &mut self,
        mut msg: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        let payload = &mut msg.payload;
        let Some(plain_len) = payload.len().checked_sub(TAG_LEN) else {
            return Err(Error::DecryptError);
        };
        let nonce = Array::<u8, U12>::from(Nonce::new(&self.iv, seq).0);
        let aad = make_tls13_aad(payload.len());

        let (body, tag) = payload.split_at_mut(plain_len);
        let tag = Array::<u8, U16>::try_from(&*tag).map_err(|_| Error::DecryptError)?;
        // Both ciphers compute the tag over the ciphertext and compare it in constant time
        // before the keystream touches `body`: on an error `body` still holds ciphertext, and
        // the record is dropped here without being handed back.
        self.cipher
            .decrypt_inout_detached(&nonce, &aad, body.into(), &tag)
            .map_err(|_| Error::DecryptError)?;

        payload.truncate(plain_len);
        msg.into_tls13_unpadded_message()
    }
}

/// What a key of the wrong length turns into: nothing is ever encrypted or accepted under it.
struct Refusing;

impl MessageEncrypter for Refusing {
    fn encrypt(
        &mut self,
        _msg: OutboundPlainMessage<'_>,
        _seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        Err(Error::EncryptError)
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + TAG_LEN
    }
}

impl MessageDecrypter for Refusing {
    fn decrypt<'a>(
        &mut self,
        _msg: InboundOpaqueMessage<'a>,
        _seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        Err(Error::DecryptError)
    }
}
