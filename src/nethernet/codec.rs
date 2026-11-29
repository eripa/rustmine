//! NetherNet LAN packet parsing and encoding.
//!
//! `parse` decrypts and verifies a datagram and reads only the fields routing
//! and status need. Callers keep the original datagram and forward it
//! verbatim; the codec only constructs discovery requests for probing.

use crate::nethernet::crypto;
use crate::nethernet::message::Signal;

/// Largest datagram this codec accepts.
pub const MAX_DATAGRAM: usize = 65_507;

/// Packet type: discovery request.
const TYPE_REQUEST: u16 = 0;
/// Packet type: discovery response.
const TYPE_RESPONSE: u16 = 1;
/// Packet type: discovery message (signaling).
const TYPE_MESSAGE: u16 = 2;

/// What a datagram turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedDatagram {
    /// A client's discovery request.
    Request {
        /// Sender's network ID.
        sender_id: u64,
    },
    /// A world's discovery response.
    Response {
        /// The world's network ID.
        sender_id: u64,
        /// Opaque advertisement bytes.
        advertisement: Vec<u8>,
    },
    /// A signaling message.
    Message {
        /// Sender's network ID.
        sender_id: u64,
        /// Destination network ID.
        recipient_id: u64,
    },
}

/// Datagram parsing failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    /// Larger than [`MAX_DATAGRAM`].
    #[error("datagram exceeds the maximum size")]
    TooLarge,
    /// Crypto verification failed.
    #[error("datagram failed crypto verification")]
    Crypto,
    /// A length field exceeds the bytes available.
    #[error("packet is truncated")]
    Truncated,
    /// Unknown packet type.
    #[error("unknown packet type {0}")]
    UnknownType(u16),
    /// The advertisement field is not ASCII hex.
    #[error("advertisement is not valid hex")]
    InvalidAdvertisement,
}

/// Parse a datagram into the fields router logic needs.
pub fn parse(datagram: &[u8]) -> Result<ParsedDatagram, CodecError> {
    with_packet(datagram, |packet| {
        let kind = packet.u16()?;
        let sender_id = packet.u64()?;
        packet.skip(8)?;

        match kind {
            TYPE_REQUEST => Ok(ParsedDatagram::Request { sender_id }),
            TYPE_RESPONSE => {
                let data = packet.data_field()?;
                let text =
                    std::str::from_utf8(data).map_err(|_| CodecError::InvalidAdvertisement)?;
                let advertisement =
                    hex::decode(text).map_err(|_| CodecError::InvalidAdvertisement)?;
                Ok(ParsedDatagram::Response {
                    sender_id,
                    advertisement,
                })
            }
            // The router relays a signal verbatim, so routing stops at the
            // recipient. Decoding the payload here would copy every SDP offer
            // on the hot path for a value nothing reads.
            TYPE_MESSAGE => Ok(ParsedDatagram::Message {
                sender_id,
                recipient_id: packet.u64()?,
            }),
            other => Err(CodecError::UnknownType(other)),
        }
    })
}

/// The signal carried by a signaling datagram, or `None` when it carries none.
///
/// [`parse`] deliberately leaves the payload alone; this is for the diagnostic
/// probes, which are the only callers that care what it says.
pub fn message_signal(datagram: &[u8]) -> Option<Signal> {
    with_packet(datagram, |packet| {
        let kind = packet.u16()?;
        packet.u64()?; // sender
        packet.skip(8)?; // reserved
        if kind != TYPE_MESSAGE {
            return Ok(None);
        }
        packet.u64()?; // recipient
        let data = packet.data_field()?;
        // Worlds answer a rejected offer with an empty payload.
        Ok(std::str::from_utf8(data).ok().and_then(Signal::parse))
    })
    .ok()
    .flatten()
}

/// Open `datagram` and hand its inner packet body to `read`.
///
/// The plaintext is local to this call, so the reader borrows it here instead
/// of returning a slice of it.
fn with_packet<T>(
    datagram: &[u8],
    read: impl FnOnce(&mut Reader<'_>) -> Result<T, CodecError>,
) -> Result<T, CodecError> {
    if datagram.len() > MAX_DATAGRAM {
        return Err(CodecError::TooLarge);
    }

    let plaintext = crypto::open(datagram).map_err(|_| CodecError::Crypto)?;
    let mut outer = Reader::new(&plaintext);
    let declared = usize::from(outer.u16()?);
    let rest = outer.remaining();
    // node-nethernet excludes the two length bytes from `declared`; BDS
    // includes them. Taking the smaller bound accepts both without ever
    // reading past the plaintext.
    let inner = &rest[..declared.min(rest.len())];

    read(&mut Reader::new(inner))
}

/// Build a discovery request.
pub fn encode_request(sender_id: u64) -> Vec<u8> {
    encode_packet(TYPE_REQUEST, sender_id, &[])
        .expect("a request body is a fixed 18 bytes and always fits")
}

/// Build a discovery response carrying `advertisement`.
pub fn encode_response(sender_id: u64, advertisement: &[u8]) -> Result<Vec<u8>, CodecError> {
    let data = hex::encode(advertisement);
    let mut tail = Vec::with_capacity(4 + data.len());
    tail.extend_from_slice(&(data.len() as u32).to_le_bytes());
    tail.extend_from_slice(data.as_bytes());
    encode_packet(TYPE_RESPONSE, sender_id, &tail)
}

/// Build a signaling message.
pub fn encode_message(
    sender_id: u64,
    recipient_id: u64,
    signal: &Signal,
) -> Result<Vec<u8>, CodecError> {
    let data = signal.to_wire();
    let mut tail = Vec::with_capacity(12 + data.len());
    tail.extend_from_slice(&recipient_id.to_le_bytes());
    tail.extend_from_slice(&(data.len() as u32).to_le_bytes());
    tail.extend_from_slice(data.as_bytes());
    encode_packet(TYPE_MESSAGE, sender_id, &tail)
}

/// Assemble `lu16 declared_len`, type, sender, reserved zeros, tail; then seal.
///
/// Fails when the sealed datagram would exceed the size [`parse`] accepts. That
/// bound is tighter than the 16-bit length field and therefore implies it. A
/// release build used to truncate the length field silently, and checking only
/// the field still let an encoder build a body whose sealed form the codec
/// refused to read back.
fn encode_packet(kind: u16, sender_id: u64, tail: &[u8]) -> Result<Vec<u8>, CodecError> {
    let body_len = 2 + 8 + 8 + tail.len();
    // The plaintext is the length field plus the body; it has to seal into a
    // datagram `open` will accept.
    if body_len + 2 > crypto::MAX_SEALED_PLAINTEXT {
        return Err(CodecError::TooLarge);
    }

    let mut plaintext = Vec::with_capacity(2 + body_len);
    plaintext.extend_from_slice(&(body_len as u16).to_le_bytes());
    plaintext.extend_from_slice(&kind.to_le_bytes());
    plaintext.extend_from_slice(&sender_id.to_le_bytes());
    plaintext.extend_from_slice(&[0u8; 8]);
    plaintext.extend_from_slice(tail);

    Ok(crypto::seal(&plaintext))
}

/// Bounds-checked little-endian reader.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], CodecError> {
        let end = self.pos.checked_add(len).ok_or(CodecError::Truncated)?;
        let bytes = self.buf.get(self.pos..end).ok_or(CodecError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    fn skip(&mut self, len: usize) -> Result<(), CodecError> {
        self.take(len).map(|_| ())
    }

    fn u16(&mut self) -> Result<u16, CodecError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u64(&mut self) -> Result<u64, CodecError> {
        let bytes = self.take(8)?;
        let mut buf = [0u8; 8];
        buf.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(buf))
    }

    /// Read `lu32 data_len` and that many payload bytes.
    fn data_field(&mut self) -> Result<&'a [u8], CodecError> {
        let bytes = self.take(4)?;
        let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        self.take(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_advertisement_is_rejected_not_truncated() {
        // 40 kB of advertisement becomes 80 kB of hex, past the u16 body
        // length. A release build used to truncate the length field here.
        assert_eq!(
            encode_response(1, &vec![0u8; 40_000]),
            Err(CodecError::TooLarge)
        );
    }

    #[test]
    fn an_oversized_signal_is_rejected_not_truncated() {
        let signal = Signal {
            kind: crate::nethernet::message::SignalKind::ConnectRequest,
            connection_id: 1,
            payload: "x".repeat(70_000),
        };

        assert_eq!(encode_message(1, 2, &signal), Err(CodecError::TooLarge));
    }

    #[test]
    fn every_encodable_advertisement_parses_back() {
        // An advertisement of about 32_725 bytes used to encode into a
        // datagram above MAX_OPEN_DATAGRAM: the encoder was willing to build
        // something the codec then refused to read.
        for len in 32_700..32_800 {
            let Ok(datagram) = encode_response(1, &vec![0u8; len]) else {
                continue;
            };

            assert!(
                datagram.len() <= MAX_DATAGRAM,
                "{len} advertisement bytes encoded to {} bytes",
                datagram.len()
            );
            assert!(
                parse(&datagram).is_ok(),
                "{len} advertisement bytes encoded to a datagram parse rejects"
            );
        }
    }

    #[test]
    fn a_normal_payload_still_round_trips() {
        let datagram = encode_response(7, &[0xaa, 0xbb]).expect("two bytes fit");
        match parse(&datagram).expect("parses") {
            ParsedDatagram::Response {
                sender_id,
                advertisement,
            } => {
                assert_eq!(sender_id, 7);
                assert_eq!(advertisement, vec![0xaa, 0xbb]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
