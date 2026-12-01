//! E2EE step 7 (`docs/plan-e2ee.md`, "Migration of existing data"): re-encrypts pre-0.7.0
//! plaintext messages, profiles, notes, stories, stickers and guestbook entries in the
//! background once this device's keys are ready, then lets the server wipe each plaintext
//! row and file immediately.

use super::{
    audience::{self, SealedEntry, SealedNote, SealedProfile, SealedStory},
    content::{self, Body, Content, EventBody, FileRef},
    encrypt_import_batch, files, ready,
};
use crate::{api, Ctx, Screen};
use crypto::audience::Purpose;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use gloo_timers::future::TimeoutFuture;
use proto::{
    e2ee::{
        limits::LEGACY_IMPORT_BATCH, ClaimLegacy, ImportLegacy, ImportedBatch, LegacyMessages, LegacyStatus, Sealed,
    },
    GuestbookEntry, LayerContent, Message, NoteEntry, Sticker, Story, UserProfile,
};
use std::{cell::Cell, collections::HashMap};

/// Current migration step shown in `EncryptionSettings` while old data is re-encrypted.
pub static MIGRATING: GlobalSignal<Option<String>> = Signal::global(|| None);
/// Unix ms when the server will automatically wipe any remaining pre-0.7.0 plaintext.
pub static CUTOFF_AT: GlobalSignal<i64> = Signal::global(|| 0);

thread_local! {
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn reset() {
    RUNNING.with(|r| r.set(false));
    *MIGRATING.write() = None;
    *CUTOFF_AT.write() = 0;
}

fn set_step(step: Option<&str>) {
    *MIGRATING.write() = step.map(str::to_string);
}

/// Starts background migration if not already running in this session.
pub(super) fn start(ctx: Ctx) {
    if !ready() || RUNNING.with(|r| r.replace(true)) {
        return;
    }
    spawn_forever(async move {
        run(ctx).await;
        set_step(None);
        RUNNING.with(|r| r.set(false));
    });
}

async fn run(ctx: Ctx) {
    let token = ctx.token();
    let Ok(status) = api::get::<LegacyStatus>(&token, "/api/legacy/status").await else {
        return;
    };
    *CUTOFF_AT.write() = status.cutoff_at;
    let empty = !status.has_profile
        && !status.has_note
        && status.stickers == 0
        && status.stories.is_empty()
        && status.guestbook.is_empty()
        && status.conversations.is_empty();
    if empty || !ready() {
        return;
    }

    if status.has_profile {
        set_step(Some("Chiffrement de votre profil…"));
        let _ = migrate_profile(ctx).await;
    }
    if status.has_note {
        set_step(Some("Chiffrement de votre note…"));
        if migrate_note(ctx).await.is_ok() {
            crate::notes::load(ctx).await;
        }
    }
    if !status.stories.is_empty() {
        set_step(Some("Chiffrement de vos stories et archives…"));
        let mut any = false;
        for story in &status.stories {
            if !ready() {
                return;
            }
            if migrate_story(ctx, story).await.is_ok() {
                any = true;
            }
            TimeoutFuture::new(15).await;
        }
        if any {
            crate::stories::load(ctx).await;
            crate::stories::reopen_archive(ctx);
        }
    }
    if !status.guestbook.is_empty() {
        set_step(Some("Chiffrement de votre livre d'or…"));
        for entry in &status.guestbook {
            if !ready() {
                return;
            }
            let _ = migrate_guestbook_entry(ctx, entry).await;
        }
    }
    if !status.conversations.is_empty() {
        set_step(Some("Chiffrement des anciens messages…"));
        let mut any = false;
        for conv_id in status.conversations {
            if !ready() {
                return;
            }
            if migrate_conversation(ctx, conv_id).await.is_ok() {
                any = true;
                if *ctx.screen.peek() == Screen::Chat(conv_id) {
                    let _ = super::open(ctx, conv_id).await;
                }
            }
            TimeoutFuture::new(20).await;
        }
        if any {
            ctx.refresh().await;
        }
    }
    if status.stickers > 0 {
        set_step(Some("Chiffrement de vos stickers…"));
        if migrate_stickers(ctx).await.is_ok() {
            crate::stickers::load(ctx).await;
        }
    }
}

async fn migrate_profile(ctx: Ctx) -> Result<(), String> {
    let me = ctx.my_id();
    let profile: UserProfile = api::get(&ctx.token(), &format!("/api/users/{me}"))
        .await
        .map_err(|f| f.message)?;
    if profile.sealed.is_some() {
        return Ok(());
    }
    let sealed = SealedProfile {
        bio: profile.bio,
        banner: profile.banner,
        name_font: profile.user.name_font,
        name_color: profile.user.name_color,
        name_font_media: profile.user.name_font_media,
        profile_font: profile.user.profile_font,
        profile_font_media: profile.user.profile_font_media,
        custom: profile.custom,
        files: vec![],
        rev: 0,
    };
    audience::save_profile(ctx, sealed).await
}

async fn migrate_note(ctx: Ctx) -> Result<(), String> {
    let me = ctx.my_id();
    let token = ctx.token();
    let list: Vec<NoteEntry> = api::get(&token, "/api/notes").await.map_err(|f| f.message)?;
    let Some(entry) = list.into_iter().find(|n| n.user.id == me && n.note.sealed.is_none()) else {
        return Ok(());
    };
    let sticker = match &entry.note.sticker {
        Some(m) => {
            files::remember_plain(m);
            Some(files::encrypted(ctx, &m.id).await?)
        }
        None => None,
    };
    let video = match &entry.note.video {
        Some(m) => {
            files::remember_plain(m);
            Some(files::encrypted(ctx, &m.id).await?)
        }
        None => None,
    };
    let sealed_note = SealedNote {
        text: entry.note.text,
        track: entry.note.track,
        sticker,
        video,
    };
    let refs = audience::refs(sealed_note.sticker.iter().chain(sealed_note.video.iter()));
    let blob = audience::seal(ctx, Purpose::Note, &sealed_note).await?;
    let body = Sealed { blob, refs, guestbook_open: false };
    let _: NoteEntry = api::put(&token, "/api/legacy/note/sealed", &body).await.map_err(|f| f.message)?;
    Ok(())
}

async fn fetch_story_file(ctx: Ctx, path: &str, fallback_mime: &str, name: &str) -> Result<FileRef, String> {
    let url = format!("{}{path}", api::SERVER);
    let response = gloo_net::http::Request::get(&url)
        .send()
        .await
        .map_err(|_| "Connexion impossible.".to_string())?;
    if !response.ok() {
        return Err("Fichier de story introuvable.".into());
    }
    let mime = response
        .headers()
        .get("content-type")
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| fallback_mime.to_string());
    let plain = response.binary().await.map_err(|_| "Connexion impossible.".to_string())?;
    files::upload_bytes(ctx, &plain, mime, name.to_string()).await
}

async fn migrate_story(ctx: Ctx, story: &Story) -> Result<(), String> {
    if story.sealed.is_some() {
        return Ok(());
    }
    let key_q = String::from(js_sys::encode_uri_component(&story.key));
    let media_path = format!("/api/stories/{}/media?k={key_q}", story.id);
    let (fallback_mime, file_name) = if story.is_video {
        ("video/mp4", "story.mp4")
    } else {
        ("image/jpeg", "story.jpg")
    };
    let media_ref = fetch_story_file(ctx, &media_path, fallback_mime, file_name).await?;
    let poster_ref = if story.has_poster {
        let poster_path = format!("/api/stories/{}/poster?k={key_q}", story.id);
        fetch_story_file(ctx, &poster_path, "image/jpeg", "poster.jpg").await.ok()
    } else {
        None
    };

    let mut layer_files = Vec::new();
    let mut layers = story.layers.clone();
    for layer in layers.iter_mut() {
        if let LayerContent::Sticker { media_id } = &mut layer.content {
            let file = files::encrypted(ctx, media_id).await?;
            *media_id = file.media().id;
            layer_files.push(file);
        }
    }
    layer_files.dedup_by(|a, b| a.id == b.id);

    let sealed_story = SealedStory {
        media: Some(media_ref),
        poster: poster_ref,
        video: story.is_video,
        width: story.width,
        height: story.height,
        duration_ms: story.duration_ms,
        layers,
        track: story.track.clone(),
        files: layer_files,
    };
    let refs = audience::refs(
        sealed_story
            .media
            .iter()
            .chain(sealed_story.poster.iter())
            .chain(sealed_story.files.iter()),
    );
    let blob = audience::seal(ctx, Purpose::Story, &sealed_story).await?;
    let body = Sealed { blob, refs, guestbook_open: false };
    api::put_unit(&ctx.token(), &format!("/api/legacy/stories/{}/sealed", story.id), &body)
        .await
        .map_err(|f| f.message)
}

async fn migrate_guestbook_entry(ctx: Ctx, entry: &GuestbookEntry) -> Result<(), String> {
    if entry.sealed.is_some() {
        return Ok(());
    }
    let sticker = match &entry.sticker_media {
        Some(id) => Some(files::encrypted(ctx, id).await?),
        None => None,
    };
    let sealed_entry = SealedEntry { body: entry.body.clone(), sticker };
    let refs = audience::refs(sealed_entry.sticker.iter());
    let blob = audience::seal(ctx, Purpose::Guestbook, &sealed_entry).await?;
    let body = Sealed { blob, refs, guestbook_open: false };
    api::put_unit(&ctx.token(), &format!("/api/legacy/guestbook/{}/sealed", entry.id), &body)
        .await
        .map_err(|f| f.message)
}

const MISSING_FILE: &str = "Un ancien fichier est introuvable : choisissez-le à nouveau.";

async fn prepare_legacy_message(
    ctx: Ctx,
    m: &Message,
    id_map: &HashMap<i64, i64>,
) -> Result<(i64, EventBody, Vec<String>), String> {
    let mut refs = Vec::new();
    let media = match &m.media {
        Some(plain) => {
            files::remember_plain(plain);
            match files::encrypted(ctx, &plain.id).await {
                Ok(file) => {
                    refs.push(file.id.clone());
                    Some(file)
                }
                // If an old media row's file is already gone (404), keep the message text;
                // abort on network/quota errors so nothing is wiped before uploading.
                Err(e) if e == MISSING_FILE => None,
                Err(e) => return Err(e),
            }
        }
        None => None,
    };

    let mut layer_files = Vec::new();
    let mut layers = m.layers.clone();
    for layer in layers.iter_mut() {
        if let LayerContent::Sticker { media_id } = &mut layer.content {
            match files::encrypted(ctx, media_id).await {
                Ok(file) => {
                    *media_id = file.media().id;
                    refs.push(file.id.clone());
                    layer_files.push(file);
                }
                Err(e) if e == MISSING_FILE => {}
                Err(e) => return Err(e),
            }
        }
    }
    layer_files.dedup_by(|a, b| a.id == b.id);
    refs.sort_unstable();
    refs.dedup();

    let mut reply = m.reply.clone();
    if let Some(q) = reply.as_mut() {
        if let Some(&mapped) = id_map.get(&q.id) {
            q.id = mapped;
        }
    }

    let body = Body {
        body: m.body.clone(),
        media,
        sticker: m.sticker,
        reply,
        track: m.track.clone(),
        layers,
        note: m.note.clone(),
        temp_file: m.temp_file.clone(),
        mentions: m.mentions.clone(),
        files: layer_files,
        ..Default::default()
    };
    let content = Content::Imported {
        legacy_id: m.id,
        sender_id: m.sender.id,
        sender_name: m.sender.display_name.clone(),
        created_at: m.created_at,
        edited_at: m.edited_at,
        reactions: m.reactions.clone(),
        deleted: m.deleted,
        body,
    };
    Ok((m.created_at, EventBody { uid: crypto::random_id(), content }, refs))
}

async fn migrate_conversation(ctx: Ctx, conv_id: i64) -> Result<(), String> {
    let token = ctx.token();
    let claim_path = format!("/api/legacy/conversations/{conv_id}/claim");
    let claim: ClaimLegacy = api::post(&token, &claim_path, &()).await.map_err(|f| f.message)?;
    if !claim.claimed {
        return Err("Déjà pris en charge.".into());
    }

    let mut after = 0i64;
    let mut pinned = None;
    let mut id_map: HashMap<i64, i64> = HashMap::new();

    loop {
        if !ready() {
            return Err("Interrompu.".into());
        }
        let path = format!("/api/legacy/conversations/{conv_id}/messages?after={after}&limit={LEGACY_IMPORT_BATCH}");
        let page: LegacyMessages = api::get(&token, &path).await.map_err(|f| f.message)?;
        if after == 0 {
            pinned = page.pinned;
        }
        let is_last = page.messages.len() < LEGACY_IMPORT_BATCH;

        let mut prepared = Vec::with_capacity(page.messages.len());
        let mut legacy_ids = Vec::with_capacity(page.messages.len());
        for m in &page.messages {
            after = after.max(m.id);
            prepared.push(prepare_legacy_message(ctx, m, &id_map).await?);
            legacy_ids.push(m.id);
        }

        if !prepared.is_empty() {
            let events = encrypt_import_batch(ctx, conv_id, &prepared).await?;
            let finish_now = is_last && pinned.is_none();
            let import_body = ImportLegacy { events, done: finish_now };
            let imported: ImportedBatch = api::post(
                &token,
                &format!("/api/legacy/conversations/{conv_id}/import"),
                &import_body,
            )
            .await
            .map_err(|f| f.message)?;
            for (legacy_id, event_id) in legacy_ids.into_iter().zip(imported.ids) {
                id_map.insert(legacy_id, content::message_id(event_id));
            }
            if finish_now {
                return Ok(());
            }
        }

        if is_last {
            if let Some(pin) = pinned {
                if let Some(&target) = id_map.get(&pin.message_id) {
                    let pin_event = EventBody {
                        uid: crypto::random_id(),
                        content: Content::Pin { target: Some(target), by: Some(pin.by), silent: true },
                    };
                    let events = encrypt_import_batch(ctx, conv_id, &[(pin.at, pin_event, vec![])]).await?;
                    let _: ImportedBatch = api::post(
                        &token,
                        &format!("/api/legacy/conversations/{conv_id}/import"),
                        &ImportLegacy { events, done: true },
                    )
                    .await
                    .map_err(|f| f.message)?;
                    return Ok(());
                }
            }
            api::post_empty(&token, &format!("/api/legacy/conversations/{conv_id}/done"))
                .await
                .map_err(|f| f.message)?;
            return Ok(());
        }
        TimeoutFuture::new(15).await;
    }
}

async fn migrate_stickers(ctx: Ctx) -> Result<(), String> {
    let token = ctx.token();
    let legacy: Vec<Sticker> = api::get(&token, "/api/stickers").await.map_err(|f| f.message)?;
    for s in legacy {
        if !ready() {
            return Err("Interrompu.".into());
        }
        files::remember_plain(&s.media);
        if super::add_sticker(ctx, &s.media.id).await.is_ok() {
            let _ = api::delete(&token, &format!("/api/stickers/{}", s.id)).await;
        }
    }
    Ok(())
}
