use aes::Aes256;
use cipher::array::Array;
use cipher::{BlockCipherEncrypt, KeyInit};
use rustmine::nethernet::crypto::{InvalidDatagram, MAX_OPEN_DATAGRAM, key, open, seal};

const KEY: &str = "eed4c37861936c6ebb91ab9d195c1b489de46362d3bb8e30d8aab08bf217e6f3";
const REQUEST_PLAINTEXT: &str = "1200000001000000000000000000000000000000";
const REQUEST_DATAGRAM: &str = "acb5442ee5082a84a7d8a98e8033328671a178be0140f09dd1b620e43a4d154c029de6efe70735c4bbe7043306708f17ff0f8709e13bf6858e2051c321db615e";

#[test]
fn key_matches_sha256_of_le_deadbeef() {
    assert_eq!(hex::encode(key()), KEY);
}

#[test]
fn aes256_ecb_matches_nist_vector() {
    let key =
        hex::decode("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4").unwrap();
    let block: [u8; 16] = hex::decode("6bc1bee22e409f96e93d7e117393172a")
        .unwrap()
        .try_into()
        .unwrap();
    let mut block = Array::from(block);
    let cipher = Aes256::new_from_slice(&key).unwrap();
    cipher.encrypt_block(&mut block);
    assert_eq!(hex::encode(block), "f3eed1bdb5d2a03c064b5a7e3db181f8");
}

#[test]
fn seal_matches_discovery_request_fixture() {
    let plaintext = hex::decode(REQUEST_PLAINTEXT).unwrap();
    assert_eq!(hex::encode(seal(&plaintext)), REQUEST_DATAGRAM);
}

#[test]
fn open_accepts_fixture_and_roundtrips() {
    let plaintext = hex::decode(REQUEST_PLAINTEXT).unwrap();
    let datagram = hex::decode(REQUEST_DATAGRAM).unwrap();
    assert_eq!(open(&datagram).unwrap(), plaintext);
}

#[test]
fn open_rejects_tampered_mac_and_short_input() {
    let mut datagram = hex::decode(REQUEST_DATAGRAM).unwrap();
    datagram[0] ^= 1;
    assert!(open(&datagram).is_err());
    assert!(open(&[0u8; 31]).is_err());
}

#[test]
fn every_open_failure_is_one_opaque_error() {
    let mut tampered = hex::decode(REQUEST_DATAGRAM).unwrap();
    tampered[0] ^= 1;
    assert_eq!(open(&tampered), Err(InvalidDatagram));
    assert_eq!(open(&[0u8; 31]), Err(InvalidDatagram));
}

#[test]
fn an_oversized_datagram_is_rejected() {
    assert_eq!(
        open(&vec![0u8; MAX_OPEN_DATAGRAM + 1]),
        Err(InvalidDatagram)
    );
}
