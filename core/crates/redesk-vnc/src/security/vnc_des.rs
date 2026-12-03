//! VNC authentication (RFC 6143 §7.2.2): the server sends 16 random bytes, the client returns
//! them DES-encrypted (ECB, two blocks) with a key made from the password.
//!
//! Quirk of the scheme: every key byte has its bits reversed (bit 0 becomes bit 7) before use,
//! and only the first 8 password bytes count (shorter passwords are zero padded). DES with a
//! 56-bit key and a visible challenge/response is weak; it is only offered over TLS, an SSH
//! tunnel, or after an explicit `allow_unencrypted` opt-in.

use des::Des;
use des::cipher::{BlockCipherEncrypt, KeyInit};
use zeroize::Zeroizing;

/// Password length the protocol uses.
pub const KEY_LEN: usize = 8;

/// Builds the DES key from the password bytes: first 8 bytes, zero padded, bits reversed.
pub fn key_from_password(password: &[u8]) -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    for (slot, b) in key.iter_mut().zip(password) {
        *slot = b.reverse_bits();
    }
    key
}

/// True when the password has more bytes than VNC authentication uses (the rest is ignored).
pub fn is_truncated(password: &[u8]) -> bool {
    password.len() > KEY_LEN
}

/// Encrypts the 16-byte challenge with the VNC password key.
pub fn response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    // The key is derived from the password: wipe it when done.
    let key = Zeroizing::new(key_from_password(password));
    des_ecb(&key, challenge)
}

fn des_ecb(key: &[u8; KEY_LEN], data: &[u8; 16]) -> [u8; 16] {
    // A DES key of exactly 8 bytes is always accepted.
    let cipher = Des::new(&(*key).into());
    let mut out = *data;
    for block in out.as_chunks_mut::<KEY_LEN>().0 {
        let mut arr = (*block).into();
        cipher.encrypt_block(&mut arr);
        block.copy_from_slice(&arr);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Classic DES known-answer test (FIPS 46 worked example): key 133457799BBCDFF1,
    /// plaintext 0123456789ABCDEF, ciphertext 85E813540F0AB405.
    const KEY: [u8; 8] = [0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
    const PLAIN: [u8; 8] = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
    const CIPHER: [u8; 8] = [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05];

    #[test]
    fn des_known_answer() {
        let mut challenge = [0u8; 16];
        challenge[..8].copy_from_slice(&PLAIN);
        challenge[8..].copy_from_slice(&PLAIN);
        let out = des_ecb(&KEY, &challenge);
        assert_eq!(&out[..8], &CIPHER);
        assert_eq!(&out[8..], &CIPHER, "ECB: equal blocks give equal output");
    }

    #[test]
    fn password_bytes_have_their_bits_reversed() {
        // 'p' = 0111_0000 -> 0000_1110.
        assert_eq!(key_from_password(b"p")[0], 0x0E);
        assert_eq!(key_from_password(b"abc"), {
            let mut k = [0u8; 8];
            k[0] = 0x86;
            k[1] = 0x46;
            k[2] = 0xC6;
            k
        });
        // The inverse of the reversal turns the KAT key into a "password".
        let password: Vec<u8> = KEY.iter().map(|b| b.reverse_bits()).collect();
        assert_eq!(key_from_password(&password), KEY);
        let mut challenge = [0u8; 16];
        challenge[..8].copy_from_slice(&PLAIN);
        assert_eq!(&response(&password, &challenge)[..8], &CIPHER);
    }

    #[test]
    fn long_passwords_truncate_to_eight_bytes() {
        assert!(is_truncated(b"123456789"));
        assert!(!is_truncated(b"12345678"));
        assert_eq!(
            key_from_password(b"12345678-extra"),
            key_from_password(b"12345678")
        );
    }
}
