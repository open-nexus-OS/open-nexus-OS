---
schema: 1
title: "WPA3: a home network's password proven, never sent"
role: guide
subsystem: networking
sources: [userspace/nexus-wlan/src/sae.rs, userspace/nexus-wlan/src/sae, userspace/nexus-wlan/src/station/enter.rs, userspace/nexus-wlan/src/secret.rs]
contracts: [RFC-0136, RFC-0138]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# WPA3: a home network's password proven, never sent

> **Use this when** you work on how a network with WPA3 is joined, or on what a save leaves for it.
> **Read next** — [wifi.md](wifi.md) (the station around it), [../security/vault.md](../security/vault.md)

## The exchange

WPA3 for a home network is SAE (IEEE 802.11-2020, 12.4): both sides prove that they know the
password without sending anything a listener could test passwords against. The station does it
one way only: hash-to-element, group 19 (P-256), protected management frames required.

| Step | Where | What |
|---|---|---|
| save | settingsd, `secret::Use::derive` | the password and the network's name become a point on the curve (PT). The password goes to the vault's `reveal` part, the point to its `use` part. The driver never holds a password |
| what the driver reads | `secret::Use::read` | the `use` part by its length: 32 bytes the key of WPA2, 64 the point, 96 both. Any other length, or a point that is not on the curve, is no secret at all |
| choose | `station/enter.rs` | per access point, once: WPA3 where the access point offers it with hash-to-element and protected management frames and the point is here, else WPA2 where the network was saved as WPA2 and its key is here |
| commit, confirm | `sae.rs`, `sae/wire.rs` | two frames each way in the authentication step; a token the access point demands is carried back; three tries for the whole exchange |
| the arithmetic | `sae/group.rs` | the only file that touches the curve. What comes from the air is checked before it is used (range, on the curve); no secret takes a path that depends on its value; every secret is wiped when it is dropped |
| the key handshake | `rsn.rs` | as with WPA2, with the exchange's key. The extension element the beacon carried must come back unchanged in the third message |

## A saved network and what is joined

Saved as WPA2 with a passphrase, the vault holds the key and the point, and each access point is
entered the strongest way it offers. Saved as WPA2 with 64 digits, there is no password to make a
point from, so WPA2 alone. Saved as WPA3, the vault holds the point alone: no key of WPA2 exists
that anything could fall back on.

## What it refuses, each with its `test_reject_*`

A commit that is our own sent back, a scalar outside 2..q, an element off the curve or with a
coordinate beyond the prime, another group, the other method's status, a shared point at infinity, a
confirm that does not hold or comes before a commit, a token longer than its bound, token demands
without end. A refused frame changes nothing: the exchange prints the same and still runs to its
end. Beyond the exchange: WPA3 without protected management frames or without hash-to-element, a
WPA2 join of a network saved as WPA3, a third key message with another extension element, and WPA2
at an access point where WPA3 just failed. A failed exchange ends the try at that access point; the
next one of the network is tried, never the same one another way.

## How a failed exchange reads

No answer to the commit is `Timeout`. Our confirm out and no valid one back, three times, is
`WrongKey`: an access point drops a proof that does not hold. "None of your groups" is
`Unsupported`, any other status and tokens without end are `Refused`.

## What is fresh

The two secret numbers of a commit come from the entropy of this join (the seed the driver fetches
once per join from rngd) and a count that moves with every exchange: the same pair is never used for
two commits, and a commit that is sent again is the same commit. Without a seed the driver hands the
station no secret at all.

## Not built

The looping method of the first WPA3 years (an access point without hash-to-element is listed as one
that cannot be joined), other groups, a password identifier, a cached key for a quick return
(PMKSA), SAE-PK, the 6 GHz band's rules.

## Its proof

```bash
cargo test -p nexus-wlan --test sae        # the standard's vectors, every refusal
cargo test -p nexus-wlan-model --test sae  # whole joins against the model's access point
just ci-os-wlan-sim                        # joined on QEMU with `join (sec=sae`, at both boots
```

The vectors are IEEE 802.11-2020 Annex J.10: the point of a password, a commit, the keys and the
key's name. The model's access point writes its side of the exchange on its own and shares only the
curve arithmetic with the station.
