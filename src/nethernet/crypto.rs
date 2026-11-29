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

/// Errors produced while opening a datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// Shorter than the MAC plus one block.
    #[error("datagram is too short")]
    TooShort,
    /// The HMAC did not verify.
    #[error("HMAC verification failed")]
    BadMac,
    /// PKCS#7 padding was malformed.
    #[error("invalid PKCS#7 padding")]
    BadPadding,
    /// The ciphertext length is not a multiple of the AES block size.
    #[error("ciphertext is not a multiple of the block size")]
    BadBlockLength,
}

/// The LAN AES/HMAC key: `SHA-256(LE64(0xdeadbeef))`.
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
pub fn open(datagram: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if datagram.len() < MIN_DATAGRAM {
        return Err(CryptoError::TooShort);
    }

    let (tag, ciphertext) = datagram.split_at(MAC_LEN);
    if !ciphertext.len().is_multiple_of(BLOCK) {
        return Err(CryptoError::BadBlockLength);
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
    mac.verify_slice(tag).map_err(|_| CryptoError::BadMac)?;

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
fn unpad(mut data: Vec<u8>) -> Result<Vec<u8>, CryptoError> {
    let Some(&last) = data.last() else {
        return Err(CryptoError::BadPadding);
    };
    let pad = last as usize;
    if pad == 0 || pad > BLOCK || pad > data.len() {
        return Err(CryptoError::BadPadding);
    }
    if !data[data.len() - pad..].iter().all(|&byte| byte == last) {
        return Err(CryptoError::BadPadding);
    }
    data.truncate(data.len() - pad);
    Ok(data)
}
