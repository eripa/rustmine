//! Signaling message types carried inside `discovery_message` datagrams.

use std::str::FromStr;

/// The signaling message kinds a world or client may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    /// An SDP offer.
    ConnectRequest,
    /// An SDP answer.
    ConnectResponse,
    /// An ICE candidate line.
    CandidateAdd,
    /// A failure code.
    ConnectError,
}

impl SignalKind {
    /// The wire name of this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            SignalKind::ConnectRequest => "CONNECTREQUEST",
            SignalKind::ConnectResponse => "CONNECTRESPONSE",
            SignalKind::CandidateAdd => "CANDIDATEADD",
            SignalKind::ConnectError => "CONNECTERROR",
        }
    }
}

/// An unknown wire name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown signal type")]
pub struct UnknownSignalKind;

impl FromStr for SignalKind {
    type Err = UnknownSignalKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "CONNECTREQUEST" => Ok(SignalKind::ConnectRequest),
            "CONNECTRESPONSE" => Ok(SignalKind::ConnectResponse),
            "CANDIDATEADD" => Ok(SignalKind::CandidateAdd),
            "CONNECTERROR" => Ok(SignalKind::ConnectError),
            _ => Err(UnknownSignalKind),
        }
    }
}

/// A decoded signaling message: `<TYPE> <connectionId> <payload>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    /// Message kind.
    pub kind: SignalKind,
    /// Client-chosen connection identifier.
    pub connection_id: u64,
    /// SDP, candidate line, or error code.
    pub payload: String,
}

impl Signal {
    /// Parse the wire form. The payload may contain spaces and newlines.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(3, ' ');
        let kind = parts.next()?.parse().ok()?;
        let connection_id = parts.next()?.parse().ok()?;
        let payload = parts.next()?;

        Some(Self {
            kind,
            connection_id,
            payload: payload.to_string(),
        })
    }

    /// Render the wire form.
    pub fn to_wire(&self) -> String {
        format!(
            "{} {} {}",
            self.kind.as_str(),
            self.connection_id,
            self.payload
        )
    }
}
