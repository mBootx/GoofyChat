//! E2EE step 4 (docs/plan-e2ee.md): what a user shows all their friends — the private
//! profile, notes, stories, and the entries friends write on their guestbook — sealed
//! with the user's audience key (`crypto::audience`).
//!
//! The server keeps each user's epoch (`/api/keys/audience`): a new key is made when there
//! is none, or when a friendship ended since (the old friend never gets it). Every key goes
//! to the friends' devices and the user's other devices as an Olm to-device message
//! ([`share_audience`]). Opened profiles are cached by user: [`dress`] puts a friend's
//! fonts, colours and frame on their name and avatar wherever they show.

use super::{
    claim, content::FileRef, crypto_error, devices_of, files, locked, need, post_envelopes, ready, save, sync,
    sync_locked, upload_backup, NOT_READY,
};
use crate::{api, Ctx};
use crypto::{audience::Purpose, Error};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::{
    e2ee::{AudienceState, Sealed, SetAudience},
    GuestbookEntry, Layer, LayerContent, Media, Note, NoteEntry, ProfileAnthem, ProfileCustom, Story, Track, User,
    UserProfile,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

/// Bumped when a profile opens or changes: names and avatars dress again.
static TICK: GlobalSignal<u32> = Signal::global(|| 0);

thread_local! {
    /// Profiles by user: the sealed blob and what it holds (none: no key for it yet).
    static PROFILES: RefCell<HashMap<i64, (String, Option<SealedProfile>)>> = RefCell::new(HashMap::new());
    /// When keys were last fetched because something could not be opened.
    static ASKED: Cell<f64> = const { Cell::new(0.0) };
}

/// Signed out.
pub(super) fn reset() {
    PROFILES.with(|p| p.borrow_mut().clear());
    ASKED.with(|a| a.set(0.0));
}

fn bump() {
    *TICK.write() += 1;
}

/// Changes whenever a private profile opens or changes (subscribes the caller).
pub fn profiles_changed() -> u32 {
    *TICK.read()
}

// ---- what is sealed ----

/// The private part of a profile. Its media are encrypted files (`e:` ids) whose keys
/// are in `files`.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
pub struct SealedProfile {
    pub bio: String,
    pub banner: Option<String>,
    pub name_font: String,
    pub name_color: String,
    pub name_font_media: Option<String>,
    pub profile_font: String,
    pub profile_font_media: Option<String>,
    pub custom: ProfileCustom,
    pub files: Vec<FileRef>,
    /// 0.8.4: grows with every save (ms since 1970, and always above the version the
    /// editor started from). A device keeps the newest one it has seen, so a slow or
    /// out-of-order fetch can no longer bring an older profile back. 0 before 0.8.4.
    pub rev: u64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct SealedNote {
    pub text: String,
    pub track: Option<Track>,
    pub sticker: Option<FileRef>,
    pub video: Option<FileRef>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct SealedEntry {
    pub body: String,
    pub sticker: Option<FileRef>,
}

/// A story's file, poster, size, layers and song.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct SealedStory {
    pub media: Option<FileRef>,
    pub poster: Option<FileRef>,
    pub video: bool,
    pub width: i64,
    pub height: i64,
    pub duration_ms: i64,
    pub layers: Vec<Layer>,
    pub track: Option<Track>,
    /// Keys of the sticker layers' files.
    pub files: Vec<FileRef>,
}

fn failure(ctx: Ctx, f: api::Failure) -> String {
    if f.status == 401 {
        ctx.fail(f.clone());
    }
    f.message
}

/// Blob ids of these files, once each.
pub(super) fn refs<'a>(files: impl IntoIterator<Item = &'a FileRef>) -> Vec<String> {
    let mut ids: Vec<String> = files.into_iter().map(|f| f.id.clone()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

// ---- opening ----

fn open_now<T: DeserializeOwned>(owner: i64, purpose: Purpose, blob: &str) -> Result<T, Error> {
    let bytes = crypto::unb64(blob)?;
    let plain = need(|k| k.open_audience(owner, purpose, &bytes)).unwrap_or(Err(Error::MissingKey))?;
    serde_json::from_slice(&plain).map_err(|_| Error::Format("sealed content"))
}

/// Something could not be opened: fetch new keys (at most every 30 s).
fn want_keys(ctx: Ctx) {
    let now = js_sys::Date::now();
    if !ready() || now - ASKED.with(Cell::get) < 30_000.0 {
        return;
    }
    ASKED.with(|a| a.set(now));
    spawn_forever(async move { sync(ctx).await });
}

fn open<T: DeserializeOwned>(ctx: Ctx, owner: i64, purpose: Purpose, blob: &str) -> Option<T> {
    match open_now(owner, purpose, blob) {
        Ok(value) => Some(value),
        Err(Error::MissingKey) => {
            want_keys(ctx);
            None
        }
        // Tampered or not for us.
        Err(_) => None,
    }
}

/// New audience keys arrived: opens again what could not be opened.
pub(super) fn received(ctx: Ctx) {
    PROFILES.with(|p| p.borrow_mut().retain(|_, (_, opened)| opened.is_some()));
    learn_friends(ctx);
    crate::stories::reopen_archive(ctx);
    crate::posts::reopen(ctx);
    spawn_forever(async move {
        learn_own(ctx).await;
        crate::notes::load(ctx).await;
        crate::stories::load(ctx).await;
    });
}

// ---- the user's key ----

/// The epoch to seal with: the server's current one if this device has its key, else a
/// new key registered with the server. Called with the lock held.
async fn ensure_epoch(ctx: Ctx) -> Result<u32, String> {
    let token = ctx.token();
    let have = |epoch| need(|k| k.own_audience(epoch).is_some()).unwrap_or(false);
    for _ in 0..3 {
        let state: AudienceState = api::get(&token, "/api/keys/audience").await.map_err(|f| failure(ctx, f))?;
        if state.epoch > 0 && !state.needs_rotation {
            if !have(state.epoch) {
                sync_locked(ctx).await;
            }
            if have(state.epoch) {
                return Ok(state.epoch);
            }
        }
        let key = need(|k| k.next_audience(state.epoch))?;
        let epoch = key.epoch;
        match api::put_unit(&token, "/api/keys/audience", &SetAudience { epoch }).await {
            Ok(()) => {
                need(|k| k.adopt_audience(key))?;
                save().await?;
                let _ = upload_backup(ctx).await;
                return Ok(epoch);
            }
            // Another device of the user made one first: it shares it with this one.
            Err(f) if f.status == 409 => sync_locked(ctx).await,
            Err(f) => return Err(failure(ctx, f)),
        }
    }
    Err("La clé de partage n'est pas prête : réessayez.".into())
}

/// Sends the user's keys to the friends' devices and the user's other devices missing
/// the newest one. Called with the lock held.
async fn share_locked(ctx: Ctx) -> Result<(), String> {
    if need(|k| k.newest_audience())? == 0 {
        return Ok(());
    }
    let me = ctx.my_id();
    let own_device = need(|k| k.device_id().to_string())?;
    let mut users: Vec<i64> = ctx.friends.peek().iter().map(|f| f.user.id).collect();
    users.push(me);
    let mut devices = vec![];
    for user in users {
        // A friend with a changed key gets nothing until the user accepts it.
        if let Ok(found) = devices_of(ctx, user).await {
            devices.extend(found.into_iter().filter(|d| !(d.user_id == me && d.device_id == own_device)));
        }
    }
    let to_claim = need(|k| k.audience_devices_to_claim(&devices))?;
    let claimed = claim(ctx, &to_claim).await?;
    let envelopes = need(|k| k.share_audience(&devices, &claimed))?.map_err(crypto_error)?;
    save().await?;
    if envelopes.is_empty() {
        return Ok(());
    }
    if let Err(message) = post_envelopes(ctx, &envelopes).await {
        let sent: Vec<_> = envelopes.iter().map(|(d, _)| d.clone()).collect();
        let _ = need(|k| k.forget_audience_shares(&sent));
        let _ = save().await;
        return Err(message);
    }
    Ok(())
}

/// Makes the user's first key if needed (friends need it to write on the guestbook) and
/// gives the keys to whoever lacks them. On start, and when friends or devices change.
pub fn share_audience(ctx: Ctx) {
    if !ready() {
        return;
    }
    spawn_forever(async move {
        let lock = locked().await;
        let _guard = lock.lock().await;
        if ensure_epoch(ctx).await.is_ok() {
            let _ = share_locked(ctx).await;
        }
    });
}

pub(super) async fn seal<T: Serialize>(ctx: Ctx, purpose: Purpose, value: &T) -> Result<String, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let json = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    let lock = locked().await;
    let _guard = lock.lock().await;
    let epoch = ensure_epoch(ctx).await?;
    // A friend whose device cannot get the key now reads it once it does.
    let _ = share_locked(ctx).await;
    let blob = need(|k| k.seal_audience(epoch, purpose, &json))?.map_err(crypto_error)?;
    Ok(crypto::b64(&blob))
}

// ---- profiles ----

/// A profile's fonts, colours, frame and mood on the user summary.
fn apply(user: &mut User, p: &SealedProfile) {
    let c = &p.custom;
    user.name_font = p.name_font.clone();
    user.name_color = p.name_color.clone();
    user.name_font_media = p.name_font_media.clone();
    user.profile_font = p.profile_font.clone();
    user.profile_font_media = p.profile_font_media.clone();
    user.name_effect = c.name_effect.clone();
    user.name_color_2 = c.name_color_2.clone();
    user.avatar_frame = c.avatar_frame.clone();
    user.avatar_frame_color = c.avatar_frame_color.clone();
    user.avatar_frame_custom = c.custom_frame.clone().filter(|_| c.avatar_frame == "custom");
    user.avatar_shape = if c.avatar_shape.is_empty() { "circle".into() } else { c.avatar_shape.clone() };
    user.status_emoji = c.status_emoji.clone();
}

/// The user with what their private profile shows (for friends and oneself). Subscribes
/// the caller to profile changes.
pub fn dress(user: &User) -> User {
    let _ = TICK.read();
    let mut dressed = user.clone();
    PROFILES.with(|p| {
        if let Some((_, Some(profile))) = p.borrow().get(&user.id) {
            apply(&mut dressed, profile);
        }
    });
    dressed
}

/// A friend's profile passes the checks the server made on plaintext profiles: its
/// colours and ids end up in styles and URLs.
fn checked(mut p: SealedProfile) -> Option<SealedProfile> {
    let safe_id = |id: &str| id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':' || b == b'_');
    let ids_ok = [&p.banner, &p.name_font_media, &p.profile_font_media].into_iter().flatten().all(|id| safe_id(id))
        && p.custom.stickers.iter().all(|s| safe_id(&s.media_id))
        && match &p.custom.anthem {
            Some(ProfileAnthem::Audio { media_id, .. }) => safe_id(media_id),
            _ => true,
        };
    let ok = ids_ok
        && p.custom.validate().is_ok()
        && proto::valid_name_font(&p.name_font)
        && proto::valid_font(&p.profile_font)
        && proto::valid_name_color(&p.name_color)
        && p.bio.chars().count() <= proto::limits::BIO_CHARS;
    ok.then_some(p)
}

/// Opens `blob` as `owner`'s profile; true when what shows changed.
///
/// 0.8.4: a profile already open is kept when the new blob is older (lower `rev`: a fetch
/// that started before a save and answered after it) or cannot be opened yet (keys still
/// on their way). Both used to replace it, so the card fell back to an old or empty look
/// while the editor showed the new one.
fn learn(ctx: Ctx, owner: i64, blob: Option<&str>) -> bool {
    let Some(blob) = blob else {
        return PROFILES.with(|p| p.borrow_mut().remove(&owner)).is_some_and(|(_, opened)| opened.is_some());
    };
    let known = PROFILES.with(|p| p.borrow().get(&owner).is_some_and(|(b, opened)| b == blob && opened.is_some()));
    if known {
        return false;
    }
    let opened: Option<SealedProfile> = open(ctx, owner, Purpose::Profile, blob).and_then(checked);
    let held = PROFILES.with(|p| p.borrow().get(&owner).and_then(|(_, o)| o.as_ref().map(|o| o.rev)));
    if let Some(held) = held {
        match &opened {
            None => return false,
            Some(new) if new.rev < held => return false,
            Some(_) => {}
        }
    }
    if let Some(profile) = &opened {
        for file in &profile.files {
            files::remember(file);
        }
    }
    let changed = opened.is_some();
    PROFILES.with(|p| p.borrow_mut().insert(owner, (blob.to_string(), opened)));
    changed
}

/// The editor's starting point: the server's own sealed profile itself, not the cache
/// (which may hold another version). Ok(None): there is none yet. Err: this device cannot
/// open it yet, and editing would overwrite it with an empty profile.
pub fn open_own(ctx: Ctx, blob: Option<&str>) -> Result<Option<SealedProfile>, String> {
    let Some(blob) = blob else { return Ok(None) };
    let profile: SealedProfile = open(ctx, ctx.my_id(), Purpose::Profile, blob).ok_or_else(|| {
        "Votre profil chiffré n'est pas encore lisible sur cet appareil (ses clés arrivent). Réessayez dans un instant."
            .to_string()
    })?;
    for file in &profile.files {
        files::remember(file);
    }
    Ok(Some(profile))
}

/// The version of `owner`'s profile this device has open, if it has one open.
pub fn profile_rev(owner: i64) -> Option<u64> {
    PROFILES.with(|p| p.borrow().get(&owner).and_then(|(_, o)| o.as_ref().map(|o| o.rev)))
}

/// A profile screen loaded: its private part replaces the empty public fields.
pub fn dress_profile(ctx: Ctx, profile: &mut UserProfile) {
    if learn(ctx, profile.user.id, profile.sealed.as_deref()) {
        bump();
    }
    PROFILES.with(|p| {
        if let Some((_, Some(sealed))) = p.borrow().get(&profile.user.id) {
            profile.bio = sealed.bio.clone();
            profile.banner = sealed.banner.clone();
            profile.custom = sealed.custom.clone();
            apply(&mut profile.user, sealed);
        }
    });
}

/// The friends list loaded: opens their profiles, forgets those of former friends.
pub fn learn_friends(ctx: Ctx) {
    let me = ctx.my_id();
    let friends: Vec<(i64, Option<String>)> =
        ctx.friends.peek().iter().map(|f| (f.user.id, f.sealed_profile.clone())).collect();
    let before = PROFILES.with(|p| p.borrow().len());
    PROFILES.with(|p| p.borrow_mut().retain(|id, _| *id == me || friends.iter().any(|(f, _)| f == id)));
    let mut changed = PROFILES.with(|p| p.borrow().len()) != before;
    for (id, blob) in &friends {
        changed |= learn(ctx, *id, blob.as_deref());
    }
    if changed {
        bump();
    }
}

/// Opens the user's own profile (on start, and when it changed on another device).
pub async fn learn_own(ctx: Ctx) {
    let me = ctx.my_id();
    if let Ok(profile) = api::get::<UserProfile>(&ctx.token(), &format!("/api/users/{me}")).await {
        if learn(ctx, me, profile.sealed.as_deref()) {
            bump();
        }
    }
}

/// Swaps a media id for its encrypted file (copying older plaintext media).
async fn encrypt_id(ctx: Ctx, id: &mut String, files: &mut Vec<FileRef>) -> Result<(), String> {
    let file = files::encrypted(ctx, id).await?;
    *id = file.media().id;
    files.push(file);
    Ok(())
}

/// Saves the private profile. Media still on the old plaintext storage are copied
/// encrypted first; the server then deletes the plaintext ones. `profile.rev` is the
/// version the editor started from; the saved one is newer than it and than now.
pub async fn save_profile(ctx: Ctx, mut profile: SealedProfile) -> Result<(), String> {
    let now = js_sys::Date::now().max(0.0) as u64;
    let held = profile_rev(ctx.my_id()).unwrap_or(0);
    profile.rev = now.max(profile.rev.max(held) + 1);
    let mut found = vec![];
    for id in [&mut profile.banner, &mut profile.name_font_media, &mut profile.profile_font_media]
        .into_iter()
        .flatten()
    {
        encrypt_id(ctx, id, &mut found).await?;
    }
    if let Some(ProfileAnthem::Audio { media_id, .. }) = profile.custom.anthem.as_mut() {
        encrypt_id(ctx, media_id, &mut found).await?;
    }
    for sticker in profile.custom.stickers.iter_mut() {
        encrypt_id(ctx, &mut sticker.media_id, &mut found).await?;
    }
    found.dedup_by(|a, b| a.id == b.id);
    profile.files = found;
    let blob = seal(ctx, Purpose::Profile, &profile).await?;
    let body = Sealed { blob: blob.clone(), refs: refs(&profile.files), guestbook_open: profile.custom.guestbook_enabled };
    api::put_unit(&ctx.token(), "/api/me/sealed", &body).await.map_err(|f| failure(ctx, f))?;
    PROFILES.with(|p| p.borrow_mut().insert(ctx.my_id(), (blob, Some(profile))));
    bump();
    Ok(())
}

// ---- notes ----

fn fill_note(note: &mut Note, sealed: SealedNote) {
    for file in sealed.sticker.iter().chain(sealed.video.iter()) {
        files::remember(file);
    }
    note.text = sealed.text;
    note.track = sealed.track;
    note.sticker = sealed.sticker.map(|f| f.media());
    note.video = sealed.video.map(|f| f.media());
}

/// Opens a sealed note in place (a lock when its key has not arrived yet).
pub fn open_note(ctx: Ctx, entry: &mut NoteEntry) {
    let Some(blob) = entry.note.sealed.clone() else { return };
    match open::<SealedNote>(ctx, entry.user.id, Purpose::Note, &blob) {
        Some(sealed) => fill_note(&mut entry.note, sealed),
        None => entry.note.text = "🔒".into(),
    }
}

/// Posts the user's note, sealed. `sticker` and `video` are media ids.
pub async fn post_note(
    ctx: Ctx,
    text: String,
    track: Option<Track>,
    sticker: Option<Media>,
    video: Option<String>,
) -> Result<NoteEntry, String> {
    let sticker = match sticker {
        Some(media) => Some(files::encrypted(ctx, &media.id).await?),
        None => None,
    };
    let video = match video {
        Some(id) => Some(files::encrypted(ctx, &id).await?),
        None => None,
    };
    let note = SealedNote { text, track, sticker, video };
    let refs = refs(note.sticker.iter().chain(note.video.iter()));
    let blob = seal(ctx, Purpose::Note, &note).await?;
    let body = Sealed { blob, refs, guestbook_open: false };
    let mut entry: NoteEntry = api::put(&ctx.token(), "/api/notes/sealed", &body).await.map_err(|f| failure(ctx, f))?;
    fill_note(&mut entry.note, note);
    Ok(entry)
}

// ---- stories ----

fn fill_story(story: &mut Story, sealed: SealedStory) {
    for file in sealed.media.iter().chain(sealed.poster.iter()).chain(sealed.files.iter()) {
        files::remember(file);
    }
    story.media = sealed.media.map(|f| f.media());
    story.poster = sealed.poster.map(|f| f.media());
    story.has_poster = story.poster.is_some();
    story.is_video = sealed.video;
    story.width = sealed.width;
    story.height = sealed.height;
    story.duration_ms = if sealed.video { sealed.duration_ms } else { proto::limits::STORY_PHOTO_MS };
    // Layer colours and fonts end up in styles: checked as the server did.
    story.layers = if proto::valid_layers(&sealed.layers) { sealed.layers } else { vec![] };
    story.track = sealed.track;
}

/// Opens a sealed story in place; it stays without media while its key is missing.
pub fn open_story(ctx: Ctx, story: &mut Story) {
    let Some(blob) = story.sealed.clone() else { return };
    if story.media.is_some() {
        return;
    }
    if let Some(sealed) = open::<SealedStory>(ctx, story.user_id, Purpose::Story, &blob) {
        fill_story(story, sealed);
    }
}

/// Publishes a story, sealed. Sticker layers get encrypted copies of their images.
pub async fn post_story(ctx: Ctx, mut story: SealedStory) -> Result<Story, String> {
    for layer in story.layers.iter_mut() {
        if let LayerContent::Sticker { media_id } = &mut layer.content {
            encrypt_id(ctx, media_id, &mut story.files).await?;
        }
    }
    let refs = refs(story.media.iter().chain(story.poster.iter()).chain(story.files.iter()));
    let blob = seal(ctx, Purpose::Story, &story).await?;
    let body = Sealed { blob, refs, guestbook_open: false };
    let mut posted: Story = api::post(&ctx.token(), "/api/stories/sealed", &body).await.map_err(|f| failure(ctx, f))?;
    fill_story(&mut posted, story);
    Ok(posted)
}

// ---- posts (0.8.1, docs/contract-0.8.1.md) ----

/// One photo or video of a post, as sealed.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct SealedItem {
    media: Option<FileRef>,
    poster: Option<FileRef>,
    video: bool,
    width: i64,
    height: i64,
    duration_ms: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SealedPost {
    caption: String,
    items: Vec<SealedItem>,
}

/// A photo or video of a post: `e:` media ids whose keys this device knows.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct PostItem {
    pub media: String,
    pub poster: Option<String>,
    pub video: bool,
    pub width: i64,
    pub height: i64,
    pub duration_ms: i64,
}

/// What an opened post shows.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PostView {
    pub caption: String,
    pub items: Vec<PostItem>,
}

fn view_of(sealed: SealedPost) -> PostView {
    let mut items = Vec::new();
    for item in sealed.items.into_iter().take(proto::limits::POST_ITEMS) {
        let Some(media) = item.media else { continue };
        files::remember(&media);
        if let Some(poster) = &item.poster {
            files::remember(poster);
        }
        items.push(PostItem {
            media: media.media().id,
            poster: item.poster.map(|p| p.media().id),
            video: item.video,
            width: item.width.max(0),
            height: item.height.max(0),
            duration_ms: item.duration_ms.max(0),
        });
    }
    let caption: String = sealed.caption.chars().take(proto::limits::POST_CAPTION_CHARS).collect();
    PostView { caption, items }
}

/// Opens a post (none while its author's key has not arrived).
pub fn open_post(ctx: Ctx, post: &proto::Post) -> Option<PostView> {
    open::<SealedPost>(ctx, post.author.id, Purpose::Post, &post.sealed).map(view_of)
}

/// Publishes a post. `items`: files uploaded with `GoofyCrypto.upload` (`e:` ids).
pub async fn publish_post(ctx: Ctx, caption: String, items: Vec<PostItem>) -> Result<(proto::Post, PostView), String> {
    let (body, sealed) = seal_post(ctx, caption, items).await?;
    let post: proto::Post = api::post(&ctx.token(), "/api/posts", &body).await.map_err(|f| failure(ctx, f))?;
    Ok((post, view_of(sealed)))
}

/// 0.8.2: replaces the caption of one of the user's posts; the files stay (re-sealed with
/// the newest key, their own keys unchanged).
pub async fn edit_post(ctx: Ctx, post_id: i64, caption: String, items: Vec<PostItem>) -> Result<(proto::Post, PostView), String> {
    let (body, sealed) = seal_post(ctx, caption, items).await?;
    let post: proto::Post =
        api::put(&ctx.token(), &format!("/api/posts/{post_id}"), &body).await.map_err(|f| failure(ctx, f))?;
    Ok((post, view_of(sealed)))
}

async fn seal_post(ctx: Ctx, caption: String, items: Vec<PostItem>) -> Result<(Sealed, SealedPost), String> {
    let mut sealed = SealedPost { caption, items: Vec::with_capacity(items.len()) };
    for item in items {
        let media = Some(files::encrypted(ctx, &item.media).await?);
        let poster = match &item.poster {
            Some(id) => Some(files::encrypted(ctx, id).await?),
            None => None,
        };
        sealed.items.push(SealedItem {
            media,
            poster,
            video: item.video,
            width: item.width,
            height: item.height,
            duration_ms: item.duration_ms,
        });
    }
    let refs = refs(sealed.items.iter().flat_map(|i| i.media.iter().chain(i.poster.iter())));
    let blob = seal(ctx, Purpose::Post, &sealed).await?;
    Ok((Sealed { blob, refs, guestbook_open: false }, sealed))
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SealedComment {
    body: String,
}

/// Opens a comment on `owner`'s post (none while the key is missing).
pub fn open_comment(ctx: Ctx, owner: i64, comment: &proto::PostComment) -> Option<String> {
    open::<SealedComment>(ctx, owner, Purpose::PostComment, &comment.sealed)
        .map(|c| c.body.chars().take(proto::limits::POST_COMMENT_CHARS).collect())
}

/// Comments on `owner`'s post, sealed with their newest key this device has. 0.8.2: may
/// answer a comment and mention people (both plaintext, for notifications).
pub async fn post_comment(
    ctx: Ctx,
    post_id: i64,
    owner: i64,
    body: String,
    reply_to: Option<i64>,
    mentions: Vec<i64>,
) -> Result<proto::PostComment, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let comment = SealedComment { body };
    let blob = if owner == ctx.my_id() {
        seal(ctx, Purpose::PostComment, &comment).await?
    } else {
        let json = serde_json::to_vec(&comment).map_err(|e| e.to_string())?;
        let mut sealed = need(|k| k.seal_for_audience(owner, Purpose::PostComment, &json))?;
        if sealed == Err(Error::MissingKey) {
            sync(ctx).await;
            sealed = need(|k| k.seal_for_audience(owner, Purpose::PostComment, &json))?;
        }
        let bytes = sealed.map_err(|e| match e {
            Error::MissingKey => "Impossible de commenter pour l'instant : réessayez quand son auteur aura ouvert l'app.".to_string(),
            other => crypto_error(other),
        })?;
        crypto::b64(&bytes)
    };
    let body = proto::NewPostComment { blob, reply_to, mentions };
    api::post(&ctx.token(), &format!("/api/posts/{post_id}/comments"), &body).await.map_err(|f| failure(ctx, f))
}

// ---- guestbook ----

fn fill_entry(entry: &mut GuestbookEntry, sealed: SealedEntry) {
    if let Some(file) = &sealed.sticker {
        files::remember(file);
    }
    entry.body = sealed.body;
    entry.sticker_media = sealed.sticker.map(|f| f.media().id);
}

/// Opens a guestbook entry in place (sealed with the profile owner's key).
pub fn open_entry(ctx: Ctx, entry: &mut GuestbookEntry) {
    let Some(blob) = entry.sealed.clone() else { return };
    match open::<SealedEntry>(ctx, entry.profile_user_id, Purpose::Guestbook, &blob) {
        Some(sealed) => fill_entry(entry, sealed),
        None => entry.body = "🔒 Message chiffré".into(),
    }
}

/// Writes on `owner`'s guestbook, sealed with their newest key this device has.
pub async fn post_guestbook(ctx: Ctx, owner: i64, body: String, sticker: Option<Media>) -> Result<GuestbookEntry, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let sticker = match sticker {
        Some(media) => Some(files::encrypted(ctx, &media.id).await?),
        None => None,
    };
    let entry = SealedEntry { body, sticker };
    let json = serde_json::to_vec(&entry).map_err(|e| e.to_string())?;
    let mut sealed = need(|k| k.seal_for_audience(owner, Purpose::Guestbook, &json))?;
    if sealed == Err(Error::MissingKey) {
        sync(ctx).await;
        sealed = need(|k| k.seal_for_audience(owner, Purpose::Guestbook, &json))?;
    }
    let blob = sealed.map_err(|e| match e {
        Error::MissingKey => "Ce livre d'or n'est pas encore prêt : réessayez quand son auteur aura ouvert l'app.".to_string(),
        other => crypto_error(other),
    })?;
    let body = Sealed { blob: crypto::b64(&blob), refs: refs(entry.sticker.iter()), guestbook_open: false };
    let path = format!("/api/users/{owner}/guestbook/sealed");
    let mut posted: GuestbookEntry = api::post(&ctx.token(), &path, &body).await.map_err(|f| failure(ctx, f))?;
    fill_entry(&mut posted, entry);
    Ok(posted)
}
