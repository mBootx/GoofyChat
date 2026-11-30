//! One device's whole key state, without any I/O: the app fetches and posts, the keyring
//! decides what to encrypt, for whom, and what to trust.
//!
//! - **Identity:** the user's master key, this device's Olm account, the backup key (and
//!   its passphrase-wrapped copy) and the account data key.
//! - **Peers:** master keys pinned on first use ([`Keyring::verify_user`]); a changed one is
//!   refused until the user accepts it.
//! - **Conversations:** the secret of each epoch, this device's Megolm session per
//!   conversation, the inbound sessions of every sender.
//!
//! Sending in a conversation:
//! 1. no secret for the server's current epoch: [`Keyring::next_secret`], `PUT delivery`,
//!    then [`Keyring::adopt_secret`] once the server took it;
//! 2. [`Keyring::devices_to_claim`] then `POST /api/keys/claim` for those;
//! 3. [`Keyring::share`] gives the to-device envelopes (secret + room key) to post;
//! 4. [`Keyring::encrypt`] gives the blob to post with the delivery token.
//!
//! Save ([`Keyring::save`]) after every call that takes `&mut self`, before posting what it
//! produced: a Megolm or Olm key must never be used twice.
//!
//! Audience keys (profile, notes, stories, guestbook; see [`crate::audience`]): the server
//! keeps each user's current epoch. To seal, the app needs this user's key of that epoch
//! ([`Keyring::own_audience`]); without it, or when the server asks for a rotation (a
//! friendship ended), it registers [`Keyring::next_audience`] with `PUT` and
//! [`Keyring::adopt_audience`]s it. [`Keyring::share_audience`] sends every epoch's key
//! to friends' devices and to this user's other devices.

use crate::{
    audience::{AudienceKey, Purpose},
    backup::{self, BackupContents, KdfParams, WrappedKey},
    group::{open_event, ConversationSecret, Decrypted, InboundGroup, OutboundGroup, RoomKey},
    identity::{PeerDevice, SignedDevice, UserIdentity},
    olm::{Device, Envelope, SignedOneTimeKey},
    secret::SecretKey,
    Error, Result,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const LABEL: &str = "goofychat/keyring/v1";
/// One-time keys kept on the server for this device.
pub const ONE_TIME_KEYS: usize = 50;

/// What travels inside an Olm envelope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToDevice {
    /// A conversation's secret for one epoch, with the sender's Megolm key for it.
    ConversationKeys { secret: ConversationSecret, room_key: RoomKey },
    /// Every audience key of the sender (all epochs).
    AudienceKeys { keys: Vec<AudienceKey> },
    /// WebRTC SDP offer/answer, ICE candidate or screen-share notice (`proto::CallSignal` JSON).
    CallSignal { signal: String },
}

/// What [`Keyring::receive`] learnt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    ConversationKeys { conversation_id: i64, epoch: u32 },
    AudienceKeys { owner: i64 },
    CallSignal { sender_user: i64, sender_device: String, signal: String },
}

/// Keys to publish for a new device (`POST /api/keys/devices`).
#[derive(Serialize, Clone, Debug)]
pub struct DeviceUpload {
    pub device: SignedDevice,
    pub one_time_keys: Vec<SignedOneTimeKey>,
    pub fallback_key: Option<SignedOneTimeKey>,
}

/// More keys for the server (`POST /api/keys/one-time`).
#[derive(Serialize, Clone, Debug)]
pub struct KeyUpload {
    pub one_time_keys: Vec<SignedOneTimeKey>,
    pub fallback_key: Option<SignedOneTimeKey>,
}

pub struct Keyring {
    user_id: i64,
    identity: UserIdentity,
    device: Device,
    backup_key: SecretKey,
    wrapped: WrappedKey,
    account_data_key: SecretKey,
    secrets: BTreeMap<(i64, u32), ConversationSecret>,
    /// This device's sending session per conversation, with the epoch it belongs to.
    outbound: HashMap<i64, (u32, OutboundGroup)>,
    /// By Megolm session id.
    inbound: HashMap<String, InboundGroup>,
    masters: BTreeMap<i64, String>,
    backup_dirty: bool,
    /// This user's audience keys, by epoch.
    audience: BTreeMap<u32, AudienceKey>,
    /// Friends' audience keys, by owner and epoch.
    friends_audience: BTreeMap<(i64, u32), AudienceKey>,
    /// Devices this one gave the audience keys to, with the newest epoch they got.
    audience_shared: BTreeMap<String, u32>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    user_id: i64,
    identity: String,
    device: String,
    backup_key: SecretKey,
    wrapped: WrappedKey,
    account_data_key: SecretKey,
    secrets: Vec<ConversationSecret>,
    outbound: Vec<(u32, String)>,
    inbound: Vec<String>,
    masters: BTreeMap<i64, String>,
    backup_dirty: bool,
    #[serde(default)]
    audience: Vec<AudienceKey>,
    #[serde(default)]
    friends_audience: Vec<AudienceKey>,
    #[serde(default)]
    audience_shared: BTreeMap<String, u32>,
}

impl Keyring {
    /// A brand new identity (first device of the account, or starting over). Slow: wraps
    /// the backup key with the passphrase.
    pub fn create(user_id: i64, passphrase: &str, kdf: KdfParams) -> Result<Self> {
        let backup_key = SecretKey::generate();
        let wrapped = backup::wrap(passphrase, &backup_key, kdf)?;
        Ok(Keyring {
            user_id,
            identity: UserIdentity::generate(),
            device: Device::new(user_id),
            backup_key,
            wrapped,
            account_data_key: SecretKey::generate(),
            secrets: BTreeMap::new(),
            outbound: HashMap::new(),
            inbound: HashMap::new(),
            masters: BTreeMap::new(),
            backup_dirty: true,
            audience: BTreeMap::new(),
            friends_audience: BTreeMap::new(),
            audience_shared: BTreeMap::new(),
        })
    }

    /// A new device of an existing account, from the key backup and its passphrase. A
    /// wrong passphrase gives [`Error::Decrypt`].
    pub fn restore(user_id: i64, passphrase: &str, wrapped: WrappedKey, sealed_backup: &str) -> Result<Self> {
        let backup_key = backup::unwrap(passphrase, &wrapped)?;
        let contents = backup::open_backup(&backup_key, sealed_backup)?;
        let mut keyring = Keyring {
            user_id,
            identity: UserIdentity::import(&contents.master)?,
            device: Device::new(user_id),
            backup_key,
            wrapped,
            account_data_key: contents.account_data_key.clone().unwrap_or_else(SecretKey::generate),
            secrets: BTreeMap::new(),
            outbound: HashMap::new(),
            inbound: HashMap::new(),
            masters: BTreeMap::new(),
            backup_dirty: contents.account_data_key.is_none(),
            audience: BTreeMap::new(),
            friends_audience: BTreeMap::new(),
            audience_shared: BTreeMap::new(),
        };
        keyring.import(contents);
        Ok(keyring)
    }

    pub fn user_id(&self) -> i64 {
        self.user_id
    }

    pub fn device_id(&self) -> &str {
        self.device.device_id()
    }

    /// The public master key (`PUT /api/keys/master`).
    pub fn master_key(&self) -> String {
        self.identity.public_key()
    }

    /// The passphrase-wrapped backup key, sent with every backup upload.
    pub fn wrapped(&self) -> &WrappedKey {
        &self.wrapped
    }

    /// Wraps the backup key again with a new passphrase (slow).
    pub fn change_passphrase(&mut self, passphrase: &str, kdf: KdfParams) -> Result<()> {
        self.wrapped = backup::wrap(passphrase, &self.backup_key, kdf)?;
        self.backup_dirty = true;
        Ok(())
    }

    pub fn account_data_key(&self) -> &SecretKey {
        &self.account_data_key
    }

    // ---- device linking (QR / 6-word code) ----

    /// Returns the lookup `code_hash` for `code_input` (6 words or QR URI) on this user.
    pub fn link_code_hash(&self, code_input: &str) -> Result<String> {
        let code = crate::link::parse_code(code_input)?;
        Ok(crate::link::derive(self.user_id, &code).0)
    }

    /// Approves a pending device link (`request_blob` from `GET /api/keys/link/{hash}`):
    /// signs the new device with this user's master key, opens an Olm session to it, and
    /// returns the `answer` blob to upload (`PUT /api/keys/link/{hash}`). Save the keyring
    /// before uploading.
    pub fn approve_link(&mut self, code_input: &str, request_blob: &str) -> Result<String> {
        let code = crate::link::parse_code(code_input)?;
        let (_, link_key) = crate::link::derive(self.user_id, &code);
        let (req, peer) = crate::link::open_request(self.user_id, &link_key, request_blob)?;
        let signed_device = SignedDevice {
            master_signature: self.identity.sign_device(&req.keys),
            device_signature: req.device_signature,
            keys: req.keys,
        };
        let payload = crate::link::LinkPayload {
            signed_device,
            backup_key: self.backup_key.clone(),
            wrapped: self.wrapped.clone(),
            contents: self.contents(),
        };
        let plain = serde_json::to_vec(&payload).expect("link payload serializes");
        let envelope = self.device.encrypt_to(&peer, Some(&req.one_time_key), &plain)?;
        let answer = crate::link::LinkAnswer { approver: self.signed_device(), envelope };
        Ok(crate::link::seal_answer(&link_key, &answer))
    }

    /// Completes a [`crate::link::PendingLink`] on the new device once `answer_blob`
    /// arrives from the approving device, yielding a ready [`Keyring`].
    pub fn from_link(mut pending: crate::link::PendingLink, answer_blob: &str) -> Result<Self> {
        let (identity, payload) =
            crate::link::open_answer(pending.user_id, &pending.link_key, &mut pending.device, answer_blob)?;
        let account_data_key = payload
            .contents
            .account_data_key
            .clone()
            .unwrap_or_else(SecretKey::generate);
        let backup_dirty = payload.contents.account_data_key.is_none();
        let mut keyring = Keyring {
            user_id: pending.user_id,
            identity,
            device: pending.device,
            backup_key: payload.backup_key,
            wrapped: payload.wrapped,
            account_data_key,
            secrets: BTreeMap::new(),
            outbound: HashMap::new(),
            inbound: HashMap::new(),
            masters: BTreeMap::new(),
            backup_dirty,
            audience: BTreeMap::new(),
            friends_audience: BTreeMap::new(),
            audience_shared: BTreeMap::new(),
        };
        keyring.import(payload.contents);
        Ok(keyring)
    }

    // ---- publishing this device ----

    /// This device as published (`POST /api/keys/devices` also binds the session to it).
    pub fn signed_device(&self) -> SignedDevice {
        self.device.signed(&self.identity)
    }

    /// The signed device and a first stock of keys. Call [`Keyring::mark_published`] once
    /// the server has them.
    pub fn device_upload(&mut self) -> DeviceUpload {
        let one_time_keys = self.device.generate_one_time_keys(ONE_TIME_KEYS);
        let fallback_key = self.device.generate_fallback_key();
        DeviceUpload { device: self.device.signed(&self.identity), one_time_keys, fallback_key }
    }

    pub fn mark_published(&mut self) {
        self.device.mark_published();
    }

    /// Keys to top the server up with, given what it holds; None when it has enough.
    pub fn replenish(&mut self, on_server: usize, has_fallback: bool) -> Option<KeyUpload> {
        let unpublished = self.device.unpublished_one_time_keys().len();
        let missing = ONE_TIME_KEYS.saturating_sub(on_server + unpublished);
        if on_server >= ONE_TIME_KEYS / 2 && has_fallback && unpublished == 0 {
            return None;
        }
        if missing > 0 {
            self.device.generate_one_time_keys(missing);
        }
        let fallback_key = if has_fallback {
            self.device.unpublished_fallback_key()
        } else {
            self.device.generate_fallback_key()
        };
        let one_time_keys = self.device.unpublished_one_time_keys();
        (!one_time_keys.is_empty() || fallback_key.is_some()).then_some(KeyUpload { one_time_keys, fallback_key })
    }

    // ---- peers ----

    /// Checks a user's devices as the server lists them. Their master key is pinned the
    /// first time; a different one later is refused (`Untrusted("master key changed")`)
    /// until [`Keyring::accept_master`]. Devices with a bad signature are left out; so is
    /// this device. A user without keys has no devices.
    pub fn verify_user(&mut self, user_id: i64, master: Option<&str>, devices: &[SignedDevice]) -> Result<Vec<PeerDevice>> {
        let Some(master) = master else { return Ok(vec![]) };
        let trusted = if user_id == self.user_id {
            let own = self.identity.public_key();
            if own != master {
                return Err(Error::Untrusted("own master key replaced"));
            }
            own
        } else {
            match self.masters.get(&user_id) {
                Some(pinned) if pinned != master => return Err(Error::Untrusted("master key changed")),
                Some(pinned) => pinned.clone(),
                None => {
                    self.masters.insert(user_id, master.to_string());
                    self.backup_dirty = true;
                    master.to_string()
                }
            }
        };
        Ok(devices
            .iter()
            .filter_map(|d| d.verify(user_id, &trusted).ok())
            .filter(|d| !(d.user_id == self.user_id && d.device_id == self.device.device_id()))
            .collect())
    }

    /// The master key pinned for a user.
    pub fn pinned_master(&self, user_id: i64) -> Option<&str> {
        self.masters.get(&user_id).map(String::as_str)
    }

    /// The user accepted a friend's new master key.
    pub fn accept_master(&mut self, user_id: i64, master: &str) {
        self.masters.insert(user_id, master.to_string());
        self.backup_dirty = true;
    }

    // ---- conversations ----

    pub fn secret(&self, conversation_id: i64, epoch: u32) -> Option<&ConversationSecret> {
        self.secrets.get(&(conversation_id, epoch))
    }

    /// A secret for the epoch after the server's current one, to register with
    /// `PUT delivery` (not kept until [`Keyring::adopt_secret`]).
    pub fn next_secret(&self, conversation_id: i64, server_epoch: u32) -> ConversationSecret {
        ConversationSecret::generate(conversation_id, server_epoch + 1)
    }

    /// The server registered this secret: it is the conversation's new epoch.
    pub fn adopt_secret(&mut self, secret: ConversationSecret) {
        self.secrets.insert((secret.conversation_id, secret.epoch), secret);
        self.backup_dirty = true;
    }

    /// Makes sure this device has a usable sending session for the epoch.
    fn ensure_outbound(&mut self, conversation_id: i64, epoch: u32, devices: &BTreeSet<String>, now_ms: i64) {
        let fresh = self
            .outbound
            .get(&conversation_id)
            .is_some_and(|(e, group)| *e == epoch && !group.needs_rotation(now_ms, devices));
        if fresh {
            return;
        }
        let group = OutboundGroup::new(conversation_id, self.user_id, self.device.device_id(), now_ms);
        // Made before the first event so this device reads its own messages.
        let own = InboundGroup::from_outbound(&group);
        self.inbound.insert(own.session_id(), own);
        self.outbound.insert(conversation_id, (epoch, group));
        self.backup_dirty = true;
    }

    /// Member devices (`devices`: every other device of every member, this user's other
    /// devices included) that need the room key and have no Olm session yet: claim a
    /// one-time key for each.
    pub fn devices_to_claim(&mut self, conversation_id: i64, epoch: u32, devices: &[PeerDevice], now_ms: i64) -> Vec<PeerDevice> {
        let addresses: BTreeSet<String> = devices.iter().map(PeerDevice::address).collect();
        self.ensure_outbound(conversation_id, epoch, &addresses, now_ms);
        let missing: BTreeSet<String> = self.outbound[&conversation_id].1.missing(&addresses).into_iter().collect();
        devices
            .iter()
            .filter(|d| missing.contains(&d.address()) && !self.device.has_session(d))
            .cloned()
            .collect()
    }

    /// Envelopes carrying the epoch's secret and this device's room key to the member
    /// devices that do not have them. `claimed`: one-time keys by device address. A device
    /// with neither a session nor a key is skipped (it gets the key on a later send). If
    /// posting the envelopes fails, call [`Keyring::drop_outbound`].
    pub fn share(
        &mut self,
        conversation_id: i64,
        epoch: u32,
        devices: &[PeerDevice],
        claimed: &HashMap<String, SignedOneTimeKey>,
        now_ms: i64,
    ) -> Result<Vec<(PeerDevice, Envelope)>> {
        let secret = self.secrets.get(&(conversation_id, epoch)).cloned().ok_or(Error::MissingKey)?;
        let addresses: BTreeSet<String> = devices.iter().map(PeerDevice::address).collect();
        self.ensure_outbound(conversation_id, epoch, &addresses, now_ms);
        let (_, group) = self.outbound.get_mut(&conversation_id).expect("ensured above");
        let missing: BTreeSet<String> = group.missing(&addresses).into_iter().collect();
        let content = serde_json::to_vec(&ToDevice::ConversationKeys { secret, room_key: group.room_key() })
            .expect("plain struct serializes");
        let mut out = vec![];
        for device in devices.iter().filter(|d| missing.contains(&d.address())) {
            let key = claimed.get(&device.address());
            if key.is_none() && !self.device.has_session(device) {
                continue;
            }
            match self.device.encrypt_to(device, key, &content) {
                Ok(envelope) => {
                    group.mark_shared(device);
                    out.push((device.clone(), envelope));
                }
                // A forged or stale one-time key: skip that device.
                Err(Error::Untrusted(_)) | Err(Error::Format(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Forgets this device's sending session (its key could not be delivered): the next
    /// send makes and shares a new one.
    pub fn drop_outbound(&mut self, conversation_id: i64) {
        self.outbound.remove(&conversation_id);
    }

    /// Encrypts an event body: the blob to post. Call [`Keyring::share`] first.
    pub fn encrypt(&mut self, conversation_id: i64, epoch: u32, body: &[u8]) -> Result<Vec<u8>> {
        let secret = self.secrets.get(&(conversation_id, epoch)).ok_or(Error::MissingKey)?;
        let (group_epoch, group) = self.outbound.get_mut(&conversation_id).ok_or(Error::MissingKey)?;
        if *group_epoch != epoch {
            return Err(Error::MissingKey);
        }
        group.encrypt(secret, body)
    }

    /// Reads an event of a conversation. [`Error::MissingKey`]: fetch to-device messages
    /// and retry.
    pub fn decrypt(&mut self, conversation_id: i64, blob: &[u8]) -> Result<Decrypted> {
        let epoch = ConversationSecret::epoch_of(blob)?;
        let secret = self.secrets.get(&(conversation_id, epoch)).ok_or(Error::MissingKey)?;
        let event = open_event(secret, blob)?;
        let inbound = self.inbound.get_mut(&event.session_id).ok_or(Error::MissingKey)?;
        if inbound.conversation_id() != conversation_id {
            return Err(Error::Untrusted("session of another conversation"));
        }
        inbound.decrypt(&event)
    }

    /// The secret that deletes one of this user's events (`x-delete-secret`); its SHA-256
    /// goes with the post. `uid` is the random id inside the event, so every device of the
    /// user finds the same secret.
    pub fn delete_secret(&self, conversation_id: i64, uid: &str) -> String {
        self.account_data_key.derive(&format!("goofychat/delete/v1/{conversation_id}/{uid}")).to_b64()
    }

    // ---- to-device ----

    /// Opens a to-device envelope from `sender` (a verified device of the user the server
    /// named). `is_member(conversation, user)` must say whether that user belongs to the
    /// conversation: keys from anyone else are refused.
    pub fn receive(
        &mut self,
        sender: &PeerDevice,
        envelope: &Envelope,
        is_member: impl Fn(i64, i64) -> bool,
    ) -> Result<Received> {
        let plain = self.device.decrypt(envelope, sender)?;
        let content: ToDevice = serde_json::from_slice(&plain).map_err(|_| Error::Format("to-device content"))?;
        match content {
            ToDevice::ConversationKeys { secret, room_key } => {
                let conversation_id = secret.conversation_id;
                if room_key.conversation_id != conversation_id {
                    return Err(Error::Untrusted("keys of two conversations"));
                }
                if !is_member(conversation_id, sender.user_id) {
                    return Err(Error::Untrusted("sender not a member"));
                }
                let epoch = secret.epoch;
                // The first secret of an epoch wins: a member cannot swap it later.
                self.secrets.entry((conversation_id, epoch)).or_insert(secret);
                if !self.inbound.contains_key(&room_key.session_id) {
                    let inbound = InboundGroup::from_room_key(&room_key, sender)?;
                    self.inbound.insert(room_key.session_id.clone(), inbound);
                }
                self.backup_dirty = true;
                Ok(Received::ConversationKeys { conversation_id, epoch })
            }
            ToDevice::AudienceKeys { keys } => {
                // Only a user's own devices give out that user's keys.
                let owner = sender.user_id;
                if keys.is_empty() || keys.iter().any(|k| k.owner != owner) {
                    return Err(Error::Untrusted("audience key of someone else"));
                }
                for key in keys {
                    // The first key of an epoch wins, like conversation secrets.
                    if owner == self.user_id {
                        self.audience.entry(key.epoch).or_insert(key);
                    } else {
                        self.friends_audience.entry((owner, key.epoch)).or_insert(key);
                    }
                }
                self.backup_dirty = true;
                Ok(Received::AudienceKeys { owner })
            }
            ToDevice::CallSignal { signal } => Ok(Received::CallSignal {
                sender_user: sender.user_id,
                sender_device: sender.device_id.clone(),
                signal,
            }),
        }
    }

    // ---- call signalling ----

    /// Peer devices that have no Olm session yet, so a one-time key must be claimed first.
    pub fn call_devices_to_claim(&self, devices: &[PeerDevice]) -> Vec<PeerDevice> {
        devices.iter().filter(|d| !self.device.has_session(d)).cloned().collect()
    }

    /// Encrypts a WebRTC call signal (`proto::CallSignal` JSON) to a peer's verified devices.
    pub fn encrypt_call(
        &mut self,
        devices: &[PeerDevice],
        claimed: &HashMap<String, SignedOneTimeKey>,
        signal: String,
    ) -> Result<Vec<(PeerDevice, Envelope)>> {
        let content = serde_json::to_vec(&ToDevice::CallSignal { signal }).expect("plain struct serializes");
        let mut out = vec![];
        for device in devices {
            if device.user_id == self.user_id && device.device_id == self.device.device_id() {
                continue;
            }
            let key = claimed.get(&device.address());
            if key.is_none() && !self.device.has_session(device) {
                continue;
            }
            match self.device.encrypt_to(device, key, &content) {
                Ok(envelope) => out.push((device.clone(), envelope)),
                Err(Error::Untrusted(_)) | Err(Error::Format(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    // ---- audience keys ----

    /// This user's key of `epoch` (the server's current one), if this device has it.
    pub fn own_audience(&self, epoch: u32) -> Option<&AudienceKey> {
        self.audience.get(&epoch)
    }

    /// A key for the epoch after the server's current one, to register with `PUT` (not
    /// kept until [`Keyring::adopt_audience`]).
    pub fn next_audience(&self, server_epoch: u32) -> AudienceKey {
        AudienceKey { epoch: server_epoch + 1, ..AudienceKey::generate(self.user_id) }
    }

    /// The server registered this epoch: it seals from now on, and every device must get it.
    pub fn adopt_audience(&mut self, key: AudienceKey) {
        self.audience.insert(key.epoch, key);
        self.backup_dirty = true;
    }

    /// Seals for `owner`'s audience with the newest key of theirs this device has (a
    /// guestbook entry written on a friend's profile).
    pub fn seal_for_audience(&self, owner: i64, purpose: Purpose, plaintext: &[u8]) -> Result<Vec<u8>> {
        let key = if owner == self.user_id {
            self.audience.values().next_back()
        } else {
            self.friends_audience.range((owner, 0)..=(owner, u32::MAX)).next_back().map(|(_, k)| k)
        };
        Ok(key.ok_or(Error::MissingKey)?.seal(purpose, plaintext))
    }

    /// The newest epoch of this user's keys here (0: none yet).
    pub fn newest_audience(&self) -> u32 {
        self.audience.keys().next_back().copied().unwrap_or(0)
    }

    fn needs_audience(&self, device: &PeerDevice) -> bool {
        let newest = self.newest_audience();
        newest > 0 && self.audience_shared.get(&device.address()).map_or(true, |&had| had < newest)
    }

    /// Devices (friends' and this user's other ones) that need the audience keys and have
    /// no Olm session yet: claim a one-time key for each.
    pub fn audience_devices_to_claim(&self, devices: &[PeerDevice]) -> Vec<PeerDevice> {
        devices.iter().filter(|d| self.needs_audience(d) && !self.device.has_session(d)).cloned().collect()
    }

    /// Envelopes with every audience key of this user, for the devices that lack the
    /// newest one. `claimed`: one-time keys by device address; a device with neither a
    /// session nor a key is skipped. Call [`Keyring::forget_audience_shares`] if posting fails.
    pub fn share_audience(
        &mut self,
        devices: &[PeerDevice],
        claimed: &HashMap<String, SignedOneTimeKey>,
    ) -> Result<Vec<(PeerDevice, Envelope)>> {
        let newest = self.newest_audience();
        if newest == 0 {
            return Ok(vec![]);
        }
        let keys: Vec<AudienceKey> = self.audience.values().cloned().collect();
        let content = serde_json::to_vec(&ToDevice::AudienceKeys { keys }).expect("plain struct serializes");
        let targets: Vec<&PeerDevice> = devices.iter().filter(|d| self.needs_audience(d)).collect();
        let mut out = vec![];
        for device in targets {
            let key = claimed.get(&device.address());
            if key.is_none() && !self.device.has_session(device) {
                continue;
            }
            match self.device.encrypt_to(device, key, &content) {
                Ok(envelope) => {
                    self.audience_shared.insert(device.address(), newest);
                    out.push((device.clone(), envelope));
                }
                Err(Error::Untrusted(_)) | Err(Error::Format(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// The envelopes of [`Keyring::share_audience`] could not be posted: share again later.
    pub fn forget_audience_shares(&mut self, devices: &[PeerDevice]) {
        for device in devices {
            self.audience_shared.remove(&device.address());
        }
    }

    /// Seals with this user's key of `epoch` (see [`Keyring::own_audience`]).
    pub fn seal_audience(&self, epoch: u32, purpose: Purpose, plaintext: &[u8]) -> Result<Vec<u8>> {
        let key = self.audience.get(&epoch).ok_or(Error::MissingKey)?;
        Ok(key.seal(purpose, plaintext))
    }

    /// Opens what `owner` (a friend, or this user) sealed. [`Error::MissingKey`]: fetch
    /// to-device messages and retry, else it stays unreadable here.
    pub fn open_audience(&self, owner: i64, purpose: Purpose, blob: &[u8]) -> Result<Vec<u8>> {
        let epoch = AudienceKey::epoch_of(blob)?;
        let key = if owner == self.user_id {
            self.audience.get(&epoch)
        } else {
            self.friends_audience.get(&(owner, epoch))
        };
        key.ok_or(Error::MissingKey)?.open(purpose, blob)
    }

    // ---- backup ----

    /// Whether the backup on the server is behind; cleared by [`Keyring::sealed_backup`].
    pub fn backup_dirty(&self) -> bool {
        self.backup_dirty
    }

    fn contents(&self) -> BackupContents {
        BackupContents {
            master: self.identity.export(),
            conversations: self.secrets.values().cloned().collect(),
            room_keys: self.inbound.values().map(InboundGroup::export).collect(),
            account_data_key: Some(self.account_data_key.clone()),
            masters: self.masters.clone(),
            audience: self.audience.values().cloned().collect(),
            friends_audience: self.friends_audience.values().cloned().collect(),
            ..Default::default()
        }
    }

    /// The backup to upload. Call [`Keyring::backup_saved`] once the server took it.
    pub fn sealed_backup(&self) -> String {
        backup::seal_backup(&self.backup_key, &self.contents())
    }

    pub fn backup_saved(&mut self) {
        self.backup_dirty = false;
    }

    /// Adds what another device of this user put in the backup (the upload raced).
    pub fn merge_backup(&mut self, sealed: &str) -> Result<()> {
        let contents = backup::open_backup(&self.backup_key, sealed)?;
        if UserIdentity::import(&contents.master)?.public_key() != self.identity.public_key() {
            return Err(Error::Untrusted("backup of another identity"));
        }
        self.import(contents);
        self.backup_dirty = true;
        Ok(())
    }

    fn import(&mut self, contents: BackupContents) {
        for secret in contents.conversations {
            self.secrets.entry((secret.conversation_id, secret.epoch)).or_insert(secret);
        }
        for key in contents.room_keys {
            if !self.inbound.contains_key(&key.session_id) {
                if let Ok(inbound) = InboundGroup::import(&key) {
                    self.inbound.insert(key.session_id.clone(), inbound);
                }
            }
        }
        for (user, master) in contents.masters {
            self.masters.entry(user).or_insert(master);
        }
        for key in contents.audience.into_iter().filter(|k| k.owner == self.user_id) {
            self.audience.entry(key.epoch).or_insert(key);
        }
        for key in contents.friends_audience.into_iter().filter(|k| k.owner != self.user_id) {
            self.friends_audience.entry((key.owner, key.epoch)).or_insert(key);
        }
    }

    // ---- local storage ----

    /// Everything, sealed with the device's local key.
    pub fn save(&self, key: &SecretKey) -> String {
        let saved = Saved {
            user_id: self.user_id,
            identity: self.identity.export(),
            device: self.device.pickle(key),
            backup_key: self.backup_key.clone(),
            wrapped: self.wrapped.clone(),
            account_data_key: self.account_data_key.clone(),
            secrets: self.secrets.values().cloned().collect(),
            outbound: self.outbound.values().map(|(epoch, group)| (*epoch, group.pickle(key))).collect(),
            inbound: self.inbound.values().map(|group| group.pickle(key)).collect(),
            masters: self.masters.clone(),
            backup_dirty: self.backup_dirty,
            audience: self.audience.values().cloned().collect(),
            friends_audience: self.friends_audience.values().cloned().collect(),
            audience_shared: self.audience_shared.clone(),
        };
        let json = serde_json::to_vec(&saved).expect("keyring serializes");
        crate::b64(&key.seal_labeled(LABEL, &json))
    }

    pub fn load(data: &str, key: &SecretKey) -> Result<Self> {
        let json = key.open_labeled(LABEL, &crate::unb64(data)?)?;
        let saved: Saved = serde_json::from_slice(&json).map_err(|_| Error::Format("keyring"))?;
        let mut outbound = HashMap::new();
        for (epoch, pickle) in saved.outbound {
            let group = OutboundGroup::unpickle(&pickle, key)?;
            outbound.insert(group.conversation_id(), (epoch, group));
        }
        let mut inbound = HashMap::new();
        for pickle in saved.inbound {
            let group = InboundGroup::unpickle(&pickle, key)?;
            inbound.insert(group.session_id(), group);
        }
        Ok(Keyring {
            user_id: saved.user_id,
            identity: UserIdentity::import(&saved.identity)?,
            device: Device::unpickle(&saved.device, key)?,
            backup_key: saved.backup_key,
            wrapped: saved.wrapped,
            account_data_key: saved.account_data_key,
            secrets: saved.secrets.into_iter().map(|s| ((s.conversation_id, s.epoch), s)).collect(),
            outbound,
            inbound,
            masters: saved.masters,
            backup_dirty: saved.backup_dirty,
            audience: saved.audience.into_iter().map(|k| (k.epoch, k)).collect(),
            friends_audience: saved.friends_audience.into_iter().map(|k| ((k.owner, k.epoch), k)).collect(),
            audience_shared: saved.audience_shared,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000_000;
    const CONV: i64 = 7;
    /// Cheap enough for tests, still above the minimum.
    const KDF: KdfParams = KdfParams::MINIMUM;

    fn keyring(user: i64) -> Keyring {
        let mut k = Keyring::create(user, "une phrase assez longue", KDF).unwrap();
        k.device_upload();
        k.mark_published();
        k
    }

    /// What the server would list for `of`, as `me` verifies it.
    fn devices_of(me: &mut Keyring, of: &Keyring) -> Vec<PeerDevice> {
        let signed = of.device.signed(&of.identity);
        me.verify_user(of.user_id, Some(&of.master_key()), &[signed]).unwrap()
    }

    /// The server hands out one of `of`'s published one-time keys.
    fn claim(of: &mut Keyring) -> SignedOneTimeKey {
        of.device.generate_one_time_keys(1);
        let key = of.device.unpublished_one_time_keys().remove(0);
        of.device.mark_published();
        key
    }

    /// `from` sends `body` to `to` in CONV at `epoch`, delivering the keys over Olm.
    fn send(from: &mut Keyring, to: &mut Keyring, epoch: u32, body: &[u8]) -> Vec<u8> {
        let devices = devices_of(from, to);
        let mut claimed = HashMap::new();
        for device in from.devices_to_claim(CONV, epoch, &devices, NOW) {
            claimed.insert(device.address(), claim(to));
        }
        let from_device = devices_of(to, from).remove(0);
        for (_, envelope) in from.share(CONV, epoch, &devices, &claimed, NOW).unwrap() {
            to.receive(&from_device, &envelope, |_, _| true).unwrap();
        }
        from.encrypt(CONV, epoch, body).unwrap()
    }

    #[test]
    fn two_people_talk() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        let secret = alice.next_secret(CONV, 0);
        assert_eq!(secret.epoch, 1);
        alice.adopt_secret(secret);

        let blob = send(&mut alice, &mut bob, 1, b"salut");
        let read = bob.decrypt(CONV, &blob).unwrap();
        assert_eq!((read.sender_user, read.body.as_slice()), (1, &b"salut"[..]));
        // Alice reads her own event.
        assert_eq!(alice.decrypt(CONV, &blob).unwrap().body, b"salut");

        // Bob answers: he has the secret, makes his own session, shares it back (no
        // one-time key needed, the Olm session exists).
        let devices = devices_of(&mut bob, &alice);
        assert!(bob.devices_to_claim(CONV, 1, &devices, NOW).is_empty());
        let bob_device = devices_of(&mut alice, &bob).remove(0);
        for (_, envelope) in bob.share(CONV, 1, &devices, &HashMap::new(), NOW).unwrap() {
            alice.receive(&bob_device, &envelope, |_, _| true).unwrap();
        }
        let reply = bob.encrypt(CONV, 1, b"coucou").unwrap();
        assert_eq!(alice.decrypt(CONV, &reply).unwrap().sender_user, 2);
        // Keys already shared are not sent again.
        assert!(bob.share(CONV, 1, &devices, &HashMap::new(), NOW).unwrap().is_empty());
    }

    #[test]
    fn missing_keys_and_strangers() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        alice.adopt_secret(alice.next_secret(CONV, 0));
        let devices = devices_of(&mut alice, &bob);
        let claimed: HashMap<_, _> = [(devices[0].address(), claim(&mut bob))].into();
        let envelopes = alice.share(CONV, 1, &devices, &claimed, NOW).unwrap();
        let blob = alice.encrypt(CONV, 1, b"x").unwrap();
        assert_eq!(bob.decrypt(CONV, &blob), Err(Error::MissingKey));
        // Keys from someone who is not a member are refused.
        let alice_device = devices_of(&mut bob, &alice).remove(0);
        let refused = bob.receive(&alice_device, &envelopes[0].1, |_, user| user != 1);
        assert_eq!(refused, Err(Error::Untrusted("sender not a member")));
        // No secret for the epoch: nothing to share or encrypt.
        assert_eq!(alice.encrypt(CONV, 2, b"x"), Err(Error::MissingKey));
        assert!(alice.share(CONV, 2, &devices, &HashMap::new(), NOW).is_err());
        // An event read under another conversation id fails.
        let other = send(&mut alice, &mut bob, 1, b"y");
        assert!(bob.decrypt(CONV + 1, &other).is_err());
    }

    #[test]
    fn new_epoch_new_session() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        alice.adopt_secret(alice.next_secret(CONV, 0));
        send(&mut alice, &mut bob, 1, b"un");
        let first_session = alice.outbound[&CONV].1.session_id();
        // A member left: the next epoch has a new secret and a new Megolm session.
        alice.adopt_secret(alice.next_secret(CONV, 1));
        let blob = send(&mut alice, &mut bob, 2, b"deux");
        assert_ne!(alice.outbound[&CONV].1.session_id(), first_session);
        assert_eq!(bob.decrypt(CONV, &blob).unwrap().body, b"deux");
        assert!(bob.secret(CONV, 2).is_some());
    }

    #[test]
    fn master_keys_are_pinned() {
        let mut alice = keyring(1);
        let bob = keyring(2);
        let signed = bob.device.signed(&bob.identity);
        assert_eq!(alice.verify_user(2, Some(&bob.master_key()), &[signed.clone()]).unwrap().len(), 1);
        // The server shows another master key with a device it signed.
        let impostor = keyring(2);
        let forged = impostor.device.signed(&impostor.identity);
        assert_eq!(
            alice.verify_user(2, Some(&impostor.master_key()), &[forged.clone()]),
            Err(Error::Untrusted("master key changed"))
        );
        // A device not signed by the pinned key is left out.
        assert!(alice.verify_user(2, Some(&bob.master_key()), &[forged]).unwrap().is_empty());
        alice.accept_master(2, &impostor.master_key());
        assert_eq!(alice.pinned_master(2), Some(impostor.master_key().as_str()));
        // Own devices: this one is left out, the master must be ours.
        let own = alice.device.signed(&alice.identity);
        assert!(alice.verify_user(1, Some(&alice.master_key()), &[own]).unwrap().is_empty());
        assert!(alice.verify_user(1, Some(&bob.master_key()), &[]).is_err());
        assert!(alice.verify_user(3, None, &[]).unwrap().is_empty());
    }

    #[test]
    fn backup_restores_history_on_a_new_device() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        alice.adopt_secret(alice.next_secret(CONV, 0));
        devices_of(&mut bob, &alice);
        let blob = send(&mut alice, &mut bob, 1, b"souvenir");
        assert!(bob.backup_dirty());
        let sealed = bob.sealed_backup();
        bob.backup_saved();
        assert!(!bob.backup_dirty());

        let wrong = Keyring::restore(2, "pas la bonne phrase", bob.wrapped().clone(), &sealed);
        assert!(matches!(wrong, Err(Error::Decrypt)));
        let mut phone = Keyring::restore(2, "une phrase assez longue", bob.wrapped().clone(), &sealed).unwrap();
        assert_ne!(phone.device_id(), bob.device_id());
        assert_eq!(phone.master_key(), bob.master_key());
        assert_eq!(phone.decrypt(CONV, &blob).unwrap().body, b"souvenir");
        assert_eq!(phone.pinned_master(1), Some(alice.master_key().as_str()));
        assert_eq!(phone.delete_secret(CONV, "u1"), bob.delete_secret(CONV, "u1"));

        // A racing upload from another device is merged in.
        let mut carol = keyring(3);
        alice.adopt_secret(alice.next_secret(CONV + 1, 0));
        bob.adopt_secret(ConversationSecret::generate(CONV + 1, 1));
        phone.merge_backup(&bob.sealed_backup()).unwrap();
        assert!(phone.secret(CONV + 1, 1).is_some());
        assert!(phone.merge_backup(&carol.sealed_backup()).is_err());
        carol.change_passphrase("une autre phrase longue", KDF).unwrap();
        assert!(Keyring::restore(3, "une autre phrase longue", carol.wrapped().clone(), &carol.sealed_backup()).is_ok());
    }

    #[test]
    fn save_and_load() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        alice.adopt_secret(alice.next_secret(CONV, 0));
        send(&mut alice, &mut bob, 1, b"avant");
        let key = SecretKey::generate();
        let mut alice = Keyring::load(&alice.save(&key), &key).unwrap();
        let mut bob = Keyring::load(&bob.save(&key), &key).unwrap();
        assert!(Keyring::load(&bob.save(&key), &SecretKey::generate()).is_err());
        // The sessions continue where they were.
        let blob = send(&mut alice, &mut bob, 1, b"apres");
        assert_eq!(bob.decrypt(CONV, &blob).unwrap().index, 1);
    }

    /// `from` gives its audience keys to `to`'s device (claiming a key when needed).
    fn share_audience(from: &mut Keyring, to: &mut Keyring) -> usize {
        let devices = devices_of(from, to);
        let mut claimed = HashMap::new();
        for device in from.audience_devices_to_claim(&devices) {
            claimed.insert(device.address(), claim(to));
        }
        let from_device = devices_of(to, from).remove(0);
        let envelopes = from.share_audience(&devices, &claimed).unwrap();
        for (_, envelope) in &envelopes {
            assert_eq!(to.receive(&from_device, envelope, |_, _| false).unwrap(), Received::AudienceKeys { owner: from.user_id });
        }
        envelopes.len()
    }

    #[test]
    fn audience_keys_reach_friends_and_rotate() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        // Nothing to share before the first epoch.
        assert_eq!(share_audience(&mut alice, &mut bob), 0);
        assert!(alice.own_audience(1).is_none());
        let first = alice.next_audience(0);
        assert_eq!(first.epoch, 1);
        alice.adopt_audience(first);
        let note = alice.seal_audience(1, Purpose::Note, b"au parc").unwrap();
        assert_eq!(bob.open_audience(1, Purpose::Note, &note), Err(Error::MissingKey));
        assert_eq!(share_audience(&mut alice, &mut bob), 1);
        assert_eq!(bob.open_audience(1, Purpose::Note, &note).unwrap(), b"au parc");
        assert_eq!(alice.open_audience(1, Purpose::Note, &note).unwrap(), b"au parc");
        assert!(bob.open_audience(1, Purpose::Story, &note).is_err());
        // Already shared: nothing sent again.
        assert_eq!(share_audience(&mut alice, &mut bob), 0);

        // A new epoch reaches Bob with the old ones; old blobs stay readable.
        alice.adopt_audience(alice.next_audience(1));
        let story = alice.seal_audience(2, Purpose::Story, b"plage").unwrap();
        assert_eq!(share_audience(&mut alice, &mut bob), 1);
        assert_eq!(bob.open_audience(1, Purpose::Story, &story).unwrap(), b"plage");
        assert_eq!(bob.open_audience(1, Purpose::Note, &note).unwrap(), b"au parc");
        assert_eq!(alice.seal_audience(3, Purpose::Note, b"x"), Err(Error::MissingKey));
        // Bob writes on Alice's wall with her newest key; Alice reads it.
        let entry = bob.seal_for_audience(1, Purpose::Guestbook, b"coucou").unwrap();
        assert_eq!(AudienceKey::epoch_of(&entry).unwrap(), 2);
        assert_eq!(alice.open_audience(1, Purpose::Guestbook, &entry).unwrap(), b"coucou");
        assert_eq!(alice.seal_for_audience(9, Purpose::Guestbook, b"x"), Err(Error::MissingKey));
        assert_eq!(alice.newest_audience(), 2);

        // Keys claiming to be someone else's are refused.
        let bob_device = devices_of(&mut alice, &bob).remove(0);
        let forged = serde_json::to_vec(&ToDevice::AudienceKeys { keys: vec![AudienceKey::generate(3)] }).unwrap();
        let envelope = alice.device.encrypt_to(&bob_device, None, &forged).unwrap();
        let alice_device = devices_of(&mut bob, &alice).remove(0);
        assert_eq!(
            bob.receive(&alice_device, &envelope, |_, _| false),
            Err(Error::Untrusted("audience key of someone else"))
        );

        // Backups, local saves and a new device keep them.
        let key = SecretKey::generate();
        let bob = Keyring::load(&bob.save(&key), &key).unwrap();
        assert_eq!(bob.open_audience(1, Purpose::Story, &story).unwrap(), b"plage");
        let phone = Keyring::restore(1, "une phrase assez longue", alice.wrapped().clone(), &alice.sealed_backup()).unwrap();
        assert_eq!(phone.own_audience(2), alice.own_audience(2));
        let restored = Keyring::restore(2, "une phrase assez longue", bob.wrapped().clone(), &bob.sealed_backup()).unwrap();
        assert_eq!(restored.open_audience(1, Purpose::Note, &note).unwrap(), b"au parc");
    }

    #[test]
    fn one_time_keys_are_topped_up() {
        let mut alice = keyring(1);
        assert!(alice.replenish(ONE_TIME_KEYS, true).is_none());
        let upload = alice.replenish(10, true).unwrap();
        assert_eq!(upload.one_time_keys.len(), ONE_TIME_KEYS - 10);
        assert!(upload.fallback_key.is_none());
        alice.mark_published();
        let upload = alice.replenish(ONE_TIME_KEYS, false).unwrap();
        assert!(upload.one_time_keys.is_empty() && upload.fallback_key.is_some());
    }

    #[test]
    fn call_signals_travel_over_olm() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        let devices = devices_of(&mut alice, &bob);
        let to_claim = alice.call_devices_to_claim(&devices);
        assert_eq!(to_claim.len(), 1);
        let claimed: HashMap<_, _> = [(devices[0].address(), claim(&mut bob))].into();
        let sdp = r#"{"action":"offer","payload":{"sdp":"v=0..."}}"#.to_string();
        let envelopes = alice.encrypt_call(&devices, &claimed, sdp.clone()).unwrap();
        assert_eq!(envelopes.len(), 1);
        assert!(alice.call_devices_to_claim(&devices).is_empty(), "olm session now exists");

        let alice_device = devices_of(&mut bob, &alice).remove(0);
        let got = bob.receive(&alice_device, &envelopes[0].1, |_, _| false).unwrap();
        assert_eq!(
            got,
            Received::CallSignal {
                sender_user: 1,
                sender_device: alice.device_id().to_string(),
                signal: sdp,
            }
        );
    }

    #[test]
    fn device_linking_by_words_and_qr() {
        let mut alice = keyring(1);
        let mut bob = keyring(2);
        alice.adopt_secret(alice.next_secret(CONV, 0));
        devices_of(&mut bob, &alice);
        let old_msg = send(&mut alice, &mut bob, 1, b"historique");

        // Bob opens a new desktop (6 words) and a new tablet (QR URI).
        let pending_words = crate::link::PendingLink::create(2);
        let words = pending_words.words().to_string();
        assert_eq!(words.split_whitespace().count(), 6);
        let hash = bob.link_code_hash(&words).unwrap();
        assert_eq!(hash, pending_words.code_hash());
        // Wrong words cannot open the request.
        assert!(bob.approve_link("abricot abricot abricot abricot abricot abricot", pending_words.request_blob()).is_err());

        let answer = bob.approve_link(&words, pending_words.request_blob()).unwrap();
        let mut desktop = Keyring::from_link(pending_words, &answer).unwrap();
        assert_eq!(desktop.master_key(), bob.master_key());
        assert_ne!(desktop.device_id(), bob.device_id());
        assert_eq!(desktop.decrypt(CONV, &old_msg).unwrap().body, b"historique");
        assert_eq!(desktop.account_data_key(), bob.account_data_key());
        // The linked device's own signed_device verifies under Bob's master key.
        assert!(desktop.signed_device().verify(2, &bob.master_key()).is_ok());

        // Same via QR payload.
        let pending_qr = crate::link::PendingLink::create(2);
        let qr = pending_qr.qr_uri().to_string();
        let answer_qr = desktop.approve_link(&qr, pending_qr.request_blob()).unwrap();
        let mut tablet = Keyring::from_link(pending_qr, &answer_qr).unwrap();
        assert_eq!(tablet.decrypt(CONV, &old_msg).unwrap().body, b"historique");
    }
}
