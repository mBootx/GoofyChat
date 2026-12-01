//! End-to-end encryption in the app (docs/plan-e2ee.md, step 3).
//!
//! The `crypto` crate's [`Keyring`] holds every key of this device; this module does the
//! I/O around it: local storage (sealed in IndexedDB, its key in localStorage), the first
//! run (recovery passphrase), publishing the device, fetching to-device messages, the key
//! backup, and sending and reading conversation events. `files` handles encrypted media,
//! `content` turns events into the `Message`s the chat screens show, `setup` is the
//! passphrase screen.
//!
//! Messages sent from this version on are events: encrypted, posted without the session
//! (sealed sender). Older plaintext messages still show above them until the migration.

mod account;
mod audience;
mod calls;
mod content;
mod devices;
mod files;
mod migrate;
mod setup;

pub use account::{add_sticker, load_stickers, remove_stickers};
pub use audience::{
    dress, dress_profile, edit_post, learn_friends, learn_own, open_comment, open_own, open_entry, open_note, open_post, open_story,
    post_comment, post_guestbook, post_note, post_story, profiles_changed, publish_post, save_profile,
    share_audience,
    PostItem, PostView, SealedProfile, SealedStory,
};
pub use content::{clean_poll, event_id, is_event};
pub use devices::{on_device_link, DevicesSettings, EncryptionSettings, SafetyCodeModal};
pub use files::{encrypted, install as install_uploads, media_url, plain_bytes, remember_plain, remember_temp, upload_bytes};
pub use migrate::{CUTOFF_AT, MIGRATING};
pub use setup::{KeyChangeBanner, Setup};

use crate::{api, js, local_store, Ctx, Screen};
use content::{Body, Content, Decoded, EventBody, PinState};
use crypto::{
    backup::{KdfParams, WrappedKey},
    identity::{address, PeerDevice, SignedDevice},
    keyring::{Keyring, Received},
    olm::{Envelope, SignedOneTimeKey},
    secret::SecretKey,
    Error,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use futures_util::lock::Mutex;
use proto::{
    e2ee::{
        Claim, ClaimedKey, DeviceRef, Event, KeyBackup, KeyCount, MasterKey, NewDevice, NewEvent, OutgoingToDevice,
        PostedEvent, PutKeyBackup, ReadEvents, SendToDevice, SetDelivery, ToDeviceMessage, UploadKeys, UserKeys,
        Versioned,
    },
    Conversation, LayerContent, Message, NewMessage, NoteQuote, ReadMark,
};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
};

pub const NOT_READY: &str = "Le chiffrement n'est pas encore prêt.";
/// Events per page, like the old messages.
const PAGE: usize = 50;

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    /// Signed out.
    Off,
    Loading,
    /// First device of the account: choose a recovery passphrase.
    Create,
    /// The account has keys: type the passphrase (`has_backup`), or start over.
    Restore { has_backup: bool },
    Ready,
    Failed(String),
}

pub static STATUS: GlobalSignal<Status> = Signal::global(|| Status::Off);
/// Friends whose master key changed since it was pinned: nothing is sent to them until
/// the user accepts the new key ([`KeyChangeBanner`]).
pub static CHANGED: GlobalSignal<HashSet<i64>> = Signal::global(HashSet::new);

/// The open conversation: its plaintext messages from before E2EE, and its events.
#[derive(Default)]
struct Open {
    conversation: i64,
    legacy: Vec<Message>,
    events: BTreeSet<i64>,
    legacy_done: bool,
    events_done: bool,
}

thread_local! {
    static KEYRING: RefCell<Option<Keyring>> = const { RefCell::new(None) };
    /// One key operation at a time (Olm and Megolm keys must never be used twice).
    static LOCK: Rc<Mutex<()>> = Rc::new(Mutex::new(()));
    static PEERS: RefCell<HashMap<i64, Vec<PeerDevice>>> = RefCell::new(HashMap::new());
    static BACKUP_VERSION: Cell<i64> = const { Cell::new(0) };
    static DECODED: RefCell<HashMap<i64, Decoded>> = RefCell::new(HashMap::new());
    static OPEN: RefCell<Open> = RefCell::new(Open::default());
    static PINS: RefCell<HashMap<i64, PinState>> = RefCell::new(HashMap::new());
}

pub fn ready() -> bool {
    *STATUS.peek() == Status::Ready
}

fn set_status(status: Status) {
    *STATUS.write() = status;
}

fn need<R>(f: impl FnOnce(&mut Keyring) -> R) -> Result<R, String> {
    KEYRING.with(|k| k.borrow_mut().as_mut().map(f)).ok_or_else(|| NOT_READY.to_string())
}

fn crypto_error(error: Error) -> String {
    format!("Erreur de chiffrement ({error}).")
}

/// Between `crypto` and `proto` types with the same JSON.
fn convert<A: Serialize, B: DeserializeOwned>(value: &A) -> Result<B, String> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|_| "Données de chiffrement invalides.".to_string())
}

fn now() -> i64 {
    js_sys::Date::now() as i64
}

async fn locked() -> Rc<Mutex<()>> {
    LOCK.with(Rc::clone)
}

// ---- local storage ----

fn key_name(user: i64) -> String {
    format!("goofychat.e2ee.{user}")
}

fn store_name(user: i64) -> String {
    format!("e2ee.keyring.{user}")
}

/// The key that seals the keyring on this device (created once).
fn local_key(user: i64) -> SecretKey {
    if let Some(key) = local_store::ls_get(&key_name(user)).and_then(|k| SecretKey::from_b64(&k).ok()) {
        return key;
    }
    let key = SecretKey::generate();
    local_store::ls_set(&key_name(user), &key.to_b64());
    key
}

async fn save() -> Result<(), String> {
    let (user, data) = need(|k| (k.user_id(), k.save(&local_key(k.user_id()))))?;
    local_store::put_bytes(&store_name(user), data.as_bytes()).await
}

async fn load_local(user: i64) -> Option<Keyring> {
    let key = SecretKey::from_b64(&local_store::ls_get(&key_name(user))?).ok()?;
    let bytes = local_store::get_bytes(&store_name(user)).await.ok()??;
    Keyring::load(std::str::from_utf8(&bytes).ok()?, &key).ok()
}

async fn forget_local(user: i64) {
    let _ = local_store::delete_key(&store_name(user)).await;
}

fn install(keyring: Keyring) {
    KEYRING.with(|k| *k.borrow_mut() = Some(keyring));
}

/// Signed out: forget everything held in memory (the sealed keyring stays on the device).
pub fn reset() {
    KEYRING.with(|k| *k.borrow_mut() = None);
    PEERS.with(|p| p.borrow_mut().clear());
    DECODED.with(|d| d.borrow_mut().clear());
    PINS.with(|p| p.borrow_mut().clear());
    OPEN.with(|o| *o.borrow_mut() = Open::default());
    BACKUP_VERSION.with(|v| v.set(0));
    CHANGED.write().clear();
    files::reset();
    audience::reset();
    account::reset();
    calls::reset();
    migrate::reset();
    set_status(Status::Off);
}

// ---- start, first run, restore ----

fn device_name() -> String {
    if js::is_desktop() {
        return "Windows".into();
    }
    let agent = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"navigator".into()).ok())
        .and_then(|n| js_sys::Reflect::get(&n, &"userAgent".into()).ok())
        .and_then(|a| a.as_string())
        .unwrap_or_default();
    if agent.contains("Android") { "Android" } else { "Navigateur" }.into()
}

enum BindError {
    /// The account started over on another device: these keys are dead.
    Obsolete,
    Failed(api::Failure),
}

impl From<api::Failure> for BindError {
    fn from(f: api::Failure) -> Self {
        BindError::Failed(f)
    }
}

/// Publishes this device (binding the session to it), tops up its one-time keys and
/// uploads the backup if it is behind.
async fn bind(ctx: Ctx) -> Result<(), BindError> {
    let token = ctx.token();
    let user = ctx.my_id();
    let keys: UserKeys = api::get(&token, &format!("/api/users/{user}/keys")).await?;
    let master = need(|k| k.master_key()).map_err(|m| BindError::Failed(api::Failure { status: 0, message: m }))?;
    match keys.master_key {
        None => {
            let body = MasterKey { public_key: master, replace: false, password: String::new() };
            api::put_unit(&token, "/api/keys/master", &body).await?;
        }
        Some(current) if current != master => return Err(BindError::Obsolete),
        Some(_) => {}
    }
    let device = need(|k| k.signed_device()).and_then(|d| convert(&d));
    let device = device.map_err(|m| BindError::Failed(api::Failure { status: 0, message: m }))?;
    let body = NewDevice { device, name: device_name(), one_time_keys: vec![], fallback_key: None };
    let count: KeyCount = api::post(&token, "/api/keys/devices", &body).await?;
    top_up(ctx, count).await?;
    let _ = save().await;
    let _ = upload_backup(ctx).await;
    Ok(())
}

async fn top_up(ctx: Ctx, count: KeyCount) -> Result<(), api::Failure> {
    let Ok(Some(upload)) = need(|k| k.replenish(count.one_time_keys.max(0) as usize, count.has_fallback)) else {
        return Ok(());
    };
    let body = UploadKeys {
        one_time_keys: upload.one_time_keys.iter().filter_map(|k| convert(k).ok()).collect(),
        fallback_key: upload.fallback_key.as_ref().and_then(|k| convert(k).ok()),
    };
    let _: KeyCount = api::post(&ctx.token(), "/api/keys/one-time", &body).await?;
    let _ = need(|k| k.mark_published());
    let _ = save().await;
    Ok(())
}

/// After sign-in (and at start): loads this device's keys, or asks for the passphrase.
pub async fn start(ctx: Ctx) {
    let user = ctx.my_id();
    if user == 0 {
        return;
    }
    set_status(Status::Loading);
    let lock = locked().await;
    let _guard = lock.lock().await;
    if let Some(keyring) = load_local(user).await {
        // The keys are here: open the app at once, publish the device meanwhile.
        install(keyring);
        set_status(Status::Ready);
        match bind(ctx).await {
            Ok(()) => return became_ready(ctx),
            Err(BindError::Obsolete) => {
                // The account started over elsewhere: these keys are dead.
                forget_local(user).await;
                KEYRING.with(|k| *k.borrow_mut() = None);
                set_status(Status::Loading);
            }
            Err(BindError::Failed(f)) if f.status == 401 => return ctx.fail(f),
            // Offline: the device was published before.
            Err(BindError::Failed(_)) => return became_ready(ctx),
        }
    }
    let token = ctx.token();
    let status = match api::get::<KeyBackup>(&token, "/api/keys/backup").await {
        Ok(backup) => {
            BACKUP_VERSION.with(|v| v.set(backup.version));
            Status::Restore { has_backup: true }
        }
        Err(f) if f.status == 404 => match api::get::<UserKeys>(&token, &format!("/api/users/{user}/keys")).await {
            Ok(keys) if keys.master_key.is_none() => Status::Create,
            Ok(_) => Status::Restore { has_backup: false },
            Err(f) => Status::Failed(f.message),
        },
        Err(f) if f.status == 401 => return ctx.fail(f),
        Err(f) => Status::Failed(f.message),
    };
    set_status(status);
}

fn became_ready(ctx: Ctx) {
    set_status(Status::Ready);
    spawn_forever(async move {
        sync(ctx).await;
        audience::learn_friends(ctx);
        audience::learn_own(ctx).await;
        audience::share_audience(ctx);
        crate::notes::load(ctx).await;
        crate::stories::load(ctx).await;
        crate::stories::reopen_archive(ctx);
        crate::stickers::load(ctx).await;
        ctx.refresh().await;
        if let Screen::Chat(id) = *ctx.screen.peek() {
            ctx.load(id).await;
        }
        migrate::start(ctx);
    });
}

/// Lets the "please wait" state paint before Argon2 blocks the page for a moment.
async fn breathe() {
    gloo_timers::future::TimeoutFuture::new(60).await;
}

async fn finish_setup(ctx: Ctx, keyring: Keyring) -> Result<(), String> {
    install(keyring);
    save().await?;
    let lock = locked().await;
    let _guard = lock.lock().await;
    match bind(ctx).await {
        Ok(()) => {
            became_ready(ctx);
            Ok(())
        }
        Err(BindError::Obsolete) => Err("Ces clés ont été remplacées sur un autre appareil.".into()),
        Err(BindError::Failed(f)) => Err(f.message),
    }
}

/// First device: new keys protected by `passphrase`.
pub async fn create(ctx: Ctx, passphrase: String) -> Result<(), String> {
    breathe().await;
    let keyring = Keyring::create(ctx.my_id(), &passphrase, KdfParams::RECOMMENDED).map_err(crypto_error)?;
    finish_setup(ctx, keyring).await
}

/// Another device: the keys from the backup.
pub async fn restore(ctx: Ctx, passphrase: String) -> Result<(), String> {
    let backup: KeyBackup = api::get(&ctx.token(), "/api/keys/backup").await.map_err(|f| f.message)?;
    let wrapped: WrappedKey = serde_json::from_value(backup.wrapped).map_err(|_| "Sauvegarde des clés illisible.")?;
    breathe().await;
    let keyring = Keyring::restore(ctx.my_id(), &passphrase, wrapped, &backup.backup).map_err(|e| match e {
        Error::Decrypt => "Phrase de récupération incorrecte.".to_string(),
        other => crypto_error(other),
    })?;
    BACKUP_VERSION.with(|v| v.set(backup.version));
    finish_setup(ctx, keyring).await
}

/// Lost passphrase: new keys; what was encrypted before can no longer be read.
pub async fn start_over(ctx: Ctx, password: String, passphrase: String) -> Result<(), String> {
    breathe().await;
    let keyring = Keyring::create(ctx.my_id(), &passphrase, KdfParams::RECOMMENDED).map_err(crypto_error)?;
    let body = MasterKey { public_key: keyring.master_key(), replace: true, password };
    api::put_unit(&ctx.token(), "/api/keys/master", &body).await.map_err(|f| f.message)?;
    BACKUP_VERSION.with(|v| v.set(0));
    finish_setup(ctx, keyring).await
}

pub(super) fn own_fingerprint() -> Option<String> {
    need(|k| crypto::identity::fingerprint(&k.master_key())).ok()
}

pub(super) fn pinned_master_of(user: i64) -> Option<String> {
    need(|k| k.pinned_master(user).map(str::to_string)).ok().flatten()
}

/// Re-wraps the backup key with a new recovery passphrase and uploads the updated backup.
pub async fn change_passphrase(ctx: Ctx, passphrase: String) -> Result<(), String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    breathe().await;
    let lock = locked().await;
    let _guard = lock.lock().await;
    need(|k| k.change_passphrase(&passphrase, KdfParams::RECOMMENDED))?.map_err(crypto_error)?;
    save().await?;
    upload_backup(ctx).await
}

/// Approves a pending QR / 6-word device link from an already-ready device.
pub(super) async fn approve_link(ctx: Ctx, code_input: &str) -> Result<(), String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let hash = need(|k| k.link_code_hash(code_input))?
        .map_err(|_| "Code invalide : vérifiez les 6 mots.".to_string())?;
    let lock = locked().await;
    let _guard = lock.lock().await;
    let link: proto::e2ee::DeviceLink = api::get(&ctx.token(), &format!("/api/keys/link/{hash}"))
        .await
        .map_err(|f| {
            if f.status == 404 {
                "Ce code a expiré ou n'existe pas.".to_string()
            } else {
                f.message
            }
        })?;
    let answer = need(|k| k.approve_link(code_input, &link.request))?
        .map_err(|_| "Code incorrect ou demande invalide.".to_string())?;
    save().await?;
    let _ = upload_backup(ctx).await;
    let body = proto::e2ee::ApproveDeviceLink { answer };
    api::put_unit(&ctx.token(), &format!("/api/keys/link/{hash}"), &body)
        .await
        .map_err(|f| f.message)
}

/// Finishes linking this new device once the existing device uploaded its Olm answer.
pub(super) async fn complete_link(
    ctx: Ctx,
    pending: crypto::link::PendingLink,
    answer: &str,
) -> Result<(), String> {
    let hash = pending.code_hash().to_string();
    let mut keyring = Keyring::from_link(pending, answer).map_err(crypto_error)?;
    let _ = api::delete(&ctx.token(), &format!("/api/keys/link/{hash}")).await;
    if let Ok(remote) = api::get::<KeyBackup>(&ctx.token(), "/api/keys/backup").await {
        BACKUP_VERSION.with(|v| v.set(remote.version));
        let _ = keyring.merge_backup(&remote.backup);
    }
    finish_setup(ctx, keyring).await
}

/// Computes the 20-digit safety code between this user and `other` (plus `other`'s master key).
pub(super) async fn safety_code(ctx: Ctx, other: i64) -> Result<(String, String), String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let _ = devices_of(ctx, other).await?;
    let mut their_master = pinned_master_of(other);
    if their_master.is_none() {
        let keys: UserKeys = api::get(&ctx.token(), &format!("/api/users/{other}/keys"))
            .await
            .map_err(|f| f.message)?;
        if let Some(m) = keys.master_key {
            let _ = need(|k| k.accept_master(other, &m));
            let _ = save().await;
            their_master = Some(m);
        }
    }
    let their_master =
        their_master.ok_or_else(|| "Cet ami n'a pas encore activé le chiffrement.".to_string())?;
    let own_master = need(|k| k.master_key())?;
    let digits =
        crypto::identity::safety_code(ctx.my_id(), &own_master, other, &their_master).map_err(crypto_error)?;
    Ok((digits, their_master))
}

// ---- key backup ----

async fn upload_backup(ctx: Ctx) -> Result<(), String> {
    for _ in 0..3 {
        if !need(|k| k.backup_dirty())? {
            return Ok(());
        }
        let (wrapped, backup) = need(|k| (k.wrapped().clone(), k.sealed_backup()))?;
        let body = PutKeyBackup {
            wrapped: serde_json::to_value(&wrapped).map_err(|e| e.to_string())?,
            backup,
            expected_version: BACKUP_VERSION.with(Cell::get),
        };
        match api::put::<_, Versioned>(&ctx.token(), "/api/keys/backup", &body).await {
            Ok(saved) => {
                BACKUP_VERSION.with(|v| v.set(saved.version));
                need(|k| k.backup_saved())?;
                save().await?;
                return Ok(());
            }
            // Another device saved first: take what it added, then try again.
            Err(f) if f.status == 409 => {
                let remote: KeyBackup = api::get(&ctx.token(), "/api/keys/backup").await.map_err(|f| f.message)?;
                BACKUP_VERSION.with(|v| v.set(remote.version));
                need(|k| k.merge_backup(&remote.backup))?.map_err(crypto_error)?;
            }
            Err(f) => return Err(f.message),
        }
    }
    Err("Sauvegarde des clés impossible pour l'instant.".into())
}

// ---- peers ----

/// The verified devices of a user (cached until `Devices` says they changed).
async fn devices_of(ctx: Ctx, user: i64) -> Result<Vec<PeerDevice>, String> {
    if let Some(devices) = PEERS.with(|p| p.borrow().get(&user).cloned()) {
        return Ok(devices);
    }
    let keys: UserKeys = api::get(&ctx.token(), &format!("/api/users/{user}/keys")).await.map_err(|f| f.message)?;
    let signed: Vec<SignedDevice> = keys.devices.iter().filter_map(|d| convert(d).ok()).collect();
    match need(|k| k.verify_user(user, keys.master_key.as_deref(), &signed))? {
        Ok(devices) => {
            PEERS.with(|p| p.borrow_mut().insert(user, devices.clone()));
            if CHANGED.peek().contains(&user) {
                CHANGED.write().remove(&user);
            }
            Ok(devices)
        }
        Err(Error::Untrusted("master key changed")) => {
            CHANGED.write().insert(user);
            Err("La clé de chiffrement d'un membre a changé.".into())
        }
        Err(e) => Err(crypto_error(e)),
    }
}

/// `Devices`: someone's devices or master key changed.
pub fn forget_devices(user: i64) {
    PEERS.with(|p| p.borrow_mut().remove(&user));
}

/// The user trusts a friend's new master key (they set up a new phone, or started over).
pub async fn accept_change(ctx: Ctx, user: i64) {
    let Ok(keys) = api::get::<UserKeys>(&ctx.token(), &format!("/api/users/{user}/keys")).await else { return };
    if let Some(master) = keys.master_key {
        let _ = need(|k| k.accept_master(user, &master));
        let _ = save().await;
    }
    forget_devices(user);
    CHANGED.write().remove(&user);
}

// ---- to-device ----

/// Fetches and opens this device's to-device messages (new conversation keys).
pub async fn sync(ctx: Ctx) {
    if !ready() {
        return;
    }
    let lock = locked().await;
    let _guard = lock.lock().await;
    sync_locked(ctx).await;
}

async fn sync_locked(ctx: Ctx) {
    let token = ctx.token();
    let mut after = 0;
    // Keys are only accepted from members: a fresh list knows new conversations.
    let mut members: Option<HashMap<i64, Vec<i64>>> = None;
    let mut audience_keys = false;
    let mut call_signals: Vec<(i64, String)> = Vec::new();
    for _ in 0..20 {
        let path = if after > 0 { format!("/api/to-device?after={after}") } else { "/api/to-device".into() };
        let Ok(messages) = api::get::<Vec<ToDeviceMessage>>(&token, &path).await else { break };
        if messages.is_empty() {
            break;
        }
        if members.is_none() {
            let list = api::get::<Vec<Conversation>>(&token, "/api/conversations").await.unwrap_or_default();
            members = Some(list.into_iter().map(|c| (c.id, c.members.iter().map(|u| u.id).collect())).collect());
        }
        let map = members.as_ref().unwrap();
        for message in &messages {
            after = after.max(message.id);
            let Ok(envelope) = convert::<_, Envelope>(&message.envelope) else { continue };
            let Some(sender) = sender_device(ctx, message.sender_user, &message.sender_device).await else { continue };
            let is_member = |conversation: i64, user: i64| map.get(&conversation).is_some_and(|m| m.contains(&user));
            match need(|k| k.receive(&sender, &envelope, is_member)) {
                Ok(Ok(Received::AudienceKeys { .. })) => audience_keys = true,
                Ok(Ok(Received::CallSignal { sender_user, signal, .. })) => call_signals.push((sender_user, signal)),
                _ => {}
            }
        }
        let _ = save().await;
    }
    if !call_signals.is_empty() {
        calls::deliver(ctx, call_signals);
    }
    if audience_keys {
        audience::received(ctx);
    }
    let _ = upload_backup(ctx).await;
    if let Ok(count) = api::get::<KeyCount>(&token, "/api/keys/one-time").await {
        let _ = top_up(ctx, count).await;
    }
}

async fn sender_device(ctx: Ctx, user: i64, device: &str) -> Option<PeerDevice> {
    for attempt in 0..2 {
        if attempt == 1 {
            forget_devices(user);
        }
        if let Ok(devices) = devices_of(ctx, user).await {
            if let Some(found) = devices.into_iter().find(|d| d.device_id == device) {
                return Some(found);
            }
        }
    }
    None
}

// ---- sending ----

enum SendError {
    /// The conversation changed under us (new epoch, revoked token): reload and retry.
    Retry,
    Fail(String),
}

impl From<String> for SendError {
    fn from(message: String) -> Self {
        SendError::Fail(message)
    }
}

impl From<api::Failure> for SendError {
    fn from(f: api::Failure) -> Self {
        SendError::Fail(f.message)
    }
}

async fn conversation(ctx: Ctx, id: i64, reload: bool) -> Result<Conversation, SendError> {
    if !reload {
        if let Some(c) = ctx.conversations.peek().iter().find(|c| c.id == id) {
            return Ok(c.clone());
        }
    }
    let list: Vec<Conversation> = api::get(&ctx.token(), "/api/conversations").await?;
    list.into_iter().find(|c| c.id == id).ok_or_else(|| SendError::Fail("Conversation introuvable.".into()))
}

/// The epoch to send in: the current one if this device has its secret, else a new one.
async fn ensure_epoch(ctx: Ctx, c: &Conversation) -> Result<u32, SendError> {
    let have = |epoch| need(|k| k.secret(c.id, epoch).is_some()).unwrap_or(false);
    if !c.needs_rotation && c.epoch > 0 {
        if have(c.epoch) {
            return Ok(c.epoch);
        }
        sync_locked(ctx).await;
        if have(c.epoch) {
            return Ok(c.epoch);
        }
    }
    let secret = need(|k| k.next_secret(c.id, c.epoch))?;
    let body = SetDelivery { epoch: secret.epoch, delivery_hash: secret.delivery_hash() };
    match api::put_unit(&ctx.token(), &format!("/api/conversations/{}/delivery", c.id), &body).await {
        Ok(()) => {
            let epoch = secret.epoch;
            need(|k| k.adopt_secret(secret))?;
            save().await?;
            Ok(epoch)
        }
        Err(f) if f.status == 409 => Err(SendError::Retry),
        Err(f) => Err(f.into()),
    }
}

/// Gives the epoch's secret and this device's room key to every member device missing them.
async fn share_keys(ctx: Ctx, c: &Conversation, epoch: u32) -> Result<(), SendError> {
    let mut devices = vec![];
    for member in &c.members {
        // A member with a changed key gets nothing until the user accepts it.
        if let Ok(found) = devices_of(ctx, member.id).await {
            devices.extend(found);
        }
    }
    let to_claim = need(|k| k.devices_to_claim(c.id, epoch, &devices, now()))?;
    let claimed = claim(ctx, &to_claim).await?;
    let envelopes = need(|k| k.share(c.id, epoch, &devices, &claimed, now()))?.map_err(crypto_error)?;
    save().await?;
    if let Err(message) = post_envelopes(ctx, &envelopes).await {
        let _ = need(|k| k.drop_outbound(c.id));
        let _ = save().await;
        return Err(SendError::Fail(message));
    }
    Ok(())
}

/// One-time keys of these devices (to open Olm sessions), by device address.
async fn claim(ctx: Ctx, devices: &[PeerDevice]) -> Result<HashMap<String, SignedOneTimeKey>, String> {
    let mut claimed = HashMap::new();
    if devices.is_empty() {
        return Ok(claimed);
    }
    let body = Claim {
        devices: devices.iter().map(|d| DeviceRef { user_id: d.user_id, device_id: d.device_id.clone() }).collect(),
    };
    let keys: Vec<ClaimedKey> = api::post(&ctx.token(), "/api/keys/claim", &body).await.map_err(|f| f.message)?;
    for key in keys {
        if let Some(one) = key.key.as_ref().and_then(|k| convert(k).ok()) {
            claimed.insert(address(key.user_id, &key.device_id), one);
        }
    }
    Ok(claimed)
}

/// Posts to-device envelopes, in batches.
async fn post_envelopes(ctx: Ctx, envelopes: &[(PeerDevice, Envelope)]) -> Result<(), String> {
    for batch in envelopes.chunks(proto::e2ee::limits::TO_DEVICE_BATCH) {
        let mut messages = vec![];
        for (device, envelope) in batch {
            messages.push(OutgoingToDevice {
                user_id: device.user_id,
                device_id: device.device_id.clone(),
                envelope: convert(envelope)?,
            });
        }
        api::post_unit(&ctx.token(), "/api/to-device", &SendToDevice { messages }).await.map_err(|f| f.message)?;
    }
    Ok(())
}

/// Encrypts and posts one event. The post carries the delivery token, not the session.
async fn send(ctx: Ctx, conversation_id: i64, content: Content, refs: Vec<String>) -> Result<Decoded, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let lock = locked().await;
    let _guard = lock.lock().await;
    let body = EventBody { uid: crypto::random_id(), content };
    let counts = body.content.counts();
    let json = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    for attempt in 0..3 {
        let result: Result<PostedEvent, SendError> = async {
            let c = conversation(ctx, conversation_id, attempt > 0).await?;
            if c.locked {
                return Err(SendError::Fail("Vous ne pouvez pas écrire dans cette conversation.".into()));
            }
            let epoch = ensure_epoch(ctx, &c).await?;
            share_keys(ctx, &c, epoch).await?;
            let blob = need(|k| k.encrypt(c.id, epoch, &json))?.map_err(crypto_error)?;
            save().await?;
            let (token, delete_hash) = need(|k| {
                let token = k.secret(c.id, epoch).map(|s| s.delivery_token());
                (token, crypto::sha256_hex(&k.delete_secret(c.id, &body.uid)))
            })?;
            let token = token.ok_or_else(|| SendError::Fail(NOT_READY.into()))?;
            let event = NewEvent { blob: crypto::b64(&blob), delete_hash: Some(delete_hash), refs: refs.clone(), counts };
            match api::post_sealed(&format!("/api/conversations/{}/events", c.id), &token, &event).await {
                Ok(posted) => Ok(posted),
                // Membership changed (token revoked, epoch moved) or the 1:1 got locked.
                Err(f) if f.status == 403 || f.status == 409 => Err(SendError::Retry),
                Err(f) => Err(f.into()),
            }
        }
        .await;
        match result {
            Ok(posted) => {
                let decoded = Decoded {
                    id: posted.id,
                    conversation_id,
                    created_at: posted.created_at,
                    sender: ctx.my_id(),
                    body: Some(body),
                    deleted: false,
                };
                DECODED.with(|d| d.borrow_mut().insert(posted.id, decoded.clone()));
                return Ok(decoded);
            }
            Err(SendError::Retry) => continue,
            Err(SendError::Fail(message)) => return Err(message),
        }
    }
    Err("La conversation vient de changer : réessayez.".into())
}

/// Encrypts a batch of imported legacy events for `conversation_id` (even if 1:1 locked),
/// sharing the conversation's epoch and Megolm key with member devices first.
pub(super) async fn encrypt_import_batch(
    ctx: Ctx,
    conversation_id: i64,
    items: &[(i64, EventBody, Vec<String>)],
) -> Result<Vec<proto::e2ee::ImportedEvent>, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let lock = locked().await;
    let _guard = lock.lock().await;
    for attempt in 0..3 {
        let step: Result<u32, SendError> = async {
            let c = conversation(ctx, conversation_id, attempt > 0).await?;
            let epoch = ensure_epoch(ctx, &c).await?;
            share_keys(ctx, &c, epoch).await?;
            Ok(epoch)
        }
        .await;
        match step {
            Ok(epoch) => {
                let mut out = Vec::with_capacity(items.len());
                for (created_at, body, refs) in items {
                    let json = serde_json::to_vec(body).map_err(|e| e.to_string())?;
                    let blob = need(|k| k.encrypt(conversation_id, epoch, &json))?.map_err(crypto_error)?;
                    out.push(proto::e2ee::ImportedEvent {
                        created_at: *created_at,
                        blob: crypto::b64(&blob),
                        refs: refs.clone(),
                    });
                }
                save().await?;
                let _ = upload_backup(ctx).await;
                return Ok(out);
            }
            Err(SendError::Retry) => continue,
            Err(SendError::Fail(msg)) => return Err(msg),
        }
    }
    Err("La conversation vient de changer : réessayez.".into())
}

/// Shows one of this device's events at once (the socket echoes it later).
fn show_own(ctx: Ctx, decoded: &Decoded) {
    let conversation = decoded.conversation_id;
    let open = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let open = o.conversation == conversation;
        if open {
            o.events.insert(decoded.id);
        }
        open
    });
    if open {
        rebuild(ctx);
        js::scroll_bottom("messages");
    }
}

fn after_send(ctx: Ctx, decoded: Decoded) {
    show_own(ctx, &decoded);
    let conversation = decoded.conversation_id;
    spawn_forever(async move {
        if decoded.body.as_ref().is_some_and(|b| b.content.counts()) {
            let body = ReadEvents { up_to: decoded.id };
            let _ = api::post_unit(&ctx.token(), &format!("/api/conversations/{conversation}/events/read"), &body).await;
        }
        ctx.refresh().await;
    });
}

/// Mentioned members, from "@username" in the text.
fn mentions(ctx: Ctx, conversation: i64, body: &str) -> Vec<i64> {
    if !body.contains('@') {
        return vec![];
    }
    let me = ctx.my_id();
    let members: Vec<(String, i64)> = ctx
        .conversations
        .peek()
        .iter()
        .find(|c| c.id == conversation)
        .map(|c| c.members.iter().map(|u| (u.username.clone(), u.id)).collect())
        .unwrap_or_default();
    let mut ids: Vec<i64> = crate::chat::mention_runs(body, &members)
        .into_iter()
        .filter_map(|(_, user)| user)
        .filter(|&user| user != me)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Sends what the composer, camera, stickers, music or notes produced, encrypted.
pub async fn send_message(ctx: Ctx, conversation: i64, message: NewMessage) -> Result<(), String> {
    let mut body = Body { body: message.body.clone(), layers: message.layers.clone(), track: message.track.clone(), ..Default::default() };
    let mut refs = vec![];
    if let Some(media_id) = &message.media_id {
        let file = files::encrypted(ctx, media_id).await?;
        refs.push(file.id.clone());
        body.media = Some(file);
    }
    if let Some(sticker) = message.sticker_id {
        let sticker = ctx.stickers.peek().iter().find(|s| s.id == sticker).cloned().ok_or("Sticker introuvable.")?;
        let file = files::encrypted(ctx, &sticker.media.id).await?;
        refs.push(file.id.clone());
        body.media = Some(file);
        body.sticker = true;
    }
    for layer in body.layers.iter_mut() {
        if let LayerContent::Sticker { media_id } = &mut layer.content {
            let file = files::encrypted(ctx, media_id).await?;
            *media_id = file.media().id;
            refs.push(file.id.clone());
            body.files.push(file);
        }
    }
    body.files.dedup_by(|a, b| a.id == b.id);
    refs.sort_unstable();
    refs.dedup();
    if let Some(reply) = message.reply_to {
        body.reply = ctx.messages.peek().iter().find(|m| m.id == reply).map(content::quote);
    }
    if let Some(author) = message.note_user_id {
        let entry = ctx.notes.peek().iter().find(|n| n.user.id == author).cloned().ok_or("Cette note n'est plus disponible.")?;
        let note = entry.note;
        body.note = Some(NoteQuote {
            user_id: author,
            text: note.text,
            track: note.track.map(|t| if t.artist.is_empty() { t.title } else { format!("{} — {}", t.title, t.artist) }),
            sticker: note.sticker.is_some(),
            video: note.video.is_some(),
            reaction: message.note_reaction,
        });
    }
    if let Some(temp) = &message.temp_file_id {
        body.temp_file = Some(files::temp_file(temp).ok_or("Fichier introuvable : envoyez-le à nouveau.")?);
    }
    body.mentions = mentions(ctx, conversation, &body.body);
    let decoded = send(ctx, conversation, Content::Message(body), refs).await?;
    after_send(ctx, decoded);
    Ok(())
}

/// 0.8.2: the line a finished call leaves in the conversation (old apps show the text).
pub async fn send_call_log(ctx: Ctx, conversation: i64, log: proto::CallLog) -> Result<(), String> {
    let body = Body { body: call_log_text(&log), call: Some(log), ..Default::default() };
    let decoded = send(ctx, conversation, Content::Message(body), vec![]).await?;
    after_send(ctx, decoded);
    Ok(())
}

/// What a call's line says.
pub fn call_log_text(log: &proto::CallLog) -> String {
    let kind = if log.video { "Appel vidéo" } else { "Appel" };
    if log.duration_ms == 0 {
        return format!("📞 {kind} manqué");
    }
    let secs = log.duration_ms / 1000;
    let length = match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, s) => format!("{m} min {s:02} s"),
        (h, m, _) => format!("{h} h {m:02}"),
    };
    if log.group && log.people > 1 {
        format!("📞 {kind} de groupe · {length} · {} personnes", log.people)
    } else {
        format!("📞 {kind} · {length}")
    }
}

/// 0.8.2: shares a post in a conversation (old apps show the text).
pub async fn share_post(ctx: Ctx, conversation: i64, post_id: i64, author: &proto::User, note: String) -> Result<(), String> {
    let mut text = format!("📷 Publication de {}", author.display_name);
    if !note.trim().is_empty() {
        text = format!("{}\n{text}", note.trim());
    }
    let body = Body {
        body: text,
        post: Some(proto::SharedPost { post_id, author_id: author.id }),
        ..Default::default()
    };
    let decoded = send(ctx, conversation, Content::Message(body), vec![]).await?;
    after_send(ctx, decoded);
    Ok(())
}

/// 0.8.2: a poll in a group conversation (old apps show the question and answers).
pub async fn send_poll(ctx: Ctx, conversation: i64, poll: proto::Poll) -> Result<(), String> {
    let mut text = format!("📊 {}", poll.question);
    for option in &poll.options {
        text.push_str(&format!("\n• {option}"));
    }
    let body = Body { body: text, poll: Some(poll), ..Default::default() };
    let decoded = send(ctx, conversation, Content::Message(body), vec![]).await?;
    after_send(ctx, decoded);
    Ok(())
}

/// 0.8.2: the user's answer to a poll (an empty one takes it back).
pub fn vote(ctx: Ctx, conversation: i64, target: i64, choices: Vec<u32>) {
    spawn_forever(async move {
        match send(ctx, conversation, Content::Reaction { target, emoji: None, vote: Some(choices) }, vec![]).await {
            Ok(decoded) => show_own(ctx, &decoded),
            Err(e) => ctx.notify(e),
        }
    });
}

/// New text of one of the user's encrypted messages.
pub async fn edit(ctx: Ctx, conversation: i64, target: i64, text: String) -> Result<(), String> {
    let mentions = mentions(ctx, conversation, &text);
    let decoded = send(ctx, conversation, Content::Edit { target, body: text, mentions }, vec![]).await?;
    after_send(ctx, decoded);
    Ok(())
}

/// The user's reaction to an encrypted message (none takes it back).
pub fn react(ctx: Ctx, conversation: i64, target: i64, emoji: Option<String>) {
    spawn_forever(async move {
        match send(ctx, conversation, Content::Reaction { target, emoji, vote: None }, vec![]).await {
            Ok(decoded) => show_own(ctx, &decoded),
            Err(e) => ctx.notify(e),
        }
    });
}

/// Pins an encrypted message, or unpins with none.
pub fn pin(ctx: Ctx, conversation: i64, target: Option<i64>) {
    spawn_forever(async move {
        match send(ctx, conversation, Content::Pin { target, by: None, silent: false }, vec![]).await {
            Ok(decoded) => after_send(ctx, decoded),
            Err(e) => ctx.notify(e),
        }
    });
}

/// Whether the conversation's pin comes from an event (unpinning then is an event too).
pub fn event_pinned(conversation: i64) -> bool {
    PINS.with(|p| p.borrow().get(&conversation).is_some_and(|p| p.target.is_some()))
}

/// Deletes one of the user's encrypted messages, with its edits.
pub async fn delete(ctx: Ctx, conversation: i64, message: i64) -> Result<(), String> {
    let me = ctx.my_id();
    let target = event_id(message);
    let mut doomed: Vec<(i64, String)> = DECODED.with(|d| {
        d.borrow()
            .values()
            .filter(|e| e.conversation_id == conversation && e.sender == me && !e.deleted)
            .filter_map(|e| {
                let body = e.body.as_ref()?;
                let mine = e.id == target
                    || matches!(body.content, Content::Edit { target: t, .. } if t == message);
                mine.then(|| (e.id, body.uid.clone()))
            })
            .collect()
    });
    // The message itself last: its edits must not outlive it.
    doomed.sort_by_key(|(id, _)| *id == target);
    for (id, uid) in doomed {
        let secret = need(|k| k.delete_secret(conversation, &uid))?;
        api::delete_sealed(&format!("/api/conversations/{conversation}/events/{id}"), &secret)
            .await
            .map_err(|f| f.message)?;
        mark_deleted(id);
    }
    rebuild(ctx);
    ctx.refresh().await;
    Ok(())
}

fn mark_deleted(id: i64) {
    DECODED.with(|d| {
        if let Some(e) = d.borrow_mut().get_mut(&id) {
            e.deleted = true;
            // Keep only what is needed to show "Message supprimé".
            if let Some(body) = e.body.as_mut() {
                if let Content::Message(_) = body.content {
                    body.content = Content::Message(Body::default());
                }
            }
        }
    });
}

// ---- reading ----

fn decode_now(event: &Event) -> Result<Decoded, Error> {
    if event.deleted {
        let known = DECODED.with(|d| d.borrow().get(&event.id).cloned());
        return Ok(Decoded {
            deleted: true,
            ..known.unwrap_or(Decoded {
                id: event.id,
                conversation_id: event.conversation_id,
                created_at: event.created_at,
                sender: 0,
                body: None,
                deleted: true,
            })
        });
    }
    let blob = crypto::unb64(&event.blob)?;
    let read = KEYRING
        .with(|k| k.borrow_mut().as_mut().map(|k| k.decrypt(event.conversation_id, &blob)))
        .unwrap_or(Err(Error::MissingKey))?;
    let body: EventBody = serde_json::from_slice(&read.body).map_err(|_| Error::Format("event content"))?;
    if let Some(message) = body.content.body() {
        for file in message.media.iter().chain(message.files.iter()) {
            files::remember(file);
        }
    }
    Ok(Decoded {
        id: event.id,
        conversation_id: event.conversation_id,
        created_at: event.created_at,
        sender: read.sender_user,
        body: Some(body),
        deleted: false,
    })
}

/// Decrypts events (cached), fetching new keys once if some are missing.
async fn decode(ctx: Ctx, events: &[Event]) -> Vec<Decoded> {
    let mut out = vec![];
    let mut missing = vec![];
    for event in events {
        let cached = DECODED.with(|d| d.borrow().get(&event.id).cloned());
        match cached {
            Some(known) if known.deleted || !event.deleted => out.push(known),
            _ => match decode_now(event) {
                Ok(decoded) => {
                    DECODED.with(|d| d.borrow_mut().insert(event.id, decoded.clone()));
                    out.push(decoded);
                }
                Err(Error::MissingKey) => missing.push(event),
                // Tampered or not for us: unreadable for good.
                Err(_) => out.push(unreadable(event)),
            },
        }
    }
    if !missing.is_empty() && ready() {
        sync(ctx).await;
        for event in missing {
            match decode_now(event) {
                Ok(decoded) => {
                    DECODED.with(|d| d.borrow_mut().insert(event.id, decoded.clone()));
                    out.push(decoded);
                }
                // Not cached: tried again next time.
                Err(_) => out.push(unreadable(event)),
            }
        }
    } else {
        out.extend(missing.into_iter().map(unreadable));
    }
    out.sort_by_key(|e| e.id);
    out
}

fn unreadable(event: &Event) -> Decoded {
    Decoded {
        id: event.id,
        conversation_id: event.conversation_id,
        created_at: event.created_at,
        sender: 0,
        body: None,
        deleted: event.deleted,
    }
}

/// Rebuilds the open conversation's messages: old ones, then events, in time order.
fn rebuild(mut ctx: Ctx) {
    let (conversation, legacy, ids) = OPEN.with(|o| {
        let o = o.borrow();
        (o.conversation, o.legacy.clone(), o.events.clone())
    });
    if *ctx.screen.peek() != Screen::Chat(conversation) {
        return;
    }
    let members = ctx
        .conversations
        .peek()
        .iter()
        .find(|c| c.id == conversation)
        .map(|c| c.members.clone())
        .unwrap_or_default();
    let events: Vec<Decoded> = DECODED.with(|d| {
        let d = d.borrow();
        ids.iter().filter_map(|id| d.get(id).cloned()).collect()
    });
    let (messages, pin) = content::render(&events, &members);
    if let Some(pin) = pin {
        PINS.with(|p| {
            let mut p = p.borrow_mut();
            if p.get(&conversation).map_or(true, |old| old.at <= pin.at) {
                p.insert(conversation, pin);
            }
        });
    }
    let imported: HashSet<i64> = events
        .iter()
        .filter_map(|e| match &e.body {
            Some(EventBody { content: Content::Imported { legacy_id, .. }, .. }) if !e.deleted => Some(*legacy_id),
            _ => None,
        })
        .collect();
    let mut all: Vec<Message> = legacy.into_iter().filter(|m| !imported.contains(&m.id)).collect();
    all.extend(messages);
    all.sort_by_key(|m| (m.created_at, m.id));
    if let Some(c) = ctx.conversations.write().iter_mut().find(|c| c.id == conversation) {
        apply_pin(c, &all);
    }
    ctx.messages.set(all);
}

fn apply_pin(c: &mut Conversation, messages: &[Message]) {
    let Some(state) = PINS.with(|p| p.borrow().get(&c.id).cloned()) else { return };
    if state.at >= c.pinned.as_ref().map_or(0, |p| p.at) {
        c.pinned = content::pinned(&state, messages, &c.members);
    }
}

async fn fetch_events(ctx: Ctx, id: i64, before: Option<i64>) -> Result<Vec<Event>, api::Failure> {
    let path = match before {
        Some(before) => format!("/api/conversations/{id}/events?before={before}&limit={PAGE}"),
        None => format!("/api/conversations/{id}/events?limit={PAGE}"),
    };
    api::get(&ctx.token(), &path).await
}

/// Opens a conversation: its latest old messages and events.
pub async fn open(ctx: Ctx, id: i64) -> Result<(), api::Failure> {
    let legacy: Vec<Message> = api::get(&ctx.token(), &format!("/api/conversations/{id}/messages")).await?;
    let events = fetch_events(ctx, id, None).await?;
    let decoded = decode(ctx, &events).await;
    OPEN.with(|o| {
        *o.borrow_mut() = Open {
            conversation: id,
            legacy_done: legacy.len() < PAGE,
            legacy,
            events_done: events.len() < PAGE,
            events: decoded.iter().map(|e| e.id).collect(),
        }
    });
    rebuild(ctx);
    Ok(())
}

/// Refreshes the latest page in place (members, profiles or the pin changed).
pub async fn reload_latest(ctx: Ctx, id: i64) -> Result<(), api::Failure> {
    let legacy: Vec<Message> = api::get(&ctx.token(), &format!("/api/conversations/{id}/messages")).await?;
    let events = fetch_events(ctx, id, None).await?;
    let decoded = decode(ctx, &events).await;
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.conversation != id {
            return;
        }
        if legacy.len() < PAGE {
            o.legacy = legacy;
            o.legacy_done = true;
        } else {
            for message in legacy {
                match o.legacy.iter_mut().find(|m| m.id == message.id) {
                    Some(old) => *old = message,
                    None => o.legacy.push(message),
                }
            }
        }
        o.events.extend(decoded.iter().map(|e| e.id));
    });
    rebuild(ctx);
    Ok(())
}

/// The page before the oldest shown. Returns (something added, nothing older left).
pub async fn load_older(ctx: Ctx, id: i64) -> Result<(bool, bool), api::Failure> {
    let (legacy_first, event_first, legacy_done, events_done) = OPEN.with(|o| {
        let o = o.borrow();
        (o.legacy.iter().map(|m| m.id).min(), o.events.first().copied(), o.legacy_done, o.events_done)
    });
    let mut added = false;
    let mut older_legacy = vec![];
    let mut legacy_end = legacy_done;
    if !legacy_done {
        if let Some(first) = legacy_first {
            older_legacy = api::get(&ctx.token(), &format!("/api/conversations/{id}/messages?before={first}")).await?;
            legacy_end = older_legacy.len() < PAGE;
            added |= !older_legacy.is_empty();
        } else {
            legacy_end = true;
        }
    }
    let mut older_events = vec![];
    let mut events_end = events_done;
    if !events_done {
        if let Some(first) = event_first {
            let page = fetch_events(ctx, id, Some(first)).await?;
            events_end = page.len() < PAGE;
            older_events = decode(ctx, &page).await;
            added |= !older_events.is_empty();
        } else {
            events_end = true;
        }
    }
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.conversation != id {
            return;
        }
        o.legacy.splice(0..0, older_legacy);
        o.events.extend(older_events.iter().map(|e| e.id));
        o.legacy_done = legacy_end;
        o.events_done = events_end;
    });
    rebuild(ctx);
    Ok((added, legacy_end && events_end))
}

/// A plaintext message arrived or changed (older apps, system lines).
pub fn legacy_message(ctx: Ctx, message: Message) {
    let changed = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.conversation != message.conversation_id {
            return false;
        }
        match o.legacy.iter_mut().find(|m| m.id == message.id) {
            Some(old) => *old = message,
            None => o.legacy.push(message),
        }
        true
    });
    if changed {
        rebuild(ctx);
    }
}

/// `Event`: a new event in one of the user's conversations.
pub async fn on_event(mut ctx: Ctx, event: Event) {
    let conversation = event.conversation_id;
    let decoded = decode(ctx, std::slice::from_ref(&event)).await.remove(0);
    let open = *ctx.screen.peek() == Screen::Chat(conversation);
    if open {
        let fresh = OPEN.with(|o| {
            let mut o = o.borrow_mut();
            o.conversation == conversation && o.events.insert(decoded.id)
        });
        if fresh {
            rebuild(ctx);
            js::scroll_bottom("messages");
        }
    }
    let me = ctx.my_id();
    if decoded.sender != me && decoded.body.as_ref().is_some_and(|b| b.content.counts()) {
        let members = ctx
            .conversations
            .peek()
            .iter()
            .find(|c| c.id == conversation)
            .map(|c| c.members.clone())
            .unwrap_or_default();
        if let Some(message) = content::render(std::slice::from_ref(&decoded), &members).0.into_iter().next() {
            if ctx.desktop {
                crate::chat::announce(ctx, &message);
            }
            if !(open && js::is_active()) {
                js::message_sound();
            }
        }
        ctx.typing.write().retain(|t| t.0 != decoded.sender);
    }
    if open && js::is_active() {
        ctx.read(conversation).await;
    } else {
        ctx.refresh().await;
    }
}

/// `EventDeleted`.
pub async fn on_deleted(ctx: Ctx, conversation: i64, id: i64) {
    mark_deleted(id);
    let open = OPEN.with(|o| o.borrow().conversation == conversation);
    if open {
        rebuild(ctx);
    }
    ctx.refresh().await;
}

/// Marks the open conversation's events read up to the newest one.
pub async fn mark_read(ctx: Ctx, conversation: i64) {
    let newest = OPEN.with(|o| {
        let o = o.borrow();
        (o.conversation == conversation).then(|| o.events.last().copied()).flatten()
    });
    let Some(up_to) = newest else { return };
    let mine = ctx.conversations.peek().iter().find(|c| c.id == conversation).and_then(|c| {
        c.event_reads.iter().find(|r| r.user_id == ctx.my_id()).map(|r| r.message_id)
    });
    if mine.is_some_and(|m| m >= up_to) {
        return;
    }
    let _ = api::post_unit(&ctx.token(), &format!("/api/conversations/{conversation}/events/read"), &ReadEvents { up_to }).await;
}

/// Read marks on events as message read marks (events come after every old message).
pub fn event_read_mark(mark: &ReadMark) -> ReadMark {
    ReadMark { user_id: mark.user_id, message_id: content::message_id(mark.message_id) }
}

/// Folds the events into the conversation list: unread counts, read marks, the preview.
pub async fn decorate(ctx: Ctx, list: &mut [Conversation]) {
    let last: Vec<Event> = list.iter().filter_map(|c| c.last_event.clone()).collect();
    let decoded = if ready() && !last.is_empty() { decode(ctx, &last).await } else { vec![] };
    let messages = ctx.messages.peek().clone();
    for c in list.iter_mut() {
        c.unread += c.event_unread;
        for mark in c.event_reads.iter().filter(|r| r.message_id > 0) {
            let mark = event_read_mark(mark);
            c.reads.retain(|r| r.user_id != mark.user_id);
            c.reads.push(mark);
        }
        let event = c.last_event.as_ref().and_then(|e| decoded.iter().find(|d| d.id == e.id));
        if let Some(event) = event {
            let preview = content::render(std::slice::from_ref(event), &c.members).0.into_iter().next();
            if let Some(message) = preview.filter(|m| m.system.is_none()) {
                if c.last_message.as_ref().map_or(true, |old| old.created_at <= message.created_at) {
                    c.last_message = Some(message);
                }
            }
        }
        apply_pin(c, &messages);
    }
}
