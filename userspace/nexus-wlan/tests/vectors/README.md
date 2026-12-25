<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Vectors that are not ours

A station tested only against our own model access point would pass with a mistake both share. So
part of the suite is held against values from elsewhere.

| What | Where from |
|---|---|
| Passphrase to key, pseudo-random function, CCMP (data, management), BIP | the 802.11 standard's annex; computed again with the vector tool of hostap 2.12 |
| Key wrap | RFC 3394, section 4.1 |
| SHA-256 derivation | a second implementation (Python's `hmac`), the standard's formula |
| `handshake.txt` | the key handshake and one group rekey between hostap's authenticator and its supplicant (release 2.12, `wpa_supplicant-2.12.tar.gz`, sha256 `08e23937e16d0155e55cab2b51f51fbe10d80a1aa91c4e15442645059b737ef6`), in one process, no radio |

Name, passphrase and addresses in `handshake.txt` are made up; every key in it exists nowhere else.

## `handshake.txt`

Three cases, each from `case` to `end`: a passphrase network without protected management frames,
one with, and one with the SHA-256 key management. Lines: `ap` and `sta` are whole EAPOL frames in
the order they were sent; `key pair|group|mgmt <index>` is a key the supplicant installed and the
`seq` line behind it its first packet number, little-endian. The supplicant hands the pair key
to its driver twice (before and after its last message), which is its interface and not ours.

## Recording it again

`rsnrec.c` is ours. Put it into `tests/fuzzing/rec/` of the unpacked release with a Makefile that
links the release's `libap`, `librsn_supp`, `libcrypto`, `libcommon`, `libutils` and their
neighbours, with the `-D` switches of `src/ap/Makefile` (its structures change with them) and
without `TEST_FUZZ` (which skips the message checks). Nonces and group keys are new on every run.
