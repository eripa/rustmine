//! NetherNet LAN datagram crypto: HMAC-SHA256 prefix over AES-256-ECB/PKCS#7.

use aes::Aes256;
use aes::cipher::{Block, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit, array::Array};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

const MAC_LEN: usize = 32;
const BLOCK: usize = 16;
/// Smallest valid datagram: MAC plus one ciphertext block.
const MIN_DATAGRAM: usize = MAC_LEN + BLOCK;

/// The constant the LAN key is derived from.
const KEY_CONSTANT: u64 = 0xdead_beef;

/// A datagram that could not be opened.
///
/// Deliberately opaque: padding and MAC failures are indistinguishable to
/// callers, so embedding this module cannot expose a padding oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("datagram could not be opened")]
pub struct InvalidDatagram;

/// Largest datagram `open` accepts, matching the maximum UDP payload.
pub const MAX_OPEN_DATAGRAM: usize = 65_507;

/// Largest plaintext whose sealed datagram still fits [`MAX_OPEN_DATAGRAM`].
///
/// The sealed form is the MAC prefix followed by the padded plaintext, so this
/// is the bound an encoder must respect to produce something `open` accepts.
pub const MAX_SEALED_PLAINTEXT: usize = MAX_OPEN_DATAGRAM - MAC_LEN - BLOCK;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenError {
    TooLarge,
    TooShort,
    BadMac,
    BadPadding,
    BadBlockLength,
}

/// The LAN AES/HMAC key: `SHA-256(LE64(0xdeadbeef))`.
///
/// The LAN key is a protocol constant, not a secret; integrity is against
/// corruption, not attackers.
pub fn key() -> [u8; 32] {
    let digest = Sha256::digest(KEY_CONSTANT.to_le_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

/// Seal a plaintext into a datagram: HMAC prefix, then encrypted padded body.
pub fn seal(plaintext: &[u8]) -> Vec<u8> {
    let key = key();

    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes any key length");
    mac.update(plaintext);
    let tag = mac.finalize().into_bytes();

    let cipher = Aes256::new(&Array::from(key));
    let padded = pad(plaintext);

    let mut datagram = Vec::with_capacity(tag.len() + padded.len());
    datagram.extend_from_slice(&tag);
    for chunk in padded.chunks(BLOCK) {
        let mut block = Block::<Aes256>::try_from(chunk).expect("chunk is one AES block");
        cipher.encrypt_block(&mut block);
        datagram.extend_from_slice(&block);
    }

    datagram
}

/// Open a datagram: decrypt, strip padding, then verify the HMAC over plaintext.
///
/// Every failure is the same [`InvalidDatagram`]; the cause is not exposed.
pub fn open(datagram: &[u8]) -> Result<Vec<u8>, InvalidDatagram> {
    // Checked before `open_inner` so an oversized input allocates nothing.
    if datagram.len() > MAX_OPEN_DATAGRAM {
        return Err(InvalidDatagram);
    }
    open_inner(datagram).map_err(|_| InvalidDatagram)
}

fn open_inner(datagram: &[u8]) -> Result<Vec<u8>, OpenError> {
    if datagram.len() > MAX_OPEN_DATAGRAM {
        return Err(OpenError::TooLarge);
    }
    if datagram.len() < MIN_DATAGRAM {
        return Err(OpenError::TooShort);
    }

    let (tag, ciphertext) = datagram.split_at(MAC_LEN);
    if !ciphertext.len().is_multiple_of(BLOCK) {
        return Err(OpenError::BadBlockLength);
    }

    let key = key();
    let cipher = Aes256::new(&Array::from(key));

    let mut plaintext = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(BLOCK) {
        let mut block = Block::<Aes256>::try_from(chunk).expect("chunk is one AES block");
        cipher.decrypt_block(&mut block);
        plaintext.extend_from_slice(&block);
    }
    let plaintext = unpad(plaintext)?;

    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes any key length");
    mac.update(&plaintext);
    mac.verify_slice(tag).map_err(|_| OpenError::BadMac)?;

    Ok(plaintext)
}

/// PKCS#7 pad; a length that is already a multiple of the block gains a full block.
fn pad(data: &[u8]) -> Vec<u8> {
    let pad = BLOCK - (data.len() % BLOCK);
    let mut padded = Vec::with_capacity(data.len() + pad);
    padded.extend_from_slice(data);
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    padded
}

/// Strip PKCS#7 padding, validating every pad byte.
fn unpad(mut data: Vec<u8>) -> Result<Vec<u8>, OpenError> {
    let Some(&last) = data.last() else {
        return Err(OpenError::BadPadding);
    };
    let pad = last as usize;
    if pad == 0 || pad > BLOCK || pad > data.len() {
        return Err(OpenError::BadPadding);
    }
    if !data[data.len() - pad..].iter().all(|&byte| byte == last) {
        return Err(OpenError::BadPadding);
    }
    data.truncate(data.len() - pad);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpad_rejects_zero_length_and_oversized_padding() {
        assert!(matches!(unpad(vec![0]), Err(OpenError::BadPadding)));
        assert!(matches!(
            unpad(vec![0x05, 0x05]),
            Err(OpenError::BadPadding)
        ));
        assert!(matches!(
            unpad(vec![1, 2, 3, 4]),
            Err(OpenError::BadPadding)
        ));
    }

    #[test]
    fn unpad_strips_valid_padding() {
        assert_eq!(unpad(vec![1, 2, 3, 0x01]).unwrap(), vec![1, 2, 3]);
    }
}
