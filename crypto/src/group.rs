//! Conversations: the shared conversation secret and Megolm sessions.
//!
//! Two layers protect every event of a conversation:
//!
//! 1. **Megolm** (inner): each sending device has an [`OutboundGroup`] session per
//!    conversation and shares its [`RoomKey`] with every member device over Olm. The
//!    payload names the conversation and the sending user and device, checked against the
//!    device the room key came from, so events cannot be moved between conversations or
//!    attributed to someone else.
//! 2. **Envelope** (outer): the Megolm output is sealed again with a key derived from the
//!    [`ConversationSecret`] of the current membership epoch. The server only sees the
//!    epoch number and an opaque padded blob: not even the Megolm session id, which would
//!    let it group events by sending device.
//!
//! The same secret gives the **delivery token** that lets a member post an event without
//! a session token (sealed sender). The server only stores [`ConversationSecret::delivery_hash`].
//!
//! Rotation: a new conversation secret (next epoch) whenever membership changes, a
//! friendship ends or someone is blocked; a new Megolm session on the same occasions
//! (when a device it was shared with is gone), after [`ROTATE_MESSAGES`] events or after
//! [`ROTATE_MS`].
//!
//! The app must also check that whoever sends a room key or a conversation secret is a
//! member of that conversation, and drop events it already has (the server could replay
//! one): [`Decrypted::index`] with the session id identifies an event.

use crate::{
    b64,
    identity::{address, PeerDevice},
    pad,
    secret::SecretKey,
    sha256_hex, unb64, Error, Result,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use vodozemac::megolm::{
    ExportedSessionKey, GroupSession, GroupSessionPickle, InboundGroupSession, InboundGroupSessionPickle,
    MegolmMessage, SessionConfig, SessionKey,
};

/// Events sent on one Megolm session before a new one is made.
pub const ROTATE_MESSAGES: u32 = 100;
/// Age of a Megolm session before a new one is made.
pub const ROTATE_MS: i64 = 7 * 24 * 3600 * 1000;
const OUTBOUND_LABEL: &str = "goofychat/outbound-pickle/v1";
const INBOUND_LABEL: &str = "goofychat/inbound-pickle/v1";

fn config() -> SessionConfig {
    SessionConfig::version_1()
}

/// The secret all members share for one membership epoch of a conversation. Sent to each
/// member device over Olm by whoever changed the membership.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversationSecret {
    pub conversation_id: i64,
    pub epoch: u32,
    pub secret: SecretKey,
}

impl ConversationSecret {
    pub fn generate(conversation_id: i64, epoch: u32) -> Self {
        ConversationSecret { conversation_id, epoch, secret: SecretKey::generate() }
    }

    /// The next epoch, after a membership change.
    pub fn rotate(&self) -> Self {
        Self::generate(self.conversation_id, self.epoch + 1)
    }

    fn derive(&self, what: &str) -> SecretKey {
        self.secret
            .derive(&format!("goofychat/{what}/v1/{}/{}", self.conversation_id, self.epoch))
    }

    /// Sent instead of a session token to post an event.
    pub fn delivery_token(&self) -> String {
        self.derive("delivery").to_b64()
    }

    /// What the server stores to check [`ConversationSecret::delivery_token`].
    pub fn delivery_hash(&self) -> String {
        sha256_hex(&self.delivery_token())
    }

    fn aad(&self) -> Vec<u8> {
        format!("goofychat/event/v1/{}/{}", self.conversation_id, self.epoch).into_bytes()
    }

    /// The blob stored by the server: epoch (u32, big-endian) then the sealed, padded event.
    pub fn seal(&self, inner: &[u8]) -> Vec<u8> {
        let mut blob = self.epoch.to_be_bytes().to_vec();
        blob.extend(self.derive("envelope").seal(&self.aad(), &pad::pad(inner)));
        blob
    }

    /// Which epoch's secret opens a blob.
    pub fn epoch_of(blob: &[u8]) -> Result<u32> {
        let epoch = blob.get(..4).ok_or(Error::Format("event blob"))?;
        Ok(u32::from_be_bytes(epoch.try_into().unwrap()))
    }

    pub fn open(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if Self::epoch_of(blob)? != self.epoch {
            return Err(Error::Decrypt);
        }
        pad::unpad(&self.derive("envelope").open(&self.aad(), &blob[4..])?)
    }
}

/// A Megolm session key, sent to member devices over Olm.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RoomKey {
    pub conversation_id: i64,
    pub session_id: String,
    pub session_key: String,
}

/// Megolm plaintext.
#[derive(Serialize, Deserialize)]
struct Payload {
    conversation_id: i64,
    sender_user: i64,
    sender_device: String,
    body: String,
}

/// The event inside the envelope: which session, and the Megolm message.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SealedEvent {
    pub session_id: String,
    pub ciphertext: String,
}

/// A decrypted event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decrypted {
    pub sender_user: i64,
    pub sender_device: String,
    /// Position in its Megolm session.
    pub index: u32,
    pub body: Vec<u8>,
}

/// This device's sending session for one conversation.
pub struct OutboundGroup {
    conversation_id: i64,
    sender_user: i64,
    sender_device: String,
    session: GroupSession,
    created_at: i64,
    /// Devices (`"user:device"`) that received the room key.
    shared_with: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
struct OutboundPickle {
    conversation_id: i64,
    sender_user: i64,
    sender_device: String,
    session: GroupSessionPickle,
    created_at: i64,
    shared_with: BTreeSet<String>,
}

impl OutboundGroup {
    pub fn new(conversation_id: i64, sender_user: i64, sender_device: &str, now_ms: i64) -> Self {
        OutboundGroup {
            conversation_id,
            sender_user,
            sender_device: sender_device.to_string(),
            session: GroupSession::new(config()),
            created_at: now_ms,
            shared_with: BTreeSet::new(),
        }
    }

    pub fn conversation_id(&self) -> i64 {
        self.conversation_id
    }

    pub fn session_id(&self) -> String {
        self.session.session_id()
    }

    /// The key to send (over Olm) to devices in [`OutboundGroup::missing`]. It only opens
    /// events from now on, not earlier ones.
    pub fn room_key(&self) -> RoomKey {
        RoomKey {
            conversation_id: self.conversation_id,
            session_id: self.session.session_id(),
            session_key: self.session.session_key().to_base64(),
        }
    }

    /// Time for a new session: too old, too used, or shared with a device that is no
    /// longer a member (`devices`: every member device, `"user:device"`).
    pub fn needs_rotation(&self, now_ms: i64, devices: &BTreeSet<String>) -> bool {
        self.session.message_index() >= ROTATE_MESSAGES
            || now_ms - self.created_at >= ROTATE_MS
            || !self.shared_with.is_subset(devices)
    }

    /// Member devices that have not received the room key yet.
    pub fn missing(&self, devices: &BTreeSet<String>) -> Vec<String> {
        devices.difference(&self.shared_with).cloned().collect()
    }

    pub fn mark_shared(&mut self, device: &PeerDevice) {
        self.shared_with.insert(device.address());
    }

    /// Encrypts an event body and seals it in the conversation envelope: the blob to post.
    pub fn encrypt(&mut self, secret: &ConversationSecret, body: &[u8]) -> Result<Vec<u8>> {
        if secret.conversation_id != self.conversation_id {
            return Err(Error::Untrusted("secret of another conversation"));
        }
        let payload = Payload {
            conversation_id: self.conversation_id,
            sender_user: self.sender_user,
            sender_device: self.sender_device.clone(),
            body: b64(body),
        };
        let json = serde_json::to_vec(&payload).expect("plain struct serializes");
        let message = self.session.encrypt(pad::pad(&json));
        let event = SealedEvent { session_id: self.session.session_id(), ciphertext: message.to_base64() };
        Ok(secret.seal(&serde_json::to_vec(&event).expect("plain struct serializes")))
    }

    pub fn pickle(&self, key: &SecretKey) -> String {
        let pickle = OutboundPickle {
            conversation_id: self.conversation_id,
            sender_user: self.sender_user,
            sender_device: self.sender_device.clone(),
            session: self.session.pickle(),
            created_at: self.created_at,
            shared_with: self.shared_with.clone(),
        };
        b64(&key.seal_labeled(OUTBOUND_LABEL, &serde_json::to_vec(&pickle).expect("pickle serializes")))
    }

    pub fn unpickle(data: &str, key: &SecretKey) -> Result<Self> {
        let json = key.open_labeled(OUTBOUND_LABEL, &unb64(data)?)?;
        let p: OutboundPickle = serde_json::from_slice(&json).map_err(|_| Error::Format("outbound pickle"))?;
        Ok(OutboundGroup {
            conversation_id: p.conversation_id,
            sender_user: p.sender_user,
            sender_device: p.sender_device,
            session: GroupSession::from_pickle(p.session),
            created_at: p.created_at,
            shared_with: p.shared_with,
        })
    }
}

/// Opens the envelope of a posted blob (step 1 of reading an event): gives the session id
/// to pick the [`InboundGroup`] with.
pub fn open_event(secret: &ConversationSecret, blob: &[u8]) -> Result<SealedEvent> {
    serde_json::from_slice(&secret.open(blob)?).map_err(|_| Error::Format("sealed event"))
}

/// A room key of another device (or of this one), for reading its events.
pub struct InboundGroup {
    conversation_id: i64,
    sender_user: i64,
    sender_device: String,
    session: InboundGroupSession,
}

#[derive(Serialize, Deserialize)]
struct InboundPickle {
    conversation_id: i64,
    sender_user: i64,
    sender_device: String,
    session: InboundGroupSessionPickle,
}

/// An inbound session as kept in the key backup.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BackedUpRoomKey {
    pub conversation_id: i64,
    pub sender_user: i64,
    pub sender_device: String,
    pub session_id: String,
    /// Exported at the first index this device can read.
    pub exported: String,
}

impl InboundGroup {
    /// From a room key that arrived over Olm from `sender` (the verified device that
    /// decrypted it). The session's own events must come from that same device.
    pub fn from_room_key(key: &RoomKey, sender: &PeerDevice) -> Result<Self> {
        let session_key = SessionKey::from_base64(&key.session_key).map_err(|_| Error::Format("room key"))?;
        let session = InboundGroupSession::new(&session_key, config());
        if session.session_id() != key.session_id {
            return Err(Error::Untrusted("room key session id"));
        }
        Ok(InboundGroup {
            conversation_id: key.conversation_id,
            sender_user: sender.user_id,
            sender_device: sender.device_id.clone(),
            session,
        })
    }

    /// This device reading its own events. It reads from the outbound session's current
    /// index on, so make it together with the session, before the first event.
    pub fn from_outbound(group: &OutboundGroup) -> Self {
        InboundGroup {
            conversation_id: group.conversation_id,
            sender_user: group.sender_user,
            sender_device: group.sender_device.clone(),
            session: InboundGroupSession::from(&group.session),
        }
    }

    pub fn conversation_id(&self) -> i64 {
        self.conversation_id
    }

    pub fn session_id(&self) -> String {
        self.session.session_id()
    }

    pub fn sender(&self) -> (i64, &str) {
        (self.sender_user, &self.sender_device)
    }

    /// Decrypts an event of this session (from [`open_event`]).
    pub fn decrypt(&mut self, event: &SealedEvent) -> Result<Decrypted> {
        if event.session_id != self.session.session_id() {
            return Err(Error::Untrusted("event of another session"));
        }
        let message = MegolmMessage::from_base64(&event.ciphertext).map_err(|_| Error::Format("megolm message"))?;
        let decrypted = self.session.decrypt(&message).map_err(|_| Error::Decrypt)?;
        let payload: Payload =
            serde_json::from_slice(&pad::unpad(&decrypted.plaintext)?).map_err(|_| Error::Format("event payload"))?;
        if payload.conversation_id != self.conversation_id {
            return Err(Error::Untrusted("event of another conversation"));
        }
        if payload.sender_user != self.sender_user || payload.sender_device != self.sender_device {
            return Err(Error::Untrusted("event sender"));
        }
        Ok(Decrypted {
            sender_user: payload.sender_user,
            sender_device: payload.sender_device,
            index: decrypted.message_index,
            body: unb64(&payload.body)?,
        })
    }

    /// `"user:device"` of the sending device.
    pub fn sender_address(&self) -> String {
        address(self.sender_user, &self.sender_device)
    }

    pub fn export(&self) -> BackedUpRoomKey {
        BackedUpRoomKey {
            conversation_id: self.conversation_id,
            sender_user: self.sender_user,
            sender_device: self.sender_device.clone(),
            session_id: self.session.session_id(),
            exported: self.session.export_at_first_known_index().to_base64(),
        }
    }

    /// From the user's own key backup (trusted: only their devices can write it).
    pub fn import(backup: &BackedUpRoomKey) -> Result<Self> {
        let key = ExportedSessionKey::from_base64(&backup.exported).map_err(|_| Error::Format("backed up key"))?;
        let session = InboundGroupSession::import(&key, config());
        if session.session_id() != backup.session_id {
            return Err(Error::Untrusted("backed up session id"));
        }
        Ok(InboundGroup {
            conversation_id: backup.conversation_id,
            sender_user: backup.sender_user,
            sender_device: backup.sender_device.clone(),
            session,
        })
    }

    pub fn pickle(&self, key: &SecretKey) -> String {
        let pickle = InboundPickle {
            conversation_id: self.conversation_id,
            sender_user: self.sender_user,
            sender_device: self.sender_device.clone(),
            session: self.session.pickle(),
        };
        b64(&key.seal_labeled(INBOUND_LABEL, &serde_json::to_vec(&pickle).expect("pickle serializes")))
    }

    pub fn unpickle(data: &str, key: &SecretKey) -> Result<Self> {
        let json = key.open_labeled(INBOUND_LABEL, &unb64(data)?)?;
        let p: InboundPickle = serde_json::from_slice(&json).map_err(|_| Error::Format("inbound pickle"))?;
        Ok(InboundGroup {
            conversation_id: p.conversation_id,
            sender_user: p.sender_user,
            sender_device: p.sender_device,
            session: InboundGroupSession::from_pickle(p.session),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::olm::tests::Person;

    const NOW: i64 = 1_700_000_000_000;

    /// Alice shares her room key with Bob over Olm; Bob builds the inbound session.
    fn share(alice: &mut Person, bob: &mut Person, group: &mut OutboundGroup) -> InboundGroup {
        let (alice_peer, bob_peer) = (alice.peer(), bob.peer());
        let otk = bob.claim();
        let key = serde_json::to_vec(&group.room_key()).unwrap();
        let envelope = alice.device.encrypt_to(&bob_peer, Some(&otk), &key).unwrap();
        group.mark_shared(&bob_peer);
        let key: RoomKey = serde_json::from_slice(&bob.device.decrypt(&envelope, &alice_peer).unwrap()).unwrap();
        InboundGroup::from_room_key(&key, &alice_peer).unwrap()
    }

    #[test]
    fn members_read_events() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let secret = ConversationSecret::generate(10, 1);
        let mut group = OutboundGroup::new(10, 1, alice.device.device_id(), NOW);
        let mut bob_in = share(&mut alice, &mut bob, &mut group);

        for (i, text) in ["salut", "ça va ?"].iter().enumerate() {
            let blob = group.encrypt(&secret, text.as_bytes()).unwrap();
            assert_eq!(ConversationSecret::epoch_of(&blob).unwrap(), 1);
            let event = open_event(&secret, &blob).unwrap();
            let read = bob_in.decrypt(&event).unwrap();
            assert_eq!(read.body, text.as_bytes());
            assert_eq!((read.sender_user, read.index), (1, i as u32));
            assert_eq!(read.sender_device, alice.device.device_id());
        }

        // Alice reads her own events on this device (the inbound copy reads from the index
        // it was made at, so the app makes it with the session).
        let mut own = InboundGroup::from_outbound(&group);
        let blob = group.encrypt(&secret, b"moi").unwrap();
        assert_eq!(own.decrypt(&open_event(&secret, &blob).unwrap()).unwrap().body, b"moi");
    }

    #[test]
    fn blobs_hide_lengths_and_sessions() {
        let secret = ConversationSecret::generate(10, 1);
        let mut group = OutboundGroup::new(10, 1, "dev", NOW);
        let short = group.encrypt(&secret, b"a").unwrap();
        let longer = group.encrypt(&secret, &[b'a'; 40]).unwrap();
        assert_eq!(short.len(), longer.len());
        let session_id = group.session_id();
        let raw = String::from_utf8_lossy(&short).into_owned();
        assert!(!raw.contains(&session_id));
    }

    #[test]
    fn envelope_needs_the_right_secret() {
        let secret = ConversationSecret::generate(10, 1);
        let mut group = OutboundGroup::new(10, 1, "dev", NOW);
        let blob = group.encrypt(&secret, b"x").unwrap();
        assert!(open_event(&secret.rotate(), &blob).is_err());
        assert!(open_event(&ConversationSecret::generate(10, 1), &blob).is_err());
        // The same secret bytes bound to another conversation id.
        let moved = ConversationSecret { conversation_id: 11, ..secret.clone() };
        assert!(open_event(&moved, &blob).is_err());
        // And an outbound session refuses another conversation's secret.
        assert!(group.encrypt(&ConversationSecret::generate(11, 1), b"x").is_err());
    }

    #[test]
    fn delivery_tokens() {
        let secret = ConversationSecret::generate(10, 1);
        assert_eq!(secret.delivery_token(), secret.clone().delivery_token());
        assert_eq!(secret.delivery_hash(), sha256_hex(&secret.delivery_token()));
        assert_ne!(secret.delivery_token(), secret.rotate().delivery_token());
        let same_bytes_other_conv = ConversationSecret { conversation_id: 11, ..secret.clone() };
        assert_ne!(secret.delivery_token(), same_bytes_other_conv.delivery_token());
    }

    #[test]
    fn forged_sender_is_refused() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let mut carol = Person::new(3);
        let secret = ConversationSecret::generate(10, 1);

        // Carol makes a session that claims to be Alice's device, shares it with Bob.
        let mut fake = OutboundGroup::new(10, 1, alice.device.device_id(), NOW);
        let mut bob_in = share(&mut carol, &mut bob, &mut fake);
        let blob = fake.encrypt(&secret, b"je suis Alice").unwrap();
        // Bob bound the session to Carol's device, so the claim fails.
        assert_eq!(bob_in.decrypt(&open_event(&secret, &blob).unwrap()), Err(Error::Untrusted("event sender")));

        // An event of one conversation replayed into another one Bob shares with Alice.
        let mut group = OutboundGroup::new(10, 1, alice.device.device_id(), NOW);
        let mut bob_in = share(&mut alice, &mut bob, &mut group);
        let mut wrong = InboundGroup::from_room_key(
            &RoomKey { conversation_id: 12, ..group.room_key() },
            &alice.peer(),
        )
        .unwrap();
        let blob = group.encrypt(&secret, b"x").unwrap();
        let event = open_event(&secret, &blob).unwrap();
        assert_eq!(wrong.decrypt(&event), Err(Error::Untrusted("event of another conversation")));
        assert!(bob_in.decrypt(&event).is_ok());
    }

    #[test]
    fn late_joiner_reads_only_new_events() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let secret = ConversationSecret::generate(10, 1);
        let mut group = OutboundGroup::new(10, 1, alice.device.device_id(), NOW);
        let before = group.encrypt(&secret, b"avant").unwrap();
        let mut bob_in = share(&mut alice, &mut bob, &mut group);
        let after = group.encrypt(&secret, b"apres").unwrap();
        assert!(bob_in.decrypt(&open_event(&secret, &before).unwrap()).is_err());
        assert_eq!(bob_in.decrypt(&open_event(&secret, &after).unwrap()).unwrap().body, b"apres");
    }

    #[test]
    fn rotation_rules() {
        let device = |user: i64| crate::olm::Device::new(user).peer();
        let (bob, carol) = (device(2), device(3));
        let mut group = OutboundGroup::new(10, 1, "dev", NOW);
        group.mark_shared(&bob);
        group.mark_shared(&carol);
        let both: BTreeSet<String> = [bob.address(), carol.address()].into();
        assert!(!group.needs_rotation(NOW, &both));
        // Carol left.
        let only_bob: BTreeSet<String> = [bob.address()].into();
        assert!(group.needs_rotation(NOW, &only_bob));
        // A new device only needs the key, not a new session.
        let dave = device(4);
        let more: BTreeSet<String> = [bob.address(), carol.address(), dave.address()].into();
        assert!(!group.needs_rotation(NOW, &more));
        assert_eq!(group.missing(&more), vec![dave.address()]);
        // Age and use.
        assert!(group.needs_rotation(NOW + ROTATE_MS, &both));
        let secret = ConversationSecret::generate(10, 1);
        for _ in 0..ROTATE_MESSAGES {
            group.encrypt(&secret, b"x").unwrap();
        }
        assert!(group.needs_rotation(NOW, &both));
    }

    #[test]
    fn pickles_and_backup() {
        let mut alice = Person::new(1);
        let mut bob = Person::new(2);
        let secret = ConversationSecret::generate(10, 1);
        let key = SecretKey::generate();
        let mut group = OutboundGroup::new(10, 1, alice.device.device_id(), NOW);
        let bob_in = share(&mut alice, &mut bob, &mut group);
        let first = group.encrypt(&secret, b"un").unwrap();

        let mut group = OutboundGroup::unpickle(&group.pickle(&key), &key).unwrap();
        assert!(OutboundGroup::unpickle(&group.pickle(&key), &SecretKey::generate()).is_err());
        let second = group.encrypt(&secret, b"deux").unwrap();

        let mut bob_in = InboundGroup::unpickle(&bob_in.pickle(&key), &key).unwrap();
        assert_eq!(bob_in.decrypt(&open_event(&secret, &second).unwrap()).unwrap().index, 1);

        // Restored from the backup on a new device: reads from the first known index.
        let backup = serde_json::to_string(&bob_in.export()).unwrap();
        let mut restored = InboundGroup::import(&serde_json::from_str(&backup).unwrap()).unwrap();
        assert_eq!(restored.sender(), (1, alice.device.device_id()));
        assert_eq!(restored.decrypt(&open_event(&secret, &first).unwrap()).unwrap().body, b"un");
        assert_eq!(restored.decrypt(&open_event(&secret, &second).unwrap()).unwrap().body, b"deux");
        let mut bad = bob_in.export();
        bad.session_id = "other".into();
        assert!(InboundGroup::import(&bad).is_err());
    }
}
