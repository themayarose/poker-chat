use std::{error, fmt, time::Duration};

use rustls::{ConnectionCommon, ProtocolVersion};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite;

use crate::network::smp;

// Authentication has to be done within this time, otherwise the connection is dropped.
pub const TIMEOUT: Duration = Duration::from_secs(15);

// RFC 9266 "tls-exporter": this label, an empty context and 32 bytes.
const EXPORTER_LABEL: &[u8] = b"EXPORTER-Channel-Binding";

pub type Fingerprint = [u8; 32];

pub fn fingerprint(der: &[u8]) -> Fingerprint {
    let mut fp = [0u8; 32];
    fp.copy_from_slice(Sha256::digest(der).as_slice());

    fp
}

#[derive(Debug)]
pub enum AuthError {
    Tls(&'static str),
    EmptySecret,
    Ws(tungstenite::Error),
    Smp(smp::SmpError),
    Malformed,
    NotBinary,
    UnexpectedMessage,
    Closed,
    Timeout,
    // SMP finished fine, but the secrets are different. A wrong secret and a
    // man in the middle look exactly the same from here.
    SecretMismatch,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::Tls(why) => write!(f, "TLS channel binding unavailable: {why}"),
            AuthError::EmptySecret => write!(f, "the shared secret can't be empty"),
            AuthError::Ws(e) => write!(f, "WebSocket error: {e}"),
            AuthError::Smp(e) => write!(f, "authentication protocol error: {e}"),
            AuthError::Malformed => write!(f, "undecodable message during authentication"),
            AuthError::NotBinary => write!(f, "non binary message during authentication"),
            AuthError::UnexpectedMessage => write!(f, "unexpected message during authentication"),
            AuthError::Closed => write!(f, "connection closed during authentication"),
            AuthError::Timeout => write!(f, "authentication timed out"),
            AuthError::SecretMismatch => write!(f, "the shared secrets differ: wrong secret or man in the middle"),
        }
    }
}

impl error::Error for AuthError {}

impl From<tungstenite::Error> for AuthError {
    fn from(err: tungstenite::Error) -> Self {
        AuthError::Ws(err)
    }
}

impl From<smp::SmpError> for AuthError {
    fn from(err: smp::SmpError) -> Self {
        AuthError::Smp(err)
    }
}

// Lets Client::run keep its return type; `?` converts the error.
impl From<AuthError> for tungstenite::Error {
    fn from(err: AuthError) -> Self {
        tungstenite::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, err.to_string()))
    }
}

#[derive(Clone, Copy)]
pub enum Role {
    Initiator, // the client
    Responder, // the server
}

// What this end saw of the TLS session.
pub struct ChannelBinding {
    own_fp: Fingerprint,
    peer_fp: Fingerprint,
    ssid: [u8; 32],
}

impl ChannelBinding {
    // Call it once the TLS handshake is done. `connection` is the rustls
    // ClientConnection or ServerConnection (they deref to ConnectionCommon),
    // `own_fp` is the fingerprint of the certificate this end presented.
    pub fn new<D>(connection: &ConnectionCommon<D>, own_fp: Fingerprint) -> Result<Self, AuthError> {
        if connection.is_handshaking() {
            return Err(AuthError::Tls("handshake not finished"));
        }

        // The exporter is only specified for TLS 1.3 (or 1.2 with extended
        // master secret), so everything else is refused.
        if connection.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
            return Err(AuthError::Tls("TLS 1.3 required"));
        }

        let peer_der: &[u8] = connection.peer_certificates()
            .and_then(|chain| chain.first())
            .ok_or(AuthError::Tls("peer sent no certificate"))?
            .as_ref();

        let empty_context: &[u8] = &[];
        let ssid = connection.export_keying_material([0u8; 32], EXPORTER_LABEL, Some(empty_context))
            .map_err(|_| AuthError::Tls("couldn't export keying material"))?;

        Ok(ChannelBinding { own_fp: own_fp, peer_fp: fingerprint(peer_der), ssid: ssid })
    }

    // The value SMP compares: SHA256(1 || initiator fp || responder fp || ssid || user secret).
    pub fn secret(&self, role: Role, user_secret: &[u8]) -> Result<[u8; 32], AuthError> {
        if user_secret.is_empty() {
            return Err(AuthError::EmptySecret);
        }

        let (initiator_fp, responder_fp) = match role {
            Role::Initiator => (&self.own_fp, &self.peer_fp),
            Role::Responder => (&self.peer_fp, &self.own_fp),
        };

        let mut hasher = Sha256::new();
        hasher.update([1u8]); // The version of SMP's secret format.
        hasher.update(initiator_fp);
        hasher.update(responder_fp);
        hasher.update(self.ssid);
        hasher.update(user_secret);

        let mut secret = [0u8; 32];
        secret.copy_from_slice(hasher.finalize().as_slice());

        Ok(secret)
    }
}
