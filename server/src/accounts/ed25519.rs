//! Whether 32 bytes are a good public key of Ed25519. Half of all numbers are no
//! point of its curve, and no signature of such a key is ever right. The library
//! only finds out when it checks one, and does not say it before.
//!
//! These keys are public, so this does not have to take the same time for all.

/// A number below 2^256, the lowest part first. It counts modulo 2^255 - 19, and
/// may be above it.
type Number = [u64; 4];

const ZERO: Number = [0; 4];
const ONE: Number = [1, 0, 0, 0];
/// 2^255 - 20.
const MINUS_ONE: Number = [u64::MAX - 19, u64::MAX, u64::MAX, u64::MAX >> 1];
/// The `d` of the curve, from RFC 8032.
const D: Number =
    [0x75eb_4dca_1359_78a3, 0x0070_0a4d_4141_d8ab, 0x8cc7_4079_7779_e898, 0x5203_6cee_2b6f_fe73];
/// 2^254 - 10, half of 2^255 - 20.
const HALF: Number = [u64::MAX - 9, u64::MAX, u64::MAX, u64::MAX >> 2];

/// `a * b + c`.
fn multiply_add(a: Number, b: Number, c: Number) -> Number {
    let mut wide = [0; 8];
    wide[..4].copy_from_slice(&c);
    for (i, a) in a.into_iter().enumerate() {
        let mut carry = 0;
        for (j, b) in b.into_iter().enumerate() {
            carry += u128::from(a) * u128::from(b) + u128::from(wide[i + j]);
            wide[i + j] = carry as u64;
            carry >>= 64;
        }
        wide[i + 4] = carry as u64;
    }
    // 2^256 counts as 38, so the upper half comes back 38 times in the lower one.
    let [mut low, mut high] = [ZERO; 2];
    low.copy_from_slice(&wide[..4]);
    high.copy_from_slice(&wide[4..]);
    while high != ZERO {
        let mut carry = 0;
        for (low, high) in low.iter_mut().zip(high) {
            carry += u128::from(high) * 38 + u128::from(*low);
            *low = carry as u64;
            carry >>= 64;
        }
        high = [carry as u64, 0, 0, 0];
    }
    low
}

/// By the criterion of Euler: to the power of half of all the numbers, a square
/// is 1. Never true for 0.
fn is_square(number: Number) -> bool {
    let mut power = ONE;
    for bit in (0..255).rev() {
        power = multiply_add(power, power, ZERO);
        if HALF[bit / 64] >> (bit % 64) & 1 == 1 {
            power = multiply_add(power, number, ZERO);
        }
    }
    is_one(power)
}

/// There are three ways to write 1 below 2^256.
fn is_one(number: Number) -> bool {
    let [low, middle @ .., high] = number;
    number == ONE
        || (low, middle, high) == (u64::MAX - 17, [u64::MAX; 2], u64::MAX >> 1)
        || (low, middle, high) == (u64::MAX - 36, [u64::MAX; 2], u64::MAX)
}

/// The key is `y`, and the last bit says which of two `x`. They exist if their
/// square, `(y² - 1) / (d y² + 1)`, is one. The eight points that lead nowhere,
/// where `y (y² - 1) (d y⁴ + 2 y² - 1)` is 0, are refused too: everybody can sign
/// for them.
pub fn is_good(key: [u8; 32]) -> bool {
    let mut y = ZERO;
    for (part, bytes) in y.iter_mut().zip(key.as_chunks().0) {
        *part = u64::from_le_bytes(*bytes);
    }
    y[3] &= u64::MAX >> 1;
    // Another way to write a number that is lower.
    if y[0] >= u64::MAX - 18 && y[1..] == MINUS_ONE[1..] {
        return false;
    }
    let y2 = multiply_add(y, y, ZERO);
    let above = multiply_add(y2, ONE, MINUS_ONE);
    let below = multiply_add(D, y2, ONE);
    let nowhere = multiply_add(y, multiply_add(y2, multiply_add(below, ONE, ONE), MINUS_ONE), ZERO);
    // A quotient is a square when the product is one, and one square more changes
    // nothing, unless it is 0.
    let product = multiply_add(above, below, ZERO);
    is_square(multiply_add(product, multiply_add(nowhere, nowhere, ZERO), ZERO))
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::{
        error::Unspecified,
        signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
    };

    use super::*;

    fn bytes(number: Number) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (to, from) in bytes.as_chunks_mut().0.iter_mut().zip(number) {
            *to = from.to_le_bytes();
        }
        bytes
    }

    /// One bit for each of 64 keys, computed apart, by a program with whole numbers of any size.
    #[test]
    fn half_of_the_numbers_are_no_key() {
        let which = |key: &dyn Fn(u32) -> Number| {
            (0..64).fold(0_u64, |all, i| all | u64::from(is_good(bytes(key(i)))) << i)
        };
        assert_eq!(which(&|i| [u64::from(i), 0, 0, 0]), 0xf7d9_1dab_7fad_c678);
        let below = |i| [MINUS_ONE[0] - u64::from(i), MINUS_ONE[1], MINUS_ONE[2], MINUS_ONE[3]];
        assert_eq!(which(&below), 0x7bec_8ed5_bfd6_e33c);
        let power_of_16 = |i: u32| {
            let mut number = ZERO;
            number[i as usize / 16] = 1 << (i % 16 * 4);
            number
        };
        assert_eq!(which(&power_of_16), 0xa13a_c94d_e42d_f736);
        // Either `x`.
        for i in 0..64 {
            let mut other = bytes(below(i));
            other[31] |= 0x80;
            assert_eq!(is_good(other), is_good(bytes(below(i))), "{i}");
        }
        // 2^255 - 19 and what comes after it, which would be a second way to write 0 to 18.
        for i in 0..19 {
            let number = [MINUS_ONE[0] + 1 + i, MINUS_ONE[1], MINUS_ONE[2], MINUS_ONE[3]];
            assert!(!is_good(bytes(number)), "{i}");
        }
    }

    #[test]
    fn one_is_known_however_it_is_written() {
        // Each is 2^255 - 19 more than the one before.
        let forms = [
            ONE,
            [u64::MAX - 17, u64::MAX, u64::MAX, u64::MAX >> 1],
            [u64::MAX - 36, u64::MAX, u64::MAX, u64::MAX],
        ];
        for form in forms {
            assert!(is_one(form), "{form:x?}");
            assert!(!is_one([form[0] - 1, form[1], form[2], form[3]]), "{form:x?}");
            // The same number, whatever comes out of it.
            assert!(is_one(multiply_add(form, form, ZERO)), "{form:x?}");
        }
    }

    #[test]
    fn a_real_key_is_good() -> Result<(), Unspecified> {
        for _ in 0..200 {
            let pair = Ed25519KeyPair::generate()?;
            assert!(pair.public_key().as_ref().try_into().is_ok_and(is_good));
        }
        Ok(())
    }

    #[test]
    fn a_key_for_which_everybody_can_sign_is_refused() {
        // For the number 1, the signature that is this same number is right for all texts.
        let one = bytes(ONE);
        let signature = [one, [0; 32]].concat();
        let key = UnparsedPublicKey::new(&ED25519, one);
        assert!(key.verify(b"any text", &signature).is_ok());

        // The two last ones only lead nowhere after eight steps.
        let eight = [
            [
                0xb027_b2c2_8f95_e826,
                0xf098_eff2_89f4_c345,
                0x3933_c6d3_05ac_dfd5,
                0x05fc_536d_8802_38b1,
            ],
            [
                0x4fd8_4d3d_706a_17c7,
                0x0f67_100d_760b_3cba,
                0xc6cc_392c_fa53_202a,
                0x7a03_ac92_77fd_c74e,
            ],
        ];
        for number in [ONE, MINUS_ONE, ZERO, eight[0], eight[1]] {
            let mut other = bytes(number);
            other[31] |= 0x80;
            assert!(!is_good(bytes(number)) && !is_good(other), "{number:x?}");
        }
    }
}
