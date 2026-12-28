// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the arithmetic of SAE on group 19 (the 256-bit prime curve): the point a password
//! gives (hash-to-element), the element of two addresses, one side's commit, the point both sides
//! share and the keys of it. The only file that touches the curve.
//!
//! Three rules carry it. A byte from the air becomes a scalar or a point in [`Peer::read`] alone,
//! which refuses what is out of range or off the curve; every function that multiplies takes a
//! [`Peer`]. No secret takes a path whose time depends on it: the constant-time multiplication and
//! addition only, never a helper that names itself variable. Every type that holds a secret wipes
//! it when dropped and prints nothing of it.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P6)
//! TEST_COVERAGE: unit tests below (the standard's vectors: element, commit, keys; `test_reject_*`)

use core::fmt;
use core::ops::Neg;

use hkdf::HkdfExtract;
use hmac::{Hmac, Mac};
use p256::elliptic_curve::array::Array;
use p256::elliptic_curve::consts::U48;
use p256::elliptic_curve::ops::{Reduce, ReduceNonZero};
use p256::elliptic_curve::point::AffineCoordinates;
use p256::elliptic_curve::PrimeField;
use p256::hash2curve::MapToCurve;
use p256::{AffinePoint, FieldBytes, NistP256, ProjectivePoint, Scalar};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::addr::Addr;
use crate::crypto::{kdf_sha256, keyed, Secret};

/// A scalar on the air: 32 bytes, big-endian.
pub const SCALAR: usize = 32;
/// An element on the air: both coordinates.
pub const ELEMENT: usize = 64;
/// How often a commit's scalars are drawn before the seed counts as broken. One draw fails with
/// a chance of about 2^-254.
const DRAWS: u8 = 4;

/// The point of a network: what its name and its password give (PT). Whoever holds it can guess
/// passwords against it, so it is kept like a key.
#[derive(Clone)]
pub struct Point(AffinePoint);

impl Point {
    /// The point of the network `name` for `passphrase` (hash-to-element, no identifier).
    #[must_use]
    pub fn derive(passphrase: &[u8], name: &[u8]) -> Point {
        Point::derive_with(passphrase, &[], name)
    }

    /// As [`Point::derive`], with a password identifier behind the password.
    fn derive_with(passphrase: &[u8], identifier: &[u8], name: &[u8]) -> Point {
        let mut extract = HkdfExtract::<Sha256>::new(Some(name));
        extract.input_ikm(passphrase);
        extract.input_ikm(identifier);
        let (mut seed, expand) = extract.finalize();
        seed.as_mut_slice().zeroize();
        let part = |label: &[u8]| {
            let mut wide = Array::<u8, U48>::default();
            // The only error is an output longer than the hash allows, which 48 bytes are not.
            let filled = expand.expand(label, wide.as_mut_slice()).is_ok();
            debug_assert!(filled);
            let element = <NistP256 as MapToCurve>::FieldElement::reduce(&wide);
            wide.as_mut_slice().zeroize();
            NistP256::map_to_curve(element)
        };
        let sum = part(b"SAE Hash to Element u1 P1") + part(b"SAE Hash to Element u2 P2");
        Point(sum.to_affine())
    }

    /// A stored point; `None` when the bytes are no point of the curve.
    #[must_use]
    pub fn read(bytes: &[u8; ELEMENT]) -> Option<Point> {
        on_curve(bytes).map(Point)
    }

    /// The point as it is stored: both coordinates. The caller wipes `out`.
    pub fn write(&self, out: &mut [u8; ELEMENT]) {
        write_point(&self.0, out);
    }
}

impl Drop for Point {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl PartialEq for Point {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl Eq for Point {}

impl fmt::Debug for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Point(64 bytes)")
    }
}

/// The element of one network between two addresses (PWE): as secret as the point it is made of.
pub struct Pwe(ProjectivePoint);

impl Pwe {
    /// The element for `point` between the addresses `a` and `b`, in either order.
    #[must_use]
    pub fn new(point: &Point, a: Addr, b: Addr) -> Pwe {
        let (high, low) = if a > b { (a, b) } else { (b, a) };
        let mut mac: Hmac<Sha256> = keyed(&[0; 32]);
        mac.update(&high.0);
        mac.update(&low.0);
        // 1..q: the addresses are public, and so is this value.
        let value = Scalar::reduce_nonzero(&mac.finalize().into_bytes());
        Pwe(point.0 * value)
    }
}

impl Drop for Pwe {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Pwe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pwe")
    }
}

/// One side's commit: the secret scalar it keeps and the two values it sends.
pub struct Commit {
    rand: Scalar,
    /// `(rand + mask) mod q`: sent.
    sum: Scalar,
    scalar: [u8; SCALAR],
    element: [u8; ELEMENT],
}

impl Commit {
    /// A commit with scalars nobody has seen: they come from `seed` and `counter`, which moves on
    /// with every pair drawn, so no pair is made twice from one seed. `None`: the seed gives no
    /// usable pair, which no seed with entropy does.
    #[must_use]
    pub fn new(pwe: &Pwe, seed: &Secret<32>, counter: &mut u64) -> Option<Commit> {
        for _ in 0..DRAWS {
            let draw = |label: &[u8]| {
                let mut wide = Array::<u8, U48>::default();
                kdf_sha256(seed.expose(), label, &counter.to_le_bytes(), wide.as_mut_slice());
                let scalar = <Scalar as Reduce<Array<u8, U48>>>::reduce(&wide);
                wide.as_mut_slice().zeroize();
                scalar
            };
            let (rand, mask) = (draw(b"sae rand"), draw(b"sae mask"));
            *counter = counter.wrapping_add(1);
            if let Some(commit) = Commit::from_scalars(pwe, rand, mask) {
                return Some(commit);
            }
        }
        None
    }

    /// The commit of `rand` and `mask`; `None` when one of them or their sum is below 2.
    fn from_scalars(pwe: &Pwe, mut rand: Scalar, mut mask: Scalar) -> Option<Commit> {
        let sum = rand + mask;
        let small = |scalar: &Scalar| scalar.ct_eq(&Scalar::ZERO) | scalar.ct_eq(&Scalar::ONE);
        let usable = !bool::from(small(&rand) | small(&mask) | small(&sum));
        let mut hidden = (pwe.0 * mask).neg().to_affine();
        mask.zeroize();
        let mut commit = Commit { rand, sum, scalar: sum.to_repr().0, element: [0; ELEMENT] };
        rand.zeroize();
        write_point(&hidden, &mut commit.element);
        hidden.zeroize();
        usable.then_some(commit)
    }

    /// The scalar to send.
    #[must_use]
    pub fn scalar(&self) -> &[u8; SCALAR] {
        &self.scalar
    }

    /// The element to send.
    #[must_use]
    pub fn element(&self) -> &[u8; ELEMENT] {
        &self.element
    }

    /// The keys this commit and the peer's give. `None`: the point both sides would share is the
    /// point at infinity, which only a forged commit gives.
    #[must_use]
    pub fn keys(&self, pwe: &Pwe, peer: &Peer) -> Option<Keys> {
        // Two operations: the helper that does both at once runs in variable time.
        let mut shared = ((pwe.0 * peer.scalar + peer.element) * self.rand).to_affine();
        let infinity: bool = shared.is_identity().into();
        let mut x = shared.x();
        shared.zeroize();
        let keys = (!infinity).then(|| {
            let mut mac: Hmac<Sha256> = keyed(&[0; 32]);
            mac.update(&x);
            let mut seed = mac.finalize().into_bytes();
            let mut both = Zeroizing::new([0u8; 64]);
            kdf_sha256(&seed, b"SAE KCK and PMK", &self.context(peer), &mut *both);
            seed.as_mut_slice().zeroize();
            let (confirm, key) = both.split_at(32);
            Secret::read(confirm).zip(Secret::read(key)).map(|(confirm, key)| Keys { confirm, key })
        });
        x.as_mut_slice().zeroize();
        keys.flatten()
    }

    /// `(scalar + peer scalar) mod q`: what the keys are bound to, and whose first half names them.
    fn context(&self, peer: &Peer) -> [u8; SCALAR] {
        (self.sum + peer.scalar).to_repr().0
    }
}

impl Drop for Commit {
    fn drop(&mut self) {
        self.rand.zeroize();
    }
}

impl fmt::Debug for Commit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Commit")
    }
}

/// Why the other side's commit is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// The scalar is not in `2..q`.
    Scalar,
    /// A coordinate is not below the prime, or the two are no point of the curve.
    Element,
}

/// The other side's scalar and element, checked: the only way bytes from the air get here.
#[derive(Clone, Copy)]
pub struct Peer {
    scalar: Scalar,
    element: AffinePoint,
}

impl Peer {
    pub fn read(scalar: &[u8; SCALAR], element: &[u8; ELEMENT]) -> Result<Peer, Bad> {
        let scalar = Option::<Scalar>::from(Scalar::from_repr(FieldBytes::from(*scalar)))
            .filter(|scalar| *scalar != Scalar::ZERO && *scalar != Scalar::ONE)
            .ok_or(Bad::Scalar)?;
        let element = on_curve(element).ok_or(Bad::Element)?;
        Ok(Peer { scalar, element })
    }
}

impl fmt::Debug for Peer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Peer")
    }
}

/// What an exchange agreed: the key that proves it and the key it was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    confirm: Secret<32>,
    key: Secret<32>,
}

impl Keys {
    /// The proof of the side whose commit is `scalar` and `element`, to the side whose commit is
    /// `their_scalar` and `their_element`, as the `count`th it sends.
    #[must_use]
    pub fn proof(
        &self,
        count: u16,
        scalar: &[u8; SCALAR],
        element: &[u8; ELEMENT],
        their_scalar: &[u8; SCALAR],
        their_element: &[u8; ELEMENT],
    ) -> [u8; 32] {
        let mut mac: Hmac<Sha256> = keyed(self.confirm.expose());
        mac.update(&count.to_le_bytes());
        mac.update(scalar);
        mac.update(element);
        mac.update(their_scalar);
        mac.update(their_element);
        mac.finalize().into_bytes().0
    }

    /// The key the key handshake proves.
    #[must_use]
    pub fn key(&self) -> Secret<32> {
        self.key.clone()
    }
}

/// The point of two coordinates; `None` when one is not below the prime or they are off the curve.
/// No pair of coordinates is the point at infinity.
fn on_curve(bytes: &[u8; ELEMENT]) -> Option<AffinePoint> {
    let (x, y) = bytes.split_at(SCALAR);
    let (x, y) = (FieldBytes::try_from(x).ok()?, FieldBytes::try_from(y).ok()?);
    AffinePoint::from_coordinates(&x, &y).into()
}

fn write_point(point: &AffinePoint, out: &mut [u8; ELEMENT]) {
    let (x, y) = out.split_at_mut(SCALAR);
    x.copy_from_slice(&point.x());
    y.copy_from_slice(&point.y());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let pairs = text.as_bytes().chunks(2).map(|pair| core::str::from_utf8(pair).unwrap());
        pairs.map(|pair| u8::from_str_radix(pair, 16).unwrap()).collect()
    }

    /// A line of the standard's example (tests/vectors/sae.txt).
    fn vector(name: &str) -> &'static str {
        let lines = include_str!("../../tests/vectors/sae.txt").lines();
        let found = lines.filter_map(|line| line.strip_prefix(name)?.strip_prefix(" = ")).next();
        found.unwrap_or_else(|| panic!("no line {name}"))
    }

    fn bytes<const N: usize>(name: &str) -> [u8; N] {
        hex(vector(name)).try_into().unwrap()
    }

    fn scalar(name: &str) -> Scalar {
        Scalar::from_repr(FieldBytes::from(bytes::<32>(name))).unwrap()
    }

    /// The example's exchange: its commit of ours is given with the scalars it came from, so the
    /// element it was made on follows from it: `-(mask^-1 * element)`.
    fn exchange() -> (Pwe, Commit, Peer) {
        let ours: [u8; 98] = bytes("commit.ours");
        let element = on_curve(ours[34..].try_into().unwrap()).unwrap();
        let unmasked = Option::<Scalar>::from(scalar("mask").invert()).unwrap();
        let pwe = Pwe((element * unmasked).neg());
        let commit = Commit::from_scalars(&pwe, scalar("rand"), scalar("mask")).unwrap();
        let theirs: [u8; 98] = bytes("commit.peer");
        let peer = Peer::read(theirs[2..34].try_into().unwrap(), theirs[34..].try_into().unwrap());
        (pwe, commit, peer.unwrap())
    }

    #[test]
    fn the_standards_password_gives_the_standards_element() {
        let name = vector("name").as_bytes();
        let point = Point::derive_with(vector("password").as_bytes(), b"psk4internet", name);
        assert_eq!(vector("identifier"), "psk4internet");
        let (a, b) = (Addr(bytes("pt.address_1")), Addr(bytes("pt.address_2")));
        let mut element = [0u8; ELEMENT];
        for pwe in [Pwe::new(&point, a, b), Pwe::new(&point, b, a)] {
            write_point(&pwe.0.to_affine(), &mut element);
            assert_eq!(element[..32], bytes::<32>("pwe.x"));
            assert_eq!(element[32..], bytes::<32>("pwe.y"));
        }
        // The point goes to the vault and comes back the same; without the identifier it is
        // another one.
        let mut stored = [0u8; ELEMENT];
        point.write(&mut stored);
        assert!(Point::read(&stored).unwrap() == point);
        assert!(Point::derive(vector("password").as_bytes(), name) != point);
    }

    #[test]
    fn the_standards_scalars_give_its_commit_and_its_keys() {
        let (pwe, commit, peer) = exchange();
        let ours: [u8; 98] = bytes("commit.ours");
        assert_eq!(ours[..2], [19, 0]);
        assert_eq!(commit.scalar()[..], ours[2..34]);
        assert_eq!(commit.element()[..], ours[34..]);
        let keys = commit.keys(&pwe, &peer).unwrap();
        assert_eq!(keys.confirm.expose(), &bytes::<32>("kck"));
        assert_eq!(keys.key().expose(), &bytes::<32>("pmk"));
        assert_eq!(commit.context(&peer)[..16], bytes::<16>("pmkid"));
    }

    #[test]
    fn a_seed_gives_a_commit_once_and_another_one_the_next_time() {
        let (pwe, ..) = exchange();
        let (seed, mut counter) = (Secret::new([7; 32]), 0);
        let first = Commit::new(&pwe, &seed, &mut counter).unwrap();
        let second = Commit::new(&pwe, &seed, &mut counter).unwrap();
        assert_eq!(counter, 2);
        assert!(first.scalar() != second.scalar() && first.element() != second.element());
        let again = Commit::new(&pwe, &seed, &mut 0).unwrap();
        assert!(again.scalar() == first.scalar() && again.element() == first.element());
        let other = Commit::new(&pwe, &Secret::new([8; 32]), &mut 0).unwrap();
        assert!(other.scalar() != first.scalar());
        // What is sent is a scalar and a point the other side takes.
        assert!(Peer::read(first.scalar(), first.element()).is_ok());
    }

    #[test]
    fn test_reject_scalars_below_two() {
        let (pwe, ..) = exchange();
        let two = Scalar::ONE + Scalar::ONE;
        assert!(Commit::from_scalars(&pwe, two, two).is_some());
        for (rand, mask) in [
            (Scalar::ZERO, two),
            (Scalar::ONE, two),
            (two, Scalar::ZERO),
            (two, Scalar::ONE),
            (two, two.neg()),
            (two, Scalar::ONE - two),
        ] {
            assert!(Commit::from_scalars(&pwe, rand, mask).is_none());
        }
    }

    #[test]
    fn test_reject_commit_scalar_out_of_range() {
        let theirs: [u8; 98] = bytes("commit.peer");
        let element: &[u8; 64] = theirs[34..].try_into().unwrap();
        let order = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
        let mut one = [0u8; 32];
        one[31] = 1;
        let mut last = <[u8; 32]>::try_from(&order[..]).unwrap();
        last[31] -= 1;
        for bad in [[0u8; 32], one, order[..].try_into().unwrap(), [0xff; 32]] {
            assert_eq!(Peer::read(&bad, element).err(), Some(Bad::Scalar));
        }
        let mut two = one;
        two[31] = 2;
        assert!(Peer::read(&two, element).is_ok() && Peer::read(&last, element).is_ok());
    }

    #[test]
    fn test_reject_commit_element_off_the_curve() {
        let theirs: [u8; 98] = bytes("commit.peer");
        let scalar: &[u8; 32] = theirs[2..34].try_into().unwrap();
        let good: [u8; 64] = theirs[34..].try_into().unwrap();
        assert!(Peer::read(scalar, &good).is_ok());
        // Every single bit of a coordinate changed gives no point; neither do the coordinates of
        // nothing, nor the two exchanged.
        for bit in 0..512 {
            let mut bad = good;
            bad[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(Peer::read(scalar, &bad).err(), Some(Bad::Element), "bit {bit}");
        }
        let exchanged: [u8; 64] = [&good[32..], &good[..32]].concat().try_into().unwrap();
        for bad in [[0u8; 64], [0xff; 64], exchanged] {
            assert_eq!(Peer::read(scalar, &bad).err(), Some(Bad::Element));
            assert!(Point::read(&bad).is_none());
        }
    }

    #[test]
    fn test_reject_commit_coordinate_beyond_the_prime() {
        let theirs: [u8; 98] = bytes("commit.peer");
        let scalar: &[u8; 32] = theirs[2..34].try_into().unwrap();
        // A point with a small x: x + p is the same number to arithmetic that does not look.
        let prime = hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let small = |last: u8| {
            let mut x = FieldBytes::default();
            x[31] = last;
            let even = subtle::Choice::from(0);
            let point = p256::elliptic_curve::point::DecompressPoint::decompress(&x, even);
            Option::<AffinePoint>::from(point)
        };
        let point = (1..=255).find_map(small).unwrap();
        let mut good = [0u8; 64];
        write_point(&point, &mut good);
        assert!(Peer::read(scalar, &good).is_ok());
        let mut beyond = good;
        let mut carry = 0u16;
        for at in (0..32).rev() {
            let sum = u16::from(good[at]) + u16::from(prime[at]) + carry;
            (beyond[at], carry) = (sum as u8, sum >> 8);
        }
        assert_eq!(carry, 0, "x + p still fits 32 bytes");
        assert_eq!(Peer::read(scalar, &beyond).err(), Some(Bad::Element));
        let prime_itself: [u8; 64] = [&prime[..], &good[32..]].concat().try_into().unwrap();
        assert_eq!(Peer::read(scalar, &prime_itself).err(), Some(Bad::Element));
    }

    #[test]
    fn test_reject_shared_point_at_infinity() {
        let (pwe, commit, _) = exchange();
        // A commit made so that `scalar * PWE + element` is nothing: only who knows the element of
        // the password can make it, and it must still give no key.
        let theirs: [u8; 98] = bytes("commit.peer");
        let scalar: &[u8; 32] = theirs[2..34].try_into().unwrap();
        let value = Scalar::from_repr(FieldBytes::from(*scalar)).unwrap();
        let mut element = [0u8; 64];
        write_point(&(pwe.0 * value).neg().to_affine(), &mut element);
        let forged = Peer::read(scalar, &element).unwrap();
        assert!(commit.keys(&pwe, &forged).is_none());
    }

    #[test]
    fn nothing_of_the_group_prints_a_scalar_a_point_or_a_key() {
        let (pwe, commit, peer) = exchange();
        let keys = commit.keys(&pwe, &peer).unwrap();
        let point = Point::derive(b"made-up phrase", b"made-up");
        let printed = std::format!("{pwe:?} {commit:?} {peer:?} {keys:?} {point:?}");
        let keys = "Keys { confirm: Secret(32 bytes), key: Secret(32 bytes) }";
        assert_eq!(printed, std::format!("Pwe Commit Peer {keys} Point(64 bytes)"));
    }
}
