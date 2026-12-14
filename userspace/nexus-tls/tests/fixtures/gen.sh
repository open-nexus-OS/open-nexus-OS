#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# Generates the TLS test chains of nexus-tls (TASK-0193, RFC-0129). Run once; the DER outputs are
# checked in. These are TEST VECTORS, not secrets: no key here protects anything.
# Every certificate is valid 2026-01-01T00:00:00Z .. 2036-01-01T00:00:00Z.
set -euo pipefail
cd "$(dirname "$0")"
NB=20260101000000Z
NA=20360101000000Z
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT

key() { # name alg...
  local n=$1; shift
  openssl genpkey "$@" -out "$T/$n.pem" 2>/dev/null
  openssl pkey -in "$T/$n.pem" -outform DER -out "$n.key.der"
}
ext() { # file: write an extension section
  printf '%s\n' "$2" > "$T/$1.ext"
}
ca_self() { # name cn
  openssl req -new -x509 -key "$T/$1.pem" -subj "/CN=$2" -not_before $NB -not_after $NA \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -sha256 -out "$T/$1.crt.pem"
  openssl x509 -in "$T/$1.crt.pem" -outform DER -out "$1.der"
}
sign() { # name cn issuer extfile digest
  openssl req -new -key "$T/$1.pem" -subj "/CN=$2" -out "$T/$1.csr" 2>/dev/null
  openssl x509 -req -in "$T/$1.csr" -CA "$T/$3.crt.pem" -CAkey "$T/$3.pem" -set_serial "0x$(openssl rand -hex 8)" \
    -not_before $NB -not_after $NA -extfile "$T/$4.ext" "-$5" -out "$T/$1.crt.pem" 2>/dev/null
  openssl x509 -in "$T/$1.crt.pem" -outform DER -out "$1.der"
}
spki() { # name: the full SubjectPublicKeyInfo DER and its SHA-256
  openssl x509 -in "$T/$1.crt.pem" -noout -pubkey | openssl pkey -pubin -outform DER -out "$1.spki.der"
  openssl dgst -sha256 -r "$1.spki.der" | cut -d' ' -f1 > "$1.spki-sha256.hex"
}

ext int   "basicConstraints=critical,CA:TRUE,pathlen:0
keyUsage=critical,keyCertSign,cRLSign"
ext leaf  "basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:fetch.test"
ext other "basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:other.test"
ext rsaleaf "basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:fetch.test"
ext noeku "basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=clientAuth
subjectAltName=DNS:fetch.test"

# ECDSA chain: P-256 root -> P-384 intermediate -> P-256 leaf fetch.test
key ec-root   -algorithm EC -pkeyopt ec_paramgen_curve:P-256
key ec-int    -algorithm EC -pkeyopt ec_paramgen_curve:P-384
key ec-leaf   -algorithm EC -pkeyopt ec_paramgen_curve:P-256
ca_self ec-root "nexus-tls test root ECDSA"
sign ec-int  "nexus-tls test intermediate P-384" ec-root int sha384
sign ec-leaf "fetch.test" ec-int leaf sha384
# Ed25519 leaf under the same intermediate
key ed-leaf -algorithm ED25519
openssl req -new -key "$T/ed-leaf.pem" -subj "/CN=fetch.test" -out "$T/ed-leaf.csr"
openssl x509 -req -in "$T/ed-leaf.csr" -CA "$T/ec-int.crt.pem" -CAkey "$T/ec-int.pem" -set_serial 0x1d25519 \
  -not_before $NB -not_after $NA -extfile "$T/leaf.ext" -sha384 -out "$T/ed-leaf.crt.pem" 2>/dev/null
openssl x509 -in "$T/ed-leaf.crt.pem" -outform DER -out ed-leaf.der
# A leaf for another name, a leaf without serverAuth
key other-leaf -algorithm EC -pkeyopt ec_paramgen_curve:P-256
sign other-leaf "other.test" ec-int other sha384
key noeku-leaf -algorithm EC -pkeyopt ec_paramgen_curve:P-256
sign noeku-leaf "fetch.test" ec-int noeku sha384
# A leaf issued by a non-CA certificate (the fetch.test leaf signs)
key nonca-leaf -algorithm EC -pkeyopt ec_paramgen_curve:P-256
sign nonca-leaf "fetch.test" ec-leaf leaf sha256
# Rogue root and its leaf for the same name
key rogue-root -algorithm EC -pkeyopt ec_paramgen_curve:P-256
key rogue-leaf -algorithm EC -pkeyopt ec_paramgen_curve:P-256
ca_self rogue-root "nexus-tls rogue root"
sign rogue-leaf "fetch.test" rogue-root leaf sha256
# RSA chain: RSA-2048 root -> RSA-2048 leaf; a 1024-bit leaf; a SHA-1-signed leaf
key rsa-root -algorithm RSA -pkeyopt rsa_keygen_bits:2048
key rsa-leaf -algorithm RSA -pkeyopt rsa_keygen_bits:2048
key rsa1024-leaf -algorithm RSA -pkeyopt rsa_keygen_bits:1024
key sha1-leaf -algorithm RSA -pkeyopt rsa_keygen_bits:2048
ca_self rsa-root "nexus-tls test root RSA"
sign rsa-leaf "fetch.test" rsa-root rsaleaf sha256
sign rsa1024-leaf "fetch.test" rsa-root rsaleaf sha256
sign sha1-leaf "fetch.test" rsa-root rsaleaf sha1

for n in ec-root ec-int ec-leaf rsa-root rsa-leaf ed-leaf rogue-root; do spki $n; done
echo "generated $(ls *.der | wc -l) DER files"
