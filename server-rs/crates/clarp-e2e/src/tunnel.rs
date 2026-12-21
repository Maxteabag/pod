//! One authenticated handshake and ordered pair of frame streams per socket.

pub mod http;

use ring::{agreement, digest, rand, signature};
use zeroize::Zeroizing;

use crate::{Error, Result, Secret, decrypt, derive, encrypt};

const VERSION: u8 = 1;
const DOMAIN: &[u8] = b"Pod E2E tunnel v1";
const TAG: usize = 16;
const MAX_HOST_ID: usize = 64;
const MAX_FRAME: usize = 1024 * 1024;
pub const MAX_PLAINTEXT: usize = MAX_FRAME - (2 + MAX_HOST_ID + 16 + 8 + TAG);

pub struct HostIdentity(Secret);

impl HostIdentity {
    pub fn generate() -> Result<Self> {
        crate::random_secret().map(Self)
    }

    pub fn from_seed(seed: Zeroizing<[u8; 32]>) -> Self {
        Self(seed)
    }

    pub fn seed(&self) -> &[u8; 32] {
        &self.0
    }

    fn signer(&self) -> Result<signature::Ed25519KeyPair> {
        signature::Ed25519KeyPair::from_seed_unchecked(self.0.as_ref()).map_err(|_| Error::Format)
    }

    pub fn public_key(&self) -> Result<[u8; 32]> {
        use signature::KeyPair;
        self.signer()?
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| Error::Format)
    }

    /// The server still requires a valid paired credential inside each encrypted request.
    pub fn accept(&self, host_id: &str, hello: &[u8]) -> Result<(Vec<u8>, E2eSession)> {
        let (claimed_id, client) = split_prefix(hello)?;
        if host_id.as_bytes() != claimed_id || client.len() != 32 {
            return Err(Error::Format);
        }
        let (private, public) = ephemeral()?;
        let transcript = transcript(hello, &public, &self.public_key()?);
        let proof = self.signer()?.sign(transcript.as_ref());
        let session = session(host_id, private, client, transcript.as_ref(), false)?;
        let mut reply = public.to_vec();
        reply.extend_from_slice(proof.as_ref());
        Ok((reply, session))
    }
}

pub struct ClientHandshake {
    host_id: String,
    pin: [u8; 32],
    private: agreement::EphemeralPrivateKey,
    hello: Vec<u8>,
}

impl ClientHandshake {
    pub fn start(host_id: &str, pin: [u8; 32]) -> Result<Self> {
        let (private, public) = ephemeral()?;
        let mut hello = prefix(host_id)?;
        hello.extend_from_slice(&public);
        Ok(Self {
            host_id: host_id.to_owned(),
            pin,
            private,
            hello,
        })
    }

    pub fn hello(&self) -> &[u8] {
        &self.hello
    }

    pub(crate) fn attestation_context(&self) -> Result<(&str, &[u8; 32])> {
        let (_, nonce) = self.hello.split_last_chunk::<32>().ok_or(Error::Format)?;
        Ok((&self.host_id, nonce))
    }

    pub fn finish(self, reply: &[u8]) -> Result<E2eSession> {
        if reply.len() != 96 {
            return Err(Error::Format);
        }
        let (public, proof) = reply.split_at(32);
        let transcript = transcript(&self.hello, public, &self.pin);
        signature::UnparsedPublicKey::new(&signature::ED25519, self.pin)
            .verify(transcript.as_ref(), proof)
            .map_err(|_| Error::Authentication)?;
        session(
            &self.host_id,
            self.private,
            public,
            transcript.as_ref(),
            true,
        )
    }
}

fn ephemeral() -> Result<(agreement::EphemeralPrivateKey, [u8; 32])> {
    let private =
        agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rand::SystemRandom::new())
            .map_err(|_| Error::Random)?;
    let public = private.compute_public_key().map_err(|_| Error::Random)?;
    let public = public.as_ref().try_into().map_err(|_| Error::Format)?;
    Ok((private, public))
}

fn transcript(hello: &[u8], server_public: &[u8], pin: &[u8; 32]) -> digest::Digest {
    let mut hash = digest::Context::new(&digest::SHA256);
    hash.update(DOMAIN);
    hash.update(hello);
    hash.update(server_public);
    hash.update(pin);
    hash.finish()
}

fn prefix(host_id: &str) -> Result<Vec<u8>> {
    if host_id.is_empty() || host_id.len() > MAX_HOST_ID {
        return Err(Error::Format);
    }
    let mut prefix = vec![VERSION, host_id.len() as u8];
    prefix.extend_from_slice(host_id.as_bytes());
    Ok(prefix)
}

fn split_prefix(wire: &[u8]) -> Result<(&[u8], &[u8])> {
    let [VERSION, len @ 1..=64, rest @ ..] = wire else {
        return Err(Error::Format);
    };
    rest.split_at_checked(usize::from(*len))
        .ok_or(Error::Format)
}

struct Direction {
    key: Secret,
    id: u8,
    next: u64,
}

/// A failed frame permanently closes both directions. Sessions cannot be cloned or resumed.
pub struct E2eSession {
    state: Option<Streams>,
}

struct Streams {
    prefix: Vec<u8>,
    send: Direction,
    receive: Direction,
}

fn session(
    host_id: &str,
    private: agreement::EphemeralPrivateKey,
    peer: &[u8],
    transcript: &[u8],
    client: bool,
) -> Result<E2eSession> {
    let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, peer);
    let mut prefix = prefix(host_id)?;
    prefix.extend_from_slice(&transcript[..16]);
    agreement::agree_ephemeral(private, &peer, |shared| {
        let direction = |id| -> Result<Direction> {
            Ok(Direction {
                key: derive(transcript, shared, &[DOMAIN, &[id]])?,
                id,
                next: 0,
            })
        };
        Ok(E2eSession {
            state: Some(Streams {
                prefix,
                send: direction(u8::from(!client))?,
                receive: direction(u8::from(client))?,
            }),
        })
    })
    .map_err(|_| Error::Authentication)?
}

impl E2eSession {
    /// Encodes version, length-prefixed Host ID, session ID, sequence and ciphertext with tag.
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut streams = self.state.take().ok_or(Error::Authentication)?;
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(Error::Limit);
        }
        let sequence = streams.send.advance()?;
        let mut frame = streams.prefix.clone();
        frame.extend_from_slice(&sequence.to_be_bytes());
        let aad = aad(&frame, streams.send.id);
        frame.extend_from_slice(&encrypt(
            &streams.send.key,
            nonce(sequence),
            &aad,
            plaintext,
        )?);
        self.state = Some(streams);
        Ok(frame)
    }

    /// Verifies and consumes exactly the next frame. Any error destroys both traffic keys.
    pub fn open(&mut self, frame: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let mut streams = self.state.take().ok_or(Error::Authentication)?;
        let header_len = streams.prefix.len() + 8;
        if frame.len() < header_len + TAG
            || frame.len() > MAX_FRAME
            || !frame.starts_with(&streams.prefix)
            || frame.len() - header_len - TAG > MAX_PLAINTEXT
        {
            return Err(Error::Format);
        }
        let (header, ciphertext) = frame.split_at(header_len);
        let sequence = streams.receive.advance()?;
        if header[streams.prefix.len()..] != sequence.to_be_bytes() {
            return Err(Error::Sequence);
        }
        let aad = aad(header, streams.receive.id);
        let plaintext = decrypt(&streams.receive.key, nonce(sequence), &aad, ciphertext)?;
        self.state = Some(streams);
        Ok(plaintext)
    }
}

impl Direction {
    fn advance(&mut self) -> Result<u64> {
        let current = self.next;
        self.next = current.checked_add(1).ok_or(Error::Limit)?;
        Ok(current)
    }
}

fn nonce(sequence: u64) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

fn aad(header: &[u8], direction: u8) -> Vec<u8> {
    let mut aad = Vec::from(DOMAIN);
    aad.push(direction);
    aad.extend_from_slice(header);
    aad
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn paired() -> (E2eSession, E2eSession) {
        let host = HostIdentity::generate().unwrap();
        let client = ClientHandshake::start("my-host", host.public_key().unwrap()).unwrap();
        let (reply, server) = host.accept("my-host", client.hello()).unwrap();
        (client.finish(&reply).unwrap(), server)
    }

    #[test]
    fn distinct_keys_and_strict_monotonic_order() {
        let (mut client, mut server) = paired();
        let frame0 = client.seal(b"client first").unwrap();
        let frame1 = client.seal(b"client second").unwrap();
        assert_eq!(&*server.open(&frame0).unwrap(), b"client first");
        assert_eq!(&*server.open(&frame1).unwrap(), b"client second");
        let reply = server.seal(b"server first").unwrap();
        assert_eq!(&*client.open(&reply).unwrap(), b"server first");
        assert!(matches!(server.open(&frame1), Err(Error::Sequence)));
        assert!(server.seal(b"closed").is_err());
    }

    #[test]
    fn corruption_truncation_reflection_and_session_substitution_close() {
        for transform in [
            |frame: &mut Vec<u8>| frame[3] ^= 1,
            |frame: &mut Vec<u8>| frame[10] ^= 1,
            |frame: &mut Vec<u8>| frame[26] ^= 1,
            |frame: &mut Vec<u8>| {
                frame.pop();
            },
            |frame: &mut Vec<u8>| {
                *frame.last_mut().unwrap() ^= 1;
            },
        ] {
            let (mut client, mut server) = paired();
            let frame = client.seal(b"message").unwrap();
            let mut corrupt = frame.clone();
            transform(&mut corrupt);
            assert!(server.open(&corrupt).is_err());
            assert!(server.open(&frame).is_err());
        }
        let (mut client, _) = paired();
        let frame = client.seal(b"reflected").unwrap();
        assert!(client.open(&frame).is_err());
        let (_, mut other_server) = paired();
        assert!(other_server.open(&frame).is_err());
    }

    #[test]
    fn client_checks_host_id_pin_ephemeral_and_proof() {
        let host = HostIdentity::generate().unwrap();
        let pin = host.public_key().unwrap();
        let client = ClientHandshake::start("host", pin).unwrap();
        assert!(host.accept("some-other-host", client.hello()).is_err());
        for offset in [0, 32] {
            let client = ClientHandshake::start("host", pin).unwrap();
            let (mut reply, _) = host.accept("host", client.hello()).unwrap();
            reply[offset] ^= 1;
            assert!(matches!(client.finish(&reply), Err(Error::Authentication)));
        }
        let client = ClientHandshake::start(
            "host",
            HostIdentity::generate().unwrap().public_key().unwrap(),
        )
        .unwrap();
        let (reply, _) = host.accept("host", client.hello()).unwrap();
        assert!(matches!(client.finish(&reply), Err(Error::Authentication)));
        let mut bad_hello = prefix("host").unwrap();
        bad_hello.extend_from_slice(&[0; 32]);
        assert!(host.accept("host", &bad_hello).is_err());
    }

    #[test]
    fn exhaustion_closes_before_counter_wrap() {
        let (mut client, mut server) = paired();
        client.state.as_mut().unwrap().send.next = u64::MAX - 1;
        server.state.as_mut().unwrap().receive.next = u64::MAX - 1;
        assert_eq!(
            &*server.open(&client.seal(b"last").unwrap()).unwrap(),
            b"last"
        );
        assert!(matches!(client.seal(b"overflow"), Err(Error::Limit)));
        assert!(client.open(&server.seal(b"also closed").unwrap()).is_err());
    }
}
