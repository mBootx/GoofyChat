//! A device and its Olm channels to other devices.
//!
//! Olm carries everything that must reach one device only: conversation secrets, Megolm
//! room keys, audience keys, call signalling, device-link secrets. The server queues these
//! [`Envelope`]s per device and deletes them once fetched.
//!
//! Inside each envelope the payload names its sender and recipient devices (user, device
//! id, signing key), and both are checked on arrival, so an envelope cannot be replayed to
//! another device or passed off as coming from someone else.

use crate::{
    b64,
    identity::{check, DeviceKeys, PeerDevice, SignedDevice, UserIdentity},
    pad, random_id,
    secret::SecretKey,
    unb64, Error, Result,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use vodozemac::{
    olm::{Account, AccountPickle, OlmMessage, Session, SessionConfig, SessionPickle},
    Curve25519PublicKey,
};

/// Sessions kept per peer device (newest first); older ones are dropped.
const MAX_SESSIONS: usize = 5;
const PICKLE_LABEL: &str = "goofychat/device-pickle/v1";

fn olm_error(error: impl std::fmt::Display) -> Error {
    Error::Session(error.to_string())
}

/// This app install's Olm account and sessions. Saved with [`Device::pickle`].
pub struct Device {
    user_id: i64,
    device_id: String,
    account: Account,
    /// By the peer's Curve25519 key (base64).
    sessions: HashMap<String, Vec<Session>>,
}

#[derive(Serialize, Deserialize)]
struct DevicePickle {
    user_id: i64,
    device_id: String,
    account: AccountPickle,
    sessions: HashMap<String, Vec<SessionPickle>>,
}

/// A one-time key as uploaded to the server, signed by the device so the server cannot
/// hand out keys of its own.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedOneTimeKey {
    pub key_id: String,
    pub key: String,
    pub signature: String,
}

impl SignedOneTimeKey {
    fn message(key_id: &str, key: &str) -> Vec<u8> {
        format!("goofychat-otk-v1\n{key_id}\n{key}").into_bytes()
    }

    /// Checks the key was signed by `device` (the device it was claimed for).
    pub fn verify(&self, device: &PeerDevice) -> Result<Curve25519PublicKey> {
        let message = Self::message(&self.key_id, &self.key);
        check(&device.ed25519, &message, &self.signature, "one-time key signature")?;
        Curve25519PublicKey::from_base64(&self.key).map_err(|_| Error::Format("one-time key"))
    }
}

/// An Olm message for one device, as queued by the server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// The sender device's Curve25519 key: tells the recipient which device to check.
    pub sender_key: String,
    /// Olm message type: 0 pre-key (opens a session), 1 normal.
    pub kind: u8,
    pub body: String,
}

/// What is inside an envelope.
#[derive(Serialize, Deserialize)]
struct Inner {
    sender_user: i64,
    sender_device: String,
    sender_ed25519: String,
    recipient_user: i64,
    recipient_device: String,
    recipient_ed25519: String,
    content: String,
}

impl Device {
    /// A new device of `user_id` with fresh keys and a random id.
    pub fn new(user_id: i64) -> Self {
        Device {
            user_id,
            device_id: random_id()[..16].to_string(),
            account: Account::new(),
            sessions: HashMap::new(),
        }
    }

    pub fn user_id(&self) -> i64 {
        self.user_id
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn keys(&self) -> DeviceKeys {
        DeviceKeys {
            user_id: self.user_id,
            device_id: self.device_id.clone(),
            curve25519: self.account.curve25519_key().to_base64(),
            ed25519: self.account.ed25519_key().to_base64(),
        }
    }

    /// The device's keys signed by itself and by the user's master key, to publish.
    pub fn signed(&self, identity: &UserIdentity) -> SignedDevice {
        let keys = self.keys();
        SignedDevice {
            device_signature: self.account.sign(keys.canonical()).to_base64(),
            master_signature: identity.sign_device(&keys),
            keys,
        }
    }

    /// This device as its peers see it.
    pub fn peer(&self) -> PeerDevice {
        PeerDevice {
            user_id: self.user_id,
            device_id: self.device_id.clone(),
            curve25519: self.account.curve25519_key(),
            ed25519: self.account.ed25519_key(),
        }
    }

    /// Signs bytes with the device key (base64 signature, checked with
    /// [`crate::identity::verify`] and the device's `ed25519` key).
    pub fn sign(&self, message: &[u8]) -> String {
        self.account.sign(message).to_base64()
    }

    /// The most one-time keys the account holds; keep the server stocked below this.
    pub fn max_one_time_keys(&self) -> usize {
        self.account.max_number_of_one_time_keys()
    }

    /// Makes `count` new one-time keys and returns every key not yet published.
    pub fn generate_one_time_keys(&mut self, count: usize) -> Vec<SignedOneTimeKey> {
        self.account.generate_one_time_keys(count);
        self.unpublished_one_time_keys()
    }

    /// The keys to upload, sorted by id. Call [`Device::mark_published`] once the server
    /// has them (and save the device).
    pub fn unpublished_one_time_keys(&self) -> Vec<SignedOneTimeKey> {
        let mut keys: Vec<SignedOneTimeKey> = self
            .account
            .one_time_keys()
            .into_iter()
            .map(|(id, key)| {
                let key_id = id.to_base64();
                let key = key.to_base64();
                let signature = self.sign(&SignedOneTimeKey::message(&key_id, &key));
                SignedOneTimeKey { key_id, key, signature }
            })
            .collect();
        keys.sort_by(|a, b| a.key_id.cmp(&b.key_id));
        keys
    }

    /// Replaces the fallback key (the server hands it out when no one-time key is left; it
    /// can open several sessions) and returns it, to upload. Rotate it after it was used.
    pub fn generate_fallback_key(&mut self) -> Option<SignedOneTimeKey> {
        self.account.generate_fallback_key();
        self.unpublished_fallback_key()
    }

    /// The fallback key if it is not published yet.
    pub fn unpublished_fallback_key(&self) -> Option<SignedOneTimeKey> {
        self.account.fallback_key().into_iter().next().map(|(id, key)| {
            let key_id = id.to_base64();
            let key = key.to_base64();
            let signature = self.sign(&SignedOneTimeKey::message(&key_id, &key));
            SignedOneTimeKey { key_id, key, signature }
        })
    }

    /// The one-time keys and fallback key are on the server.
    pub fn mark_published(&mut self) {
        self.account.mark_keys_as_published();
    }

    /// Whether an Olm session with `peer` exists (else a one-time key must be claimed).
    pub fn has_session(&self, peer: &PeerDevice) -> bool {
        self.sessions.get(&peer.curve25519.to_base64()).is_some_and(|s| !s.is_empty())
    }

    /// Encrypts `content` for one verified device. Without a session, `one_time_key` (claimed
    /// from the server for that device) opens one.
    pub fn encrypt_to(
        &mut self,
        peer: &PeerDevice,
        one_time_key: Option<&SignedOneTimeKey>,
        content: &[u8],
    ) -> Result<Envelope> {
        let key = peer.curve25519.to_base64();
        if !self.has_session(peer) {
            let one_time_key = one_time_key
                .ok_or_else(|| Error::Session("no session and no one-time key".into()))?
                .verify(peer)?;
            let session = self
                .account
                .create_outbound_session(SessionConfig::version_1(), peer.curve25519, one_time_key)
                .map_err(olm_error)?;
            self.sessions.entry(key.clone()).or_default().insert(0, session);
        }
        let inner = Inner {
            sender_user: self.user_id,
            sender_device: self.device_id.clone(),
            sender_ed25519: self.account.ed25519_key().to_base64(),
            recipient_user: peer.user_id,
            recipient_device: peer.device_id.clone(),
            recipient_ed25519: peer.ed25519.to_base64(),
            content: b64(content),
        };
        let plain = pad::pad(&serde_json::to_vec(&inner).expect("plain struct serializes"));
        let session = &mut self.sessions.get_mut(&key).expect("session just made")[0];
        let (kind, body) = session.encrypt(&plain).map_err(olm_error)?.to_parts();
        Ok(Envelope {
            sender_key: self.account.curve25519_key().to_base64(),
            kind: kind as u8,
            body: b64(&body),
        })
    }

    /// Decrypts an envelope from `sender`, the verified device whose Curve25519 key is
    /// `envelope.sender_key` (look it up among the devices of the user the server says
    /// sent it). Refuses envelopes meant for another device or naming another sender.
    pub fn decrypt(&mut self, envelope: &Envelope, sender: &PeerDevice) -> Result<Vec<u8>> {
        if envelope.sender_key != sender.curve25519.to_base64() {
            return Err(Error::Untrusted("sender key"));
        }
        let body = unb64(&envelope.body)?;
        let message =
            OlmMessage::from_parts(envelope.kind as usize, &body).map_err(|_| Error::Format("olm message"))?;
        let plain = self.decrypt_message(sender, &message)?;
        let inner: Inner =
            serde_json::from_slice(&pad::unpad(&plain)?).map_err(|_| Error::Format("to-device payload"))?;
        let from_sender = inner.sender_user == sender.user_id
            && inner.sender_device == sender.device_id
            && inner.sender_ed25519 == sender.ed25519.to_base64();
        if !from_sender {
            return Err(Error::Untrusted("sender"));
        }
        let to_me = inner.recipient_user == self.user_id
            && inner.recipient_device == self.device_id
            && inner.recipient_ed25519 == self.account.ed25519_key().to_base64();
        if !to_me {
            return Err(Error::Untrusted("recipient"));
        }
        unb64(&inner.content)
    }

    fn decrypt_message(&mut self, sender: &PeerDevice, message: &OlmMessage) -> Result<Vec<u8>> {
        let key = sender.curve25519.to_base64();
        {
            let sessions = self.sessions.entry(key.clone()).or_default();
            for index in 0..sessions.len() {
                if let Ok(plain) = sessions[index].decrypt(message) {
                    // The session that works goes first: replies use it.
                    let session = sessions.remove(index);
                    sessions.insert(0, session);
                    return Ok(plain);
                }
            }
        }
        match message {
            OlmMessage::PreKey(pre_key) => {
                let created = self
                    .account
                    .create_inbound_session(SessionConfig::version_1(), sender.curve25519, pre_key)
                    .map_err(olm_error)?;
                let sessions = self.sessions.entry(key).or_default();
                sessions.insert(0, created.session);
                sessions.truncate(MAX_SESSIONS);
                Ok(created.plaintext)
            }
            OlmMessage::Normal(_) => Err(Error::Decrypt),
        }
    }

    /// The whole device (account, one-time keys, sessions) sealed with `key`, for local
    /// storage. Save after every encrypt, decrypt and key generation.
    pub fn pickle(&self, key: &SecretKey) -> String {
        let pickle = DevicePickle {
            user_id: self.user_id,
            device_id: self.device_id.clone(),
            account: self.account.pickle(),
            sessions: self
                .sessions
                .iter()
                .map(|(peer, sessions)| (peer.clone(), sessions.iter().map(Session::pickle).collect()))
                .collect(),
        };
        let json = serde_json::to_vec(&pickle).expect("pickle serializes");
        b64(&key.seal_labeled(PICKLE_LABEL, &json))
    }

    pub fn unpickle(data: &str, key: &SecretKey) -> Result<Self> {
        let json = key.open_labeled(PICKLE_LABEL, &unb64(data)?)?;
        let pickle: DevicePickle = serde_json::from_slice(&json).map_err(|_| Error::Format("device pickle"))?;
        Ok(Device {
            user_id: pickle.user_id,
            device_id: pickle.device_id,
            account: Account::from_pickle(pickle.account),
            sessions: pickle
                .sessions
                .into_iter()
                .map(|(peer, sessions)| (peer, sessions.into_iter().map(Session::from_pickle).collect()))
                .collect(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A user with one device, as their friends see it.
    pub(crate) struct Person {
        pub identity: UserIdentity,
        pub device: Device,
    }

    impl Person {
        pub fn new(user_id: i64) -> Self {
            Person { identity: UserIdentity::generate(), device: Device::new(user_id) }
        }

        /// The device as another app trusts it: through the server's signed copy.
        pub fn peer(&self) -> PeerDevice {
            let signed = self.device.signed(&self.identity);
            signed.verify(self.device.user_id(), &self.identity.public_key()).unwrap()
        }

        /// Uploads one-time keys and lets the server hand out the first one.
        pub fn claim(&mut self) -> SignedOneTimeKey {
            let keys = self.device.generate_one_time_keys(5);
            self.device.mark_published();
            keys[0].clone()
        }
    }

    #[test]
    fn conversation_between_two_devices() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let (alice_peer, bob_peer) = (alice.peer(), bob.peer());

        assert!(alice.device.encrypt_to(&bob_peer, None, b"x").is_err(), "needs a one-time key");
        let otk = bob.claim();
        let first = alice.device.encrypt_to(&bob_peer, Some(&otk), b"salut").unwrap();
        assert_eq!(first.kind, 0);
        assert_eq!(bob.device.decrypt(&first, &alice_peer).unwrap(), b"salut");

        // Bob answers on the same session, no key needed.
        let reply = bob.device.encrypt_to(&alice_peer, None, b"coucou").unwrap();
        assert_eq!(alice.device.decrypt(&reply, &bob_peer).unwrap(), b"coucou");
        let next = alice.device.encrypt_to(&bob_peer, None, b"ca va ?").unwrap();
        assert_eq!(next.kind, 1);
        assert_eq!(bob.device.decrypt(&next, &alice_peer).unwrap(), b"ca va ?");

        // Replaying a message fails (its key is used up).
        assert!(bob.device.decrypt(&first, &alice_peer).is_err());
    }

    #[test]
    fn pickle_keeps_sessions() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let (alice_peer, bob_peer) = (alice.peer(), bob.peer());
        let otk = bob.claim();
        let hello = alice.device.encrypt_to(&bob_peer, Some(&otk), b"hello").unwrap();

        let key = SecretKey::generate();
        let saved = bob.device.pickle(&key);
        assert!(Device::unpickle(&saved, &SecretKey::generate()).is_err());
        let mut bob_device = Device::unpickle(&saved, &key).unwrap();
        assert_eq!(bob_device.keys(), bob.device.keys());
        assert_eq!(bob_device.decrypt(&hello, &alice_peer).unwrap(), b"hello");

        let saved = bob_device.pickle(&key);
        let mut bob_device = Device::unpickle(&saved, &key).unwrap();
        let reply = bob_device.encrypt_to(&alice_peer, None, b"back").unwrap();
        assert_eq!(alice.device.decrypt(&reply, &bob_peer).unwrap(), b"back");
    }

    #[test]
    fn wrong_recipient_or_sender_is_refused() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let mut carol = Person::new(3);
        let (alice_peer, bob_peer, carol_peer) = (alice.peer(), bob.peer(), carol.peer());

        // An envelope for Bob given to Carol: she cannot even open it.
        let otk = bob.claim();
        let for_bob = alice.device.encrypt_to(&bob_peer, Some(&otk), b"secret").unwrap();
        assert!(carol.device.decrypt(&for_bob, &alice_peer).is_err());

        // The server claims Carol sent Alice's envelope.
        assert_eq!(bob.device.decrypt(&for_bob, &carol_peer), Err(Error::Untrusted("sender key")));

        // A peer record with the right Curve key but another user id (server lying about
        // who owns a device) fails the inner check.
        let mut liar = alice_peer.clone();
        liar.user_id = 3;
        let otk = carol.claim();
        let for_carol = alice.device.encrypt_to(&carol_peer, Some(&otk), b"x").unwrap();
        assert_eq!(carol.device.decrypt(&for_carol, &liar), Err(Error::Untrusted("sender")));
    }

    #[test]
    fn forged_one_time_key_is_refused() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let bob_peer = bob.peer();
        let mut otk = bob.claim();
        // The server swaps in a key it made, keeping Bob's signature.
        otk.key = Device::new(9).generate_one_time_keys(1)[0].key.clone();
        assert!(alice.device.encrypt_to(&bob_peer, Some(&otk), b"x").is_err());
    }

    #[test]
    fn fallback_key_opens_several_sessions() {
        let mut bob = Person::new(2);
        let fallback = bob.device.generate_fallback_key().unwrap();
        bob.device.mark_published();
        assert!(bob.device.unpublished_fallback_key().is_none());
        let bob_peer = bob.peer();
        assert!(fallback.verify(&bob_peer).is_ok());
        // Two people open a session with the same fallback key.
        for user in [1, 3] {
            let mut other = Person::new(user);
            let envelope = other.device.encrypt_to(&bob_peer, Some(&fallback), b"hi").unwrap();
            assert_eq!(bob.device.decrypt(&envelope, &other.peer()).unwrap(), b"hi");
        }
    }

    #[test]
    fn one_time_keys_are_signed_and_published_once() {
        let mut device = Device::new(1);
        assert!(device.max_one_time_keys() >= 50);
        let keys = device.generate_one_time_keys(3);
        assert_eq!(keys.len(), 3);
        let peer = device.peer();
        assert!(keys.iter().all(|k| k.verify(&peer).is_ok()));
        device.mark_published();
        assert!(device.unpublished_one_time_keys().is_empty());
    }
}
