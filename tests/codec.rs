use rustmine::nethernet::codec::{ParsedDatagram, encode_message, encode_request, parse};
use rustmine::nethernet::message::{Signal, SignalKind};

const REQUEST: &str = include_str!("fixtures/discovery_request.hex");
const RESPONSE: &str = include_str!("fixtures/discovery_response.hex");
const MESSAGE: &str = include_str!("fixtures/discovery_message.hex");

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
fn parses_discovery_message() {
    let datagram = hex::decode(MESSAGE.trim()).unwrap();
    match parse(&datagram).unwrap() {
        ParsedDatagram::Message {
            sender_id,
            recipient_id,
            signal,
        } => {
            assert_eq!(sender_id, 1);
            assert_eq!(recipient_id, 2);
            assert_eq!(signal.kind, SignalKind::ConnectRequest);
            assert_eq!(signal.connection_id, 42);
            assert_eq!(signal.payload, "v=0");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn message_roundtrip_preserves_multiline_payload() {
    let signal = Signal {
        kind: SignalKind::ConnectResponse,
        connection_id: 7,
        payload: "v=0\r\na=candidate:1 1 udp 1 10.0.0.1 1234 typ host\r\n".to_string(),
    };
    let datagram = encode_message(9, 10, &signal);
    match parse(&datagram).unwrap() {
        ParsedDatagram::Message {
            sender_id,
            recipient_id,
            signal: got,
        } => {
            assert_eq!(sender_id, 9);
            assert_eq!(recipient_id, 10);
            assert_eq!(got.kind, SignalKind::ConnectResponse);
            assert_eq!(got.connection_id, 7);
            assert!(got.payload.contains("a=candidate:"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn rejects_truncated_and_invalid_advertisements() {
    assert!(parse(&[0u8; 4]).is_err());
    let mut datagram = hex::decode(RESPONSE.trim()).unwrap();
    datagram.truncate(datagram.len() - 1);
    assert!(parse(&datagram).is_err());
}
