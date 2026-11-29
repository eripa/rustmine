use rustmine::nethernet::codec::{
    ParsedDatagram, encode_message, encode_request, message_signal, parse,
};
use rustmine::nethernet::message::{Signal, SignalKind};

const REQUEST: &str = include_str!("fixtures/discovery_request.hex");
const RESPONSE: &str = include_str!("fixtures/discovery_response.hex");
const MESSAGE: &str = include_str!("fixtures/discovery_message.hex");
const BDS_RESPONSE: &str = include_str!("fixtures/bds_discovery_response.hex");

#[test]
fn parses_live_bds_discovery_response() {
    // Captured from a live BDS 1.26.66 world. BDS writes `length` as the total
    // plaintext length, including its own two bytes; the node-nethernet
    // fixtures above exclude them. Both must parse.
    let datagram = hex::decode(BDS_RESPONSE.trim()).unwrap();
    match parse(&datagram).unwrap() {
        ParsedDatagram::Response {
            sender_id,
            advertisement,
        } => {
            assert_eq!(sender_id, 0x084b_16fb_ee54_e2c3);
            assert_eq!(advertisement[0], 0x07);
            assert!(advertisement.windows(7).any(|bytes| bytes == b"World A"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn parses_discovery_request() {
    let datagram = hex::decode(REQUEST.trim()).unwrap();
    match parse(&datagram).unwrap() {
        ParsedDatagram::Request { sender_id } => assert_eq!(sender_id, 1),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(hex::encode(encode_request(1)), REQUEST.trim());
}

#[test]
fn parses_discovery_response_and_advertisement_hex() {
    let datagram = hex::decode(RESPONSE.trim()).unwrap();
    match parse(&datagram).unwrap() {
        ParsedDatagram::Response {
            sender_id,
            advertisement,
        } => {
            assert_eq!(sender_id, 0x1122_3344_5566_7788);
            assert_eq!(advertisement[0], 0x07);
            assert_eq!(
                hex::encode(&advertisement),
                "0712707269736d6172696e652d6861726e657373a22207312e32362e35310d426564726f636b206c6576656c00140000000001103161633565343831393932633235613008"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn a_message_with_an_empty_payload_is_kept_as_opaque() {
    // What a world answers a rejected offer with, byte for byte: an 80-byte
    // datagram whose plaintext is [len][type=2][sender][reserved][recipient]
    // [payload length 0]. Routing only needs the ids, so it must parse.
    let mut plaintext = Vec::new();
    plaintext.extend_from_slice(&30u16.to_le_bytes());
    plaintext.extend_from_slice(&2u16.to_le_bytes());
    plaintext.extend_from_slice(&7u64.to_le_bytes());
    plaintext.extend_from_slice(&[0u8; 8]);
    plaintext.extend_from_slice(&0x22b8u64.to_le_bytes());
    plaintext.extend_from_slice(&0u32.to_le_bytes());
    let datagram = rustmine::nethernet::crypto::seal(&plaintext);
    assert_eq!(datagram.len(), 80);

    match parse(&datagram).unwrap() {
        ParsedDatagram::Message {
            sender_id,
            recipient_id,
        } => {
            assert_eq!(sender_id, 7);
            assert_eq!(recipient_id, 0x22b8);
            assert!(
                message_signal(&datagram).is_none(),
                "an empty payload is not a signal"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn parses_discovery_message() {
    let datagram = hex::decode(MESSAGE.trim()).unwrap();
    match parse(&datagram).unwrap() {
        ParsedDatagram::Message {
            sender_id,
            recipient_id,
        } => {
            assert_eq!(sender_id, 1);
            assert_eq!(recipient_id, 2);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Routing only needs the ids; the payload is decoded on demand.
    let signal = message_signal(&datagram).expect("fixture carries a signal");
    assert_eq!(signal.kind, SignalKind::ConnectRequest);
    assert_eq!(signal.connection_id, 42);
    assert_eq!(signal.payload, "v=0");
}

#[test]
fn message_roundtrip_preserves_multiline_payload() {
    let signal = Signal {
        kind: SignalKind::ConnectResponse,
        connection_id: 7,
        payload: "v=0\r\na=candidate:1 1 udp 1 10.0.0.1 1234 typ host\r\n".to_string(),
    };
    let datagram = encode_message(9, 10, &signal).expect("fixture signal fits");
    match parse(&datagram).unwrap() {
        ParsedDatagram::Message {
            sender_id,
            recipient_id,
        } => {
            assert_eq!(sender_id, 9);
            assert_eq!(recipient_id, 10);
        }
        other => panic!("unexpected {other:?}"),
    }

    let got = message_signal(&datagram).expect("round-tripped signal");
    assert_eq!(got.kind, SignalKind::ConnectResponse);
    assert_eq!(got.connection_id, 7);
    assert!(got.payload.contains("a=candidate:"));
}

#[test]
fn rejects_truncated_and_invalid_advertisements() {
    assert!(parse(&[0u8; 4]).is_err());
    let mut datagram = hex::decode(RESPONSE.trim()).unwrap();
    datagram.truncate(datagram.len() - 1);
    assert!(parse(&datagram).is_err());
}
