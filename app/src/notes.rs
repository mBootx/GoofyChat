//! 0.5.0 package D (docs/contract-0.5.0.md §7): notes (Instagram style) on top of the
//! Messages tab: up to 100 characters plus a song, a sticker or a short video, 24 hours.
//!
//! `Ctx::notes` holds the caller's own live note first, then friends' live notes, newest
//! first. `NotesRow` sits above the conversation list (mobile Messages tab, and compact in
//! the desktop side navigation). `NoteEditor` (`Overlay::NoteEditor`) records or picks the
//! short video through `js/notes.js`; `NoteViewer` (`Overlay::Note`) plays the song or the
//! video and answers the note in the one-to-one conversation.

use crate::{
    api, chat, friends, js, music, stickers,
    ui::{Icon, Name, UserAvatar},
    Ctx, Overlay,
};
use dioxus::prelude::*;
use futures_util::StreamExt;
use gloo_timers::future::TimeoutFuture;
use proto::{limits, NewConversation, NewMessage, Note, NoteEntry, Sticker, Track, User};
use wasm_bindgen::prelude::*;

/// Short video capture, pick, upload and playback (`js/notes.js`). Errors are French strings.
#[wasm_bindgen(module = "/js/notes.js")]
extern "C" {
    /// Front camera in the `<video>`; resolves to false when closed meanwhile.
    #[wasm_bindgen(catch, js_name = notesCameraOpen)]
    async fn camera_open(video_id: &str) -> Result<JsValue, JsValue>;
    /// `on_tick` receives the elapsed ms, then "end" when it stopped by itself.
    #[wasm_bindgen(catch, js_name = notesRecordStart)]
    fn record_start(max_ms: f64, on_tick: &JsValue) -> Result<(), JsValue>;
    /// Object URL of the recorded draft, "" when too short.
    #[wasm_bindgen(catch, js_name = notesRecordStop)]
    async fn record_stop() -> Result<JsValue, JsValue>;
    /// Object URL of the checked gallery video (the draft), "" when none was chosen.
    #[wasm_bindgen(catch, js_name = notesPick)]
    async fn pick(input_id: &str) -> Result<JsValue, JsValue>;
    /// The draft becomes the note's clip; its object URL.
    #[wasm_bindgen(js_name = notesAccept)]
    fn accept() -> String;
    #[wasm_bindgen(js_name = notesDiscardDraft)]
    fn discard_draft();
    /// Forgets the note's clip.
    #[wasm_bindgen(js_name = notesDiscard)]
    fn discard();
    /// Uploads the note's clip; `on_progress` receives the fraction sent. Media id.
    #[wasm_bindgen(catch, js_name = notesUpload)]
    async fn upload(on_progress: &JsValue) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = notesCameraClose)]
    fn camera_close();
    /// Silent looping clip.
    #[wasm_bindgen(js_name = notesLoop)]
    fn video_loop(id: &str);
    /// Looping clip with sound; resolves to true when the browser forced it muted.
    #[wasm_bindgen(js_name = notesPlay)]
    async fn play_video(id: &str) -> JsValue;
    /// Returns true when the clip is now muted.
    #[wasm_bindgen(js_name = notesToggleMute)]
    fn toggle_mute(id: &str) -> bool;
    #[wasm_bindgen(js_name = notesVibrate)]
    fn vibrate(ms: f64);
    /// Vertical mouse wheel scrolls the row sideways.
    #[wasm_bindgen(js_name = notesWheel)]
    fn wheel_scroll(id: &str);
}

const INPUT_ID: &str = "notes-input";
const FILE_ID: &str = "notes-file";
const CAM_ID: &str = "notes-cam";
const DRAFT_ID: &str = "notes-draft";
const EDIT_VIDEO_ID: &str = "notes-edit-video";
const VIEW_VIDEO_ID: &str = "notes-view-video";
const REPLY_ID: &str = "notes-reply";
/// Lines of a note (checked by the server too).
const NOTE_LINES: usize = 3;
/// A press on the record button longer than this records while held; a shorter tap
/// records until the next tap.
const HOLD_MS: f64 = 450.0;
/// Circumference of the record ring (r = 48 in a 100 × 100 box).
const RING: f64 = 301.59;
/// Slot prefix of the song preview while editing (`music::play`).
const EDIT_SLOT: &str = "note-edit:";
/// Slot prefix of the song of a note being viewed.
const VIEW_SLOT: &str = "note:";

// ---- state ----

fn now() -> i64 {
    js_sys::Date::now() as i64
}

fn live(note: &Note) -> bool {
    note.expires_at > now()
}

/// Own note first, then newest first.
fn sort(list: &mut [NoteEntry], me: i64) {
    list.sort_by(|a, b| {
        (a.user.id != me).cmp(&(b.user.id != me)).then_with(|| b.note.created_at.cmp(&a.note.created_at))
    });
}

/// Loads `GET /api/notes` into `ctx.notes`. Older servers have no notes: errors other
/// than a bad session are ignored.
pub async fn load(mut ctx: Ctx) {
    match api::get::<Vec<NoteEntry>>(&ctx.token(), "/api/notes").await {
        Ok(mut list) => {
            list.retain(|e| live(&e.note));
            for entry in list.iter_mut() {
                crate::e2ee::open_note(ctx, entry);
            }
            sort(&mut list, ctx.my_id());
            ctx.notes.set(list);
        }
        Err(f) if f.status == 401 => ctx.fail(f),
        Err(_) => {}
    }
}

/// `ServerEvent::Note`: insert or replace the author's note.
pub fn on_note(mut ctx: Ctx, mut entry: NoteEntry) {
    // Already opened when it is the user's own note just posted.
    if entry.note.text.is_empty() && entry.note.track.is_none() && entry.note.sticker.is_none() && entry.note.video.is_none() {
        crate::e2ee::open_note(ctx, &mut entry);
    }
    let me = ctx.my_id();
    let mut list = ctx.notes.write();
    list.retain(|e| e.user.id != entry.user.id && live(&e.note));
    if live(&entry.note) {
        list.push(entry);
    }
    sort(list.as_mut_slice(), me);
}

/// `ServerEvent::NoteGone`.
pub fn on_note_gone(mut ctx: Ctx, user_id: i64) {
    let present = ctx.notes.peek().iter().any(|e| e.user.id == user_id);
    if present {
        ctx.notes.write().retain(|e| e.user.id != user_id);
    }
}

/// Drops the notes that expired (expiry sends no event).
fn prune(mut ctx: Ctx) {
    let t = now();
    let expired = ctx.notes.peek().iter().any(|e| e.note.expires_at <= t);
    if expired {
        ctx.notes.write().retain(|e| e.note.expires_at > t);
    }
}

// ---- helpers ----

/// The freshest copy of a user: the session for oneself, the friends list for others
/// (names and photos change without the notes being reloaded).
fn current_user(ctx: &Ctx, user: &User) -> User {
    if user.id == ctx.my_id() {
        if let Some(me) = ctx.session.peek().as_ref().map(|s| s.user.clone()) {
            return me;
        }
    }
    ctx.friend(user.id).map(|f| f.user).unwrap_or_else(|| user.clone())
}

fn first_name(user: &User) -> String {
    user.display_name.split_whitespace().next().unwrap_or(&user.username).to_string()
}

/// "il y a 3 h"
fn ago(ms: i64) -> String {
    let minutes = ((now() - ms) / 60_000).max(0);
    match minutes {
        0 => "à l'instant".into(),
        m if m < 60 => format!("il y a {m} min"),
        m if m < 24 * 60 => format!("il y a {} h", m / 60),
        m => format!("il y a {} j", m / (24 * 60)),
    }
}

/// "encore 21 h"
fn remaining(expires_at: i64) -> String {
    let minutes = ((expires_at - now()) / 60_000).max(1);
    if minutes < 60 {
        format!("encore {minutes} min")
    } else {
        format!("encore {} h", (minutes + 59) / 60)
    }
}

/// "0:07"
fn clock(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

fn reason(e: JsValue, fallback: &str) -> String {
    e.as_string().filter(|s| !s.is_empty()).unwrap_or_else(|| fallback.to_string())
}

fn edit_slot(track: &Track) -> String {
    format!("{EDIT_SLOT}{}", track.id)
}

fn view_slot(user_id: i64) -> String {
    format!("{VIEW_SLOT}{user_id}")
}

/// At most [`limits::NOTE_CHARS`] characters and [`NOTE_LINES`] lines.
fn clamp_text(raw: &str) -> String {
    let mut out = String::new();
    let (mut count, mut lines) = (0usize, 1usize);
    for c in raw.chars().filter(|c| *c != '\r') {
        if count >= limits::NOTE_CHARS {
            break;
        }
        if c == '\n' {
            if lines >= NOTE_LINES {
                continue;
            }
            lines += 1;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Closes the overlay once, however many paths ask for it (history is popped once).
fn close(ctx: Ctx, mut closing: Signal<bool>) {
    if *closing.peek() {
        return;
    }
    closing.set(true);
    ctx.close_overlay();
}

/// Posts `message` in the one-to-one conversation with a note's author, creating it when
/// needed. True when it was sent.
async fn send_to_author(ctx: Ctx, author: i64, message: NewMessage) -> bool {
    let conversation = match friends::direct_with(ctx, author) {
        Some(id) => Some(id),
        None => create_direct(ctx, author).await,
    };
    match conversation {
        Some(id) => chat::post_message(ctx, id, message).await,
        None => false,
    }
}

/// `DELETE /api/notes`. True when it is gone.
async fn delete_note(ctx: Ctx) -> bool {
    match api::delete(&ctx.token(), "/api/notes").await {
        Ok(()) => {
            on_note_gone(ctx, ctx.my_id());
            ctx.notify("Note supprimée");
            true
        }
        Err(f) => {
            ctx.fail(f);
            false
        }
    }
}

/// Creates the one-to-one conversation with a friend (without opening it).
async fn create_direct(ctx: Ctx, user_id: i64) -> Option<i64> {
    #[derive(serde::Deserialize)]
    struct Created {
        id: i64,
    }
    let body = NewConversation { member_ids: vec![user_id], name: None };
    match api::post::<_, Created>(&ctx.token(), "/api/conversations", &body).await {
        Ok(created) => {
            ctx.refresh().await;
            Some(created.id)
        }
        Err(f) => {
            ctx.fail(f);
            None
        }
    }
}

// ---- row ----

/// Horizontal row above the conversation list (mobile Messages tab and desktop side nav).
#[component]
pub fn NotesRow() -> Element {
    let ctx = use_context::<Ctx>();
    // Notes expire without an event: drop them as they do.
    use_hook(move || {
        spawn(async move {
            loop {
                TimeoutFuture::new(30_000).await;
                prune(ctx);
            }
        });
    });
    let Some(me) = ctx.session.read().as_ref().map(|s| s.user.clone()) else {
        return rsx! {};
    };
    // The side navigation (wide layout) gets the compact row.
    let compact = *ctx.wide.read();
    let place = if compact { "nav" } else { "tab" };
    let avatar: u32 = if compact { 48 } else { 64 };
    let my_id = me.id;
    let t = now();
    let friends = ctx.friends.read().clone();
    let notes: Vec<NoteEntry> = ctx.notes.read().iter().filter(|e| e.note.expires_at > t).cloned().collect();
    let mine = notes.iter().find(|e| e.user.id == my_id).map(|e| e.note.clone());
    let has_mine = mine.is_some();
    let others: Vec<(User, Note, bool)> = notes
        .into_iter()
        .filter(|e| e.user.id != my_id)
        .map(|e| {
            let id = e.user.id;
            let user = friends.iter().find(|f| f.user.id == id).map(|f| f.user.clone()).unwrap_or(e.user);
            let online = ctx.is_online(id);
            (user, e.note, online)
        })
        .collect();
    let row_id = format!("notes-row-{place}");
    let wheel_id = row_id.clone();
    rsx! {
        div { id: "{row_id}", class: if compact { "notes-row compact" } else { "notes-row" }, aria_label: "Notes",
            onmounted: move |_| wheel_scroll(&wheel_id),
            div { class: "notes-item mine",
                button { class: "notes-open",
                    title: if has_mine { "Voir ta note" } else { "Écrire une note" },
                    onclick: move |_| {
                        if has_mine {
                            ctx.open_overlay(Overlay::Note { user_id: my_id });
                        } else {
                            ctx.open_overlay(Overlay::NoteEditor);
                        }
                    },
                    if let Some(note) = mine {
                        RowBubble { note, video_id: format!("notes-{place}-{my_id}") }
                    } else {
                        div { class: "notes-bubble empty",
                            span { class: "notes-plus", Icon { name: "plus" } }
                            span { class: "notes-text", "Une pensée ?" }
                        }
                    }
                    UserAvatar { user: me.clone(), size: Some(avatar) }
                    span { class: "notes-name", "Ta note" }
                }
            }
            for (user, note, online) in others {
                NoteItem { key: "{user.id}", user, note, online, place, avatar }
            }
        }
    }
}

#[component]
fn NoteItem(user: User, note: Note, online: bool, place: &'static str, avatar: u32) -> Element {
    let ctx = use_context::<Ctx>();
    let user_id = user.id;
    let first = first_name(&user);
    rsx! {
        div { class: "notes-item",
            button { class: "notes-open", title: "Note de {user.display_name}",
                onclick: move |_| ctx.open_overlay(Overlay::Note { user_id }),
                RowBubble { note, video_id: format!("notes-{place}-{user_id}") }
                UserAvatar { user: user.clone(), online, size: Some(avatar) }
                span { class: "notes-name", "{first}" }
            }
        }
    }
}

/// The speech bubble of a note in the row: round clip or sticker, song line, text.
#[component]
fn RowBubble(note: Note, video_id: String) -> Element {
    let text = note.text.trim().to_string();
    let clip = note.video.as_ref().map(|m| api::media_url(&m.id));
    let sticker = note.sticker.as_ref().map(|m| api::media_url(&m.id));
    let song = note.track.as_ref().map(|t| t.title.clone());
    let class = if clip.is_some() || sticker.is_some() { "notes-bubble with-media" } else { "notes-bubble" };
    let mount_id = video_id.clone();
    rsx! {
        div { class,
            if let Some(src) = clip {
                video { id: "{video_id}", class: "notes-clip", src, preload: "metadata",
                    "muted": "true", "loop": "true", "autoplay": "true",
                    "playsinline": "true", "webkit-playsinline": "true",
                    onmounted: move |_| video_loop(&mount_id),
                }
            } else if let Some(src) = sticker {
                img { class: "notes-sticker", src, alt: "Sticker", loading: "lazy", draggable: "false" }
            }
            if let Some(title) = song {
                span { class: "notes-song", "♪ {title}" }
            }
            if !text.is_empty() {
                span { class: "notes-text", "{text}" }
            }
        }
    }
}

/// "♪ Titre · Artiste" inside a large bubble; a tap plays or pauses the song in `slot`.
#[component]
fn SongLine(track: Track, slot: String) -> Element {
    let state = music::use_slot(slot.clone());
    let current = state();
    let playing = current.as_ref().is_some_and(|p| p.playing);
    let loading = current.as_ref().is_some_and(|p| p.loading);
    let label = if playing { "Mettre en pause" } else { "Écouter" };
    let toggled = {
        let (slot, track) = (slot.clone(), track.clone());
        move |_| music::toggle(&slot, &track, state.peek().as_ref())
    };
    rsx! {
        button { class: if playing { "notes-songline playing" } else { "notes-songline" },
            r#type: "button", title: label, aria_label: label, onclick: toggled,
            music::Cover { track: track.clone(), size: 64 }
            span { class: "notes-songline-text",
                b { "{track.title}" }
                if !track.artist.is_empty() {
                    span { "{track.artist}" }
                }
            }
            if loading {
                span { class: "spinner" }
            } else if playing {
                music::Eq {}
            } else {
                Icon { name: "play" }
            }
        }
    }
}

// ---- editor ----

/// The note's attachment: at most one.
#[derive(Clone, PartialEq)]
enum Attachment {
    None,
    Track(Track),
    Sticker(Sticker),
    /// `media_id` is set when the clip is already on the server (the note being replaced,
    /// or an upload done before a failed share); otherwise it is the clip held by
    /// `js/notes.js`, uploaded on "Partager".
    Video { url: String, media_id: Option<String> },
}

/// What covers the editor.
#[derive(Clone, Copy, PartialEq)]
enum Sheet {
    None,
    Music,
    Sticker,
    Video,
}

/// The own live note, if any.
fn own_note(ctx: Ctx) -> Option<Note> {
    let me = ctx.my_id();
    ctx.notes.peek().iter().find(|e| e.user.id == me && live(&e.note)).map(|e| e.note.clone())
}

/// The editor's first attachment, from the note being replaced.
fn attachment_of(ctx: Ctx, note: &Note) -> Attachment {
    if let Some(track) = &note.track {
        return Attachment::Track(track.clone());
    }
    if let Some(media) = &note.sticker {
        // `NewNote` names a library sticker: the note keeps it while it is still there.
        if let Some(sticker) = ctx.stickers.peek().iter().find(|s| s.media.id == media.id) {
            return Attachment::Sticker(sticker.clone());
        }
    }
    if let Some(media) = &note.video {
        return Attachment::Video { url: api::media_url(&media.id), media_id: Some(media.id.clone()) };
    }
    Attachment::None
}

/// Replaces the attachment, tidying after the previous one.
fn choose(mut attachment: Signal<Attachment>, next: Attachment) {
    let previous = attachment.peek().clone();
    if matches!(previous, Attachment::Track(_)) {
        music::stop(EDIT_SLOT);
    }
    // A newly accepted clip already replaced the previous one in `js/notes.js`.
    let local = |a: &Attachment| matches!(a, Attachment::Video { media_id: None, .. });
    if local(&previous) && !local(&next) {
        discard();
    }
    if let Attachment::Track(track) = &next {
        music::play(&edit_slot(track), track);
    }
    attachment.set(next);
}

/// `Overlay::NoteEditor`.
#[component]
pub fn NoteEditor() -> Element {
    let ctx = use_context::<Ctx>();
    let existing = use_hook(move || own_note(ctx));
    let editing = existing.is_some();
    let mut text = use_signal({
        let note = existing.clone();
        move || note.map(|n| n.text).unwrap_or_default()
    });
    let attachment = use_signal({
        let note = existing.clone();
        move || note.map(|n| attachment_of(ctx, &n)).unwrap_or(Attachment::None)
    });
    let mut sheet = use_signal(|| Sheet::None);
    let mut busy = use_signal(|| false);
    let mut progress = use_signal(|| None::<f64>);
    let mut confirm = use_signal(|| false);
    let closing = use_signal(|| false);
    use_drop(|| {
        music::stop(EDIT_SLOT);
        camera_close();
        discard();
    });

    let share = move |_| {
        if *busy.peek() {
            return;
        }
        let body = text.peek().trim().to_string();
        let current = attachment.peek().clone();
        if body.is_empty() && current == Attachment::None {
            ctx.notify("Écris quelques mots, ou ajoute une musique, un sticker ou une vidéo.");
            return;
        }
        busy.set(true);
        let mut attachment = attachment;
        spawn(async move {
            // E2EE: the whole note is sealed with the user's audience key.
            let (mut track, mut sticker, mut video) = (None, None, None);
            match current {
                Attachment::None => {}
                Attachment::Track(t) => track = Some(t),
                Attachment::Sticker(s) => sticker = Some(s.media),
                Attachment::Video { media_id: Some(id), .. } => video = Some(id),
                Attachment::Video { url, media_id: None } => {
                    progress.set(Some(0.0));
                    let (callback, mut fractions) = crate::channel();
                    spawn(async move {
                        while let Some(f) = fractions.next().await {
                            let active = progress.peek().is_some();
                            if active {
                                if let Ok(f) = f.parse::<f64>() {
                                    progress.set(Some(f));
                                }
                            }
                        }
                    });
                    match upload(&callback).await {
                        Ok(id) => {
                            let id = id.as_string().unwrap_or_default();
                            // A retry after a failed share does not upload again.
                            attachment.set(Attachment::Video { url, media_id: Some(id.clone()) });
                            video = Some(id);
                        }
                        Err(e) => {
                            progress.set(None);
                            busy.set(false);
                            ctx.notify(reason(e, "Échec de l'envoi de la vidéo."));
                            return;
                        }
                    }
                }
            }
            match crate::e2ee::post_note(ctx, body, track, sticker, video).await {
                Ok(entry) => {
                    on_note(ctx, entry);
                    ctx.notify("Note partagée");
                    close(ctx, closing);
                }
                Err(e) => {
                    progress.set(None);
                    busy.set(false);
                    ctx.notify(e);
                }
            }
        });
    };
    let remove = move |_| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        spawn(async move {
            if delete_note(ctx).await {
                close(ctx, closing);
            } else {
                busy.set(false);
                confirm.set(false);
            }
        });
    };

    let Some(me) = ctx.session.read().as_ref().map(|s| s.user.clone()) else {
        return rsx! {};
    };
    let current = attachment();
    let value = text();
    let count = value.chars().count();
    let max = limits::NOTE_CHARS;
    let near = count + 10 >= max;
    let can_share = !(value.trim().is_empty() && current == Attachment::None);
    let working = busy();
    let pct = (progress().unwrap_or(0.0) * 100.0).round().clamp(0.0, 100.0);
    let uploading = progress().is_some();
    let focus = ctx.desktop || *ctx.wide.peek();
    let has_track = matches!(current, Attachment::Track(_));
    let has_sticker = matches!(current, Attachment::Sticker(_));
    let has_video = matches!(current, Attachment::Video { .. });
    let music_label = match &current {
        Attachment::Track(track) => track.title.clone(),
        _ => "Musique".to_string(),
    };
    let shown = sheet();

    rsx! {
        div { class: "notes-editor",
            div { class: "notes-panel",
                div { class: "notes-top",
                    button { class: "icon", title: "Fermer", disabled: working, onclick: move |_| close(ctx, closing),
                        Icon { name: "hangup" }
                    }
                    h2 { if editing { "Modifier ta note" } else { "Nouvelle note" } }
                    button { class: "primary notes-share", disabled: !can_share || working, onclick: share,
                        if working { span { class: "spinner" } } else { "Partager" }
                    }
                }
                div { class: "notes-stage",
                    div { class: "notes-compose",
                        div { class: "notes-bubble big",
                            match current.clone() {
                                Attachment::Video { url, .. } => rsx! {
                                    video { key: "{url}", id: EDIT_VIDEO_ID, class: "notes-clip", src: url.clone(),
                                        "muted": "true", "loop": "true", "autoplay": "true",
                                        "playsinline": "true", "webkit-playsinline": "true",
                                        onmounted: move |_| video_loop(EDIT_VIDEO_ID),
                                    }
                                },
                                Attachment::Sticker(sticker) => rsx! {
                                    img { class: "notes-sticker", src: api::media_url(&sticker.media.id), alt: "Sticker", draggable: "false" }
                                },
                                Attachment::Track(track) => rsx! {
                                    SongLine { key: "{track.id}", slot: edit_slot(&track), track: track.clone() }
                                },
                                Attachment::None => rsx! {},
                            }
                            textarea { id: INPUT_ID, class: "notes-input", rows: "3", value: "{value}",
                                placeholder: "Partage une pensée…", aria_label: "Texte de la note",
                                disabled: working,
                                onmounted: move |_| {
                                    if focus {
                                        js::focus_input(INPUT_ID);
                                    }
                                },
                                oninput: move |e| text.set(clamp_text(&e.value())),
                            }
                        }
                        div { class: "notes-me", UserAvatar { user: me, size: Some(84) } }
                    }
                    div { class: if near { "notes-count near" } else { "notes-count" }, "{count}/{max}" }
                    p { class: "notes-caption", "Visible par tes amis pendant 24 h" }
                }
                div { class: "notes-foot",
                    if uploading {
                        div { class: "notes-upload",
                            span { "Envoi de la vidéo… {pct}%" }
                            div { class: "bar", div { style: "width: {pct}%" } }
                        }
                    } else {
                        div { class: "notes-chips",
                            AttachChip { icon: "music", label: music_label, active: has_track, disabled: working,
                                on_open: move |_| sheet.set(Sheet::Music),
                                on_remove: move |_| choose(attachment, Attachment::None),
                            }
                            AttachChip { icon: "sticker", label: "Sticker".to_string(), active: has_sticker, disabled: working,
                                on_open: move |_| sheet.set(Sheet::Sticker),
                                on_remove: move |_| choose(attachment, Attachment::None),
                            }
                            AttachChip { icon: "video", label: "Vidéo".to_string(), active: has_video, disabled: working,
                                on_open: move |_| sheet.set(Sheet::Video),
                                on_remove: move |_| choose(attachment, Attachment::None),
                            }
                        }
                        p { class: "notes-hint", "Une seule pièce jointe : en choisir une remplace l'autre." }
                    }
                    if editing && !uploading {
                        if confirm() {
                            div { class: "notes-confirm",
                                span { "Supprimer ta note ?" }
                                button { class: "ghost", disabled: working, onclick: move |_| confirm.set(false), "Annuler" }
                                button { class: "primary danger", disabled: working, onclick: remove,
                                    if working { "Suppression…" } else { "Supprimer" }
                                }
                            }
                        } else {
                            button { class: "notes-delete", disabled: working, onclick: move |_| confirm.set(true),
                                Icon { name: "trash" }
                                "Supprimer la note"
                            }
                        }
                    }
                }
                if shown == Sheet::Video {
                    VideoCapture {
                        on_done: move |url: String| {
                            sheet.set(Sheet::None);
                            choose(attachment, Attachment::Video { url, media_id: None });
                        },
                        on_close: move |_| sheet.set(Sheet::None),
                    }
                }
            }
            // Pickers are sheets with their own backdrop: outside the panel, so nothing
            // transformed contains them.
            if shown == Sheet::Music {
                div { class: "notes-picker",
                    music::TrackPicker {
                        on_pick: move |track: Track| {
                            sheet.set(Sheet::None);
                            choose(attachment, Attachment::Track(track));
                        },
                        on_close: move |_| sheet.set(Sheet::None),
                    }
                }
            }
            if shown == Sheet::Sticker {
                div { class: "notes-picker",
                    stickers::StickerPicker {
                        on_pick: move |sticker: Sticker| {
                            sheet.set(Sheet::None);
                            choose(attachment, Attachment::Sticker(sticker));
                        },
                        on_close: move |_| sheet.set(Sheet::None),
                    }
                }
            }
        }
    }
}

/// One attachment button: opens its picker; when chosen, a × removes it.
#[component]
fn AttachChip(
    icon: &'static str,
    label: String,
    active: bool,
    disabled: bool,
    on_open: EventHandler<()>,
    on_remove: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: if active { "notes-chip on" } else { "notes-chip" },
            button { class: "notes-chip-main", r#type: "button", disabled, title: "{label}",
                onclick: move |_| on_open.call(()),
                Icon { name: icon }
                span { "{label}" }
            }
            if active {
                button { class: "notes-chip-remove", r#type: "button", disabled, title: "Retirer", aria_label: "Retirer",
                    onclick: move |_| on_remove.call(()),
                    Icon { name: "hangup" }
                }
            }
        }
    }
}

// ---- short video capture ----

#[derive(Clone, PartialEq)]
enum Cam {
    Opening,
    Ready,
    /// No camera (or refused): the gallery still works.
    Off(String),
}

/// State of the capture view (front camera, ≤ 10 s, then review).
#[derive(Clone, Copy)]
struct Capture {
    ctx: Ctx,
    cam: Signal<Cam>,
    recording: Signal<bool>,
    rec_ms: Signal<i64>,
    /// Object URL of the clip under review.
    draft: Signal<Option<String>>,
    pressed_at: Signal<f64>,
    /// The recording was started by the press still down (hold mode).
    held: Signal<bool>,
    /// A pointer press is being handled; the click that follows it is ignored.
    pointer: Signal<bool>,
}

impl Capture {
    fn open(mut self) {
        spawn(async move {
            match camera_open(CAM_ID).await {
                Ok(ready) => {
                    if ready.as_bool().unwrap_or(false) {
                        self.cam.set(Cam::Ready);
                    }
                }
                Err(e) => self.cam.set(Cam::Off(reason(e, "Caméra indisponible."))),
            }
        });
    }

    fn can_record(&self) -> bool {
        *self.cam.peek() == Cam::Ready && self.draft.peek().is_none() && !*self.recording.peek()
    }

    fn start(mut self) -> bool {
        let (callback, mut ticks) = crate::channel();
        // A little under the limit, so the clip never exceeds 10 s.
        if let Err(e) = record_start((limits::NOTE_VIDEO_MS - 150) as f64, &callback) {
            self.ctx.notify(reason(e, "Enregistrement impossible."));
            return false;
        }
        vibrate(12.0);
        self.rec_ms.set(0);
        self.recording.set(true);
        spawn(async move {
            while let Some(tick) = ticks.next().await {
                if !*self.recording.peek() {
                    break;
                }
                if tick == "end" {
                    self.finish();
                    break;
                }
                if let Ok(ms) = tick.parse::<i64>() {
                    self.rec_ms.set(ms);
                }
            }
        });
        true
    }

    fn finish(mut self) {
        if !*self.recording.peek() {
            return;
        }
        self.recording.set(false);
        self.held.set(false);
        spawn(async move {
            match record_stop().await {
                Ok(url) => {
                    let url = url.as_string().unwrap_or_default();
                    if url.is_empty() {
                        self.ctx.notify("Vidéo trop courte.");
                    } else {
                        self.draft.set(Some(url));
                    }
                }
                Err(e) => self.ctx.notify(reason(e, "Enregistrement impossible.")),
            }
        });
    }

    /// Press on the record button: starts (tap or hold), or stops a tap recording.
    fn down(mut self) {
        self.pointer.set(true);
        if *self.recording.peek() {
            self.finish();
            return;
        }
        if self.can_record() && self.start() {
            self.pressed_at.set(js_sys::Date::now());
            self.held.set(true);
        }
    }

    /// Released anywhere: a long press ends its recording, a short one keeps recording.
    fn up(mut self) {
        if !*self.held.peek() {
            return;
        }
        self.held.set(false);
        let long = js_sys::Date::now() - *self.pressed_at.peek() >= HOLD_MS;
        if long {
            self.finish();
        }
    }

    /// Click: keyboard activation (pointer presses were handled on down / up).
    fn clicked(mut self) {
        if *self.pointer.peek() {
            self.pointer.set(false);
            return;
        }
        if *self.recording.peek() {
            self.finish();
        } else if self.can_record() {
            self.start();
        }
    }

    fn picked(mut self) {
        spawn(async move {
            match pick(FILE_ID).await {
                Ok(url) => {
                    let url = url.as_string().unwrap_or_default();
                    if !url.is_empty() {
                        self.draft.set(Some(url));
                    }
                }
                Err(e) => self.ctx.notify(reason(e, "Vidéo illisible.")),
            }
        });
    }

    fn retake(mut self) {
        discard_draft();
        self.draft.set(None);
        self.rec_ms.set(0);
    }
}

/// Front camera in a circle: tap to start and stop, or hold; then a looping review.
/// `on_done` receives the accepted clip's object URL.
#[component]
fn VideoCapture(on_done: EventHandler<String>, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let cap = use_hook(|| Capture {
        ctx,
        cam: Signal::new(Cam::Opening),
        recording: Signal::new(false),
        rec_ms: Signal::new(0),
        draft: Signal::new(None),
        pressed_at: Signal::new(0.0),
        held: Signal::new(false),
        pointer: Signal::new(false),
    });
    use_drop(camera_close);

    let cam = cap.cam.read().clone();
    let recording = *cap.recording.read();
    let rec_ms = *cap.rec_ms.read();
    let held = *cap.held.read();
    let draft = cap.draft.read().clone();
    let reviewing = draft.is_some();
    let ready = cam == Cam::Ready;
    let fraction = (rec_ms as f64 / limits::NOTE_VIDEO_MS as f64).clamp(0.0, 1.0);
    let offset = RING * (1.0 - fraction);
    let elapsed = clock(rec_ms);
    let total = clock(limits::NOTE_VIDEO_MS);
    let hint = if reviewing {
        "Ta vidéo tournera en boucle dans ta note."
    } else if recording && held {
        "Relâche pour arrêter"
    } else if recording {
        "Touche pour arrêter"
    } else if ready {
        "Touche pour filmer, ou maintiens (10 s max)"
    } else {
        ""
    };
    let shutter_label = if recording { "Arrêter" } else { "Filmer" };
    let use_clip = move |_| {
        let url = accept();
        if !url.is_empty() {
            on_done.call(url);
        }
    };

    rsx! {
        div { class: "notes-capture",
            onpointerup: move |_| cap.up(),
            onpointercancel: move |_| cap.up(),
            oncontextmenu: move |e| e.prevent_default(),
            div { class: "notes-capture-top",
                button { class: "icon", title: "Retour", disabled: recording, onclick: move |_| on_close.call(()),
                    Icon { name: "back" }
                }
                b { "Vidéo de ta note" }
                span { class: "notes-capture-spacer" }
            }
            div { class: "notes-capture-stage",
                div { class: if recording { "notes-lens recording" } else { "notes-lens" },
                    video { id: CAM_ID, class: if reviewing { "notes-lens-video mirror hidden" } else { "notes-lens-video mirror" },
                        "playsinline": "true", "muted": "true", "autoplay": "true",
                        onmounted: move |_| cap.open(),
                    }
                    if let Some(url) = draft {
                        video { key: "{url}", id: DRAFT_ID, class: "notes-lens-video", src: url.clone(),
                            "playsinline": "true", "webkit-playsinline": "true", "loop": "true",
                            onmounted: move |_| {
                                spawn(async move {
                                    let _ = play_video(DRAFT_ID).await;
                                });
                            },
                        }
                    } else {
                        match cam {
                            Cam::Opening => rsx! {
                                div { class: "notes-lens-note", span { class: "spinner" } }
                            },
                            Cam::Off(message) => rsx! {
                                div { class: "notes-lens-note",
                                    Icon { name: "videooff" }
                                    b { "{message}" }
                                    span { "Choisis une vidéo de ta galerie (10 s max)." }
                                }
                            },
                            Cam::Ready => rsx! {},
                        }
                    }
                    svg { class: "notes-ring", view_box: "0 0 100 100",
                        circle { class: "notes-ring-track", cx: "50", cy: "50", r: "48" }
                        if recording {
                            circle { class: "notes-ring-fill", cx: "50", cy: "50", r: "48",
                                style: "stroke-dashoffset: {offset}" }
                        }
                    }
                }
                if recording {
                    span { class: "notes-clock", span { class: "rec-dot" } "{elapsed} / {total}" }
                }
                p { class: "notes-capture-hint", "{hint}" }
            }
            if reviewing {
                div { class: "notes-capture-bottom review",
                    button { class: "ghost", onclick: move |_| cap.retake(), Icon { name: "undo" } "Reprendre" }
                    button { class: "primary", onclick: use_clip, Icon { name: "check" } "Utiliser" }
                }
            } else {
                div { class: "notes-capture-bottom",
                    button { class: "notes-gallery", title: "Galerie", disabled: recording,
                        onclick: move |_| js::pick_file(FILE_ID),
                        Icon { name: "image" }
                        span { "Galerie" }
                    }
                    button { class: if recording { "notes-shutter recording" } else { "notes-shutter" },
                        title: shutter_label, aria_label: shutter_label, disabled: !ready,
                        onpointerdown: move |_| cap.down(),
                        onclick: move |_| cap.clicked(),
                    }
                    span { class: "notes-capture-spacer wide" }
                }
            }
            input { id: FILE_ID, class: "hidden", r#type: "file", accept: "video/*",
                onchange: move |_| cap.picked() }
        }
    }
}

// ---- viewer ----

/// Speaker icon of the viewer's clip (not in `ui::Icon`).
#[component]
fn SoundIcon(muted: bool) -> Element {
    rsx! {
        svg { view_box: "0 0 24 24",
            path { d: "M11 5L6 9H2v6h4l5 4V5z" }
            if muted {
                path { d: "M22 9l-6 6M16 9l6 6" }
            } else {
                path { d: "M15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" }
            }
        }
    }
}

/// `Overlay::Note { user_id }`.
#[component]
pub fn NoteViewer(user_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mine = user_id == ctx.my_id();
    let closing = use_signal(|| false);
    let mut confirm = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut reply = use_signal(String::new);
    let mut muted = use_signal(|| false);
    let mut popped = use_signal(|| None::<&'static str>);

    // The song plays while the note is open; a clip plays with its own sound instead.
    use_hook(move || {
        let note = ctx.notes.peek().iter().find(|e| e.user.id == user_id).map(|e| e.note.clone());
        match note {
            Some(Note { track: Some(track), .. }) => music::play(&view_slot(user_id), &track),
            Some(Note { video: Some(_), .. }) => music::pause(),
            _ => {}
        }
    });
    use_drop(|| music::stop(VIEW_SLOT));
    // Deleted or expired meanwhile: leave.
    use_effect(move || {
        let t = now();
        let gone = !ctx.notes.read().iter().any(|e| e.user.id == user_id && e.note.expires_at > t);
        if gone {
            close(ctx, closing);
        }
    });

    let mut send = move || {
        let body = reply.peek().trim().to_string();
        if body.is_empty() || *busy.peek() {
            return;
        }
        busy.set(true);
        spawn(async move {
            let message = NewMessage { body, note_user_id: Some(user_id), ..Default::default() };
            if send_to_author(ctx, user_id, message).await {
                ctx.notify("Réponse envoyée");
                close(ctx, closing);
            } else {
                busy.set(false);
            }
        });
    };
    // 0.7.0: one tap on an emoji reacts to the note without opening the keyboard.
    let mut react = move |emoji: &'static str| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        spawn(async move {
            let message = NewMessage {
                body: emoji.to_string(),
                note_user_id: Some(user_id),
                note_reaction: true,
                ..Default::default()
            };
            if send_to_author(ctx, user_id, message).await {
                popped.set(Some(emoji));
                ctx.notify("Réaction envoyée");
                // Let the emoji pop be seen before the viewer leaves.
                TimeoutFuture::new(750).await;
                close(ctx, closing);
            } else {
                busy.set(false);
            }
        });
    };
    let remove = move |_| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        spawn(async move {
            if delete_note(ctx).await {
                close(ctx, closing);
            } else {
                busy.set(false);
                confirm.set(false);
            }
        });
    };

    let entry = ctx.notes.read().iter().find(|e| e.user.id == user_id).cloned();
    let Some(entry) = entry else {
        return rsx! { div { class: "notes-viewer" } };
    };
    let _ = ctx.friends.read();
    let user = current_user(&ctx, &entry.user);
    let note = entry.note;
    let first = first_name(&user);
    let text = note.text.trim().to_string();
    let online = !mine && ctx.is_online(user_id);
    let when = ago(note.created_at);
    let left = remaining(note.expires_at);
    let working = busy();
    let empty_reply = reply.read().trim().is_empty();
    let is_muted = muted();
    let sound_label = if is_muted { "Activer le son" } else { "Couper le son" };
    let focus = !mine && (ctx.desktop || *ctx.wide.peek());

    rsx! {
        div { class: "notes-viewer", onclick: move |_| close(ctx, closing),
            div { class: "notes-card", onclick: move |e| e.stop_propagation(),
                if let Some(emoji) = popped() {
                    span { class: "notes-react-pop", aria_hidden: "true", "{emoji}" }
                }
                div { class: "notes-card-top",
                    span { class: "notes-grip" }
                    button { class: "icon", title: "Fermer", onclick: move |_| close(ctx, closing), Icon { name: "hangup" } }
                }
                div { class: "notes-hero",
                    div { class: "notes-bubble huge",
                        if let Some(media) = note.video.clone() {
                            button { class: "notes-big-clip", r#type: "button", title: sound_label, aria_label: sound_label,
                                onclick: move |_| muted.set(toggle_mute(VIEW_VIDEO_ID)),
                                video { id: VIEW_VIDEO_ID, src: api::media_url(&media.id), preload: "auto",
                                    "playsinline": "true", "webkit-playsinline": "true", "loop": "true",
                                    onmounted: move |_| {
                                        spawn(async move {
                                            let forced = play_video(VIEW_VIDEO_ID).await;
                                            muted.set(forced.as_bool().unwrap_or(false));
                                        });
                                    },
                                }
                                span { class: "notes-sound", SoundIcon { muted: is_muted } }
                            }
                        } else if let Some(media) = note.sticker.clone() {
                            img { class: "notes-big-sticker", src: api::media_url(&media.id), alt: "Sticker", draggable: "false" }
                        }
                        if let Some(track) = note.track.clone() {
                            SongLine { track, slot: view_slot(user_id) }
                        }
                        if !text.is_empty() {
                            p { class: "notes-big-text", "{text}" }
                        }
                    }
                    UserAvatar { user: user.clone(), online, size: Some(96) }
                    div { class: "notes-who",
                        Name { user: user.clone() }
                        span { "{when}" }
                    }
                }
                if mine {
                    if confirm() {
                        div { class: "notes-confirm",
                            span { "Supprimer ta note ?" }
                            button { class: "ghost", disabled: working, onclick: move |_| confirm.set(false), "Annuler" }
                            button { class: "primary danger", disabled: working, onclick: remove,
                                if working { "Suppression…" } else { "Supprimer" }
                            }
                        }
                    } else {
                        div { class: "notes-actions",
                            button { class: "ghost", onclick: move |_| ctx.open_overlay(Overlay::NoteEditor),
                                Icon { name: "edit" }
                                "Modifier"
                            }
                            button { class: "ghost notes-danger", onclick: move |_| confirm.set(true),
                                Icon { name: "trash" }
                                "Supprimer"
                            }
                        }
                    }
                    p { class: "notes-caption", "Visible par tes amis {left}" }
                } else {
                    div { class: "notes-reactions", role: "group", aria_label: "Réagir à la note",
                        for emoji in proto::REACTIONS {
                            button { key: "{emoji}", class: "notes-react", r#type: "button",
                                title: "Réagir avec {emoji}", aria_label: "Réagir avec {emoji}", disabled: working,
                                onclick: move |_| react(emoji),
                                "{emoji}"
                            }
                        }
                    }
                    div { class: "notes-reply",
                        input { id: REPLY_ID, placeholder: "Répondre à {first}…", value: "{reply}",
                            aria_label: "Réponse", autocomplete: "off", disabled: working,
                            onmounted: move |_| {
                                if focus {
                                    js::focus_input(REPLY_ID);
                                }
                            },
                            oninput: move |e| reply.set(e.value()),
                            onkeydown: move |e: KeyboardEvent| {
                                if e.key() == Key::Enter && !e.is_composing() {
                                    e.prevent_default();
                                    send();
                                }
                            },
                        }
                        button { class: "icon notes-send", title: "Envoyer", aria_label: "Envoyer",
                            disabled: working || empty_reply,
                            onclick: move |_| send(),
                            if working { span { class: "spinner" } } else { Icon { name: "send" } }
                        }
                    }
                }
            }
        }
    }
}
