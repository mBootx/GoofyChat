//! Profiles: full screen, desktop side pane, edit, own profile tab, and the photos and
//! videos exchanged with a user (grid and full-screen viewer). Contract 0.4.0 §3.1, §7.5.
//! The profile editor lives in `profile/edit.rs`.

mod edit;

pub use edit::{close_category as close_edit_category, EditProfile};

use crate::{
    activity, api, fonts, friends, js, music, particles, rich_text, stickers,
    ui::{self, Icon, Name, UserAvatar},
    Ctx, Overlay, Screen,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::{
    limits, GuestbookEntry, NewConversation, ProfileAnthem, ProfileCustom, Relation,
    SharedMedia, SharedMediaPage, Sticker, User, UserProfile, FONTS,
};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlAudioElement;

#[wasm_bindgen(inline_js = r#"
export async function profileUpload(inputId, maxBytes, types, error, encrypt) {
  const input = document.getElementById(inputId);
  const file = input?.files?.[0];
  if (input) input.value = "";
  if (!file) return "";
  if (!types.split(",").includes(file.type) || file.size > maxBytes) throw error;
  if (encrypt) {
    if (!window.GoofyCrypto) throw "Le chiffrement n'est pas encore prêt.";
    return await window.GoofyCrypto.upload(file, file.name || "image");
  }
  return await window.GoofyBridge.uploadBlob(file, file.name || "image");
}
export function profileNearBottom(id) {
  const el = document.getElementById(id);
  return !!el && el.scrollTop + el.clientHeight >= el.scrollHeight - 500;
}
export function profileScrollTo(id) {
  setTimeout(() => document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" }), 120);
}
"#)]
extern "C" {
    /// Checks the picked file (mime in `types`, comma separated, and size) and uploads it
    /// with `GoofyBridge.uploadBlob`, or encrypted with `GoofyCrypto.upload` (`encrypt`,
    /// for the sealed profile): the media id, "" when nothing was picked, or rejects with
    /// `error` / the upload's French message.
    #[wasm_bindgen(catch, js_name = profileUpload)]
    async fn profile_upload(input_id: &str, max_bytes: f64, types: &str, error: &str, encrypt: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = profileNearBottom)]
    fn near_bottom(id: &str) -> bool;
    #[wasm_bindgen(js_name = profileScrollTo)]
    fn scroll_to(id: &str);
}

const AVATAR_TYPES: &str = "image/jpeg,image/png,image/webp,image/gif";
const BANNER_TYPES: &str = "image/jpeg,image/png,image/webp,image/gif";

// ---------------------------------------------------------------------------------------
// Data

/// `GET /api/users/{id}`, fetched again when friendships, requests, blocks or the own
/// profile change. The second signal is true when the user is not visible (404).
fn use_profile(user_id: i64) -> (Signal<Option<UserProfile>>, Signal<bool>) {
    let ctx = use_context::<Ctx>();
    let mut data = use_signal(|| None::<UserProfile>);
    let mut missing = use_signal(|| false);
    // 0.8.4: only the newest fetch lands. An older one answering last used to put a stale
    // profile on screen (the editor showed the new look, the profile page the old one).
    let latest = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(0u32)));
    use_effect(move || {
        let _ = ctx.friends.read();
        let _ = ctx.requests.read();
        let _ = ctx.blocked.read();
        let _ = ctx.session.read();
        // Keys for a sealed profile may arrive later.
        let _ = crate::e2ee::profiles_changed();
        let turn = latest.get().wrapping_add(1);
        latest.set(turn);
        let latest = latest.clone();
        spawn(async move {
            let result = api::get::<UserProfile>(&ctx.token(), &format!("/api/users/{user_id}")).await;
            if latest.get() != turn {
                return;
            }
            match result {
                Ok(mut profile) => {
                    crate::e2ee::dress_profile(ctx, &mut profile);
                    missing.set(false);
                    data.set(Some(profile));
                }
                Err(e) if e.status == 404 => missing.set(true),
                Err(e) => ctx.fail(e),
            }
        });
    });
    (data, missing)
}

/// A profile built from what the app already knows, shown while the real one loads.
fn placeholder(user: User, relation: Relation) -> UserProfile {
    UserProfile { user, relation, ..Default::default() }
}

/// The photos and videos exchanged with one user, shared by the grid and the viewer.
#[derive(Clone, Default, PartialEq)]
struct Shared {
    user_id: i64,
    items: Vec<SharedMedia>,
    next: Option<i64>,
    loading: bool,
    /// The first page arrived.
    loaded: bool,
    /// Bumped by each reset, so late answers for an older list are dropped.
    generation: u32,
}

static SHARED: GlobalSignal<Shared> = Signal::global(Shared::default);

/// The profile screen should scroll to its photos once shown (the pane's "Photos" button).
static SCROLL_TO_PHOTOS: GlobalSignal<bool> = Signal::global(|| false);

/// Loads the first page (`reset`) or the next one.
async fn load_photos(ctx: Ctx, user_id: i64, reset: bool) {
    let (before, generation) = {
        let mut shared = SHARED.write();
        if reset {
            let generation = shared.generation.wrapping_add(1);
            *shared = Shared { user_id, generation, ..Default::default() };
        } else if shared.user_id != user_id || shared.loading || !shared.loaded || shared.next.is_none() {
            return;
        }
        shared.loading = true;
        (shared.next, shared.generation)
    };
    let path = match before {
        Some(before) => format!("/api/users/{user_id}/media?before={before}"),
        None => format!("/api/users/{user_id}/media"),
    };
    let result = api::get::<SharedMediaPage>(&ctx.token(), &path).await;
    let failure = {
        let mut shared = SHARED.write();
        if shared.generation != generation {
            return;
        }
        shared.loading = false;
        shared.loaded = true;
        match result {
            Ok(page) => {
                for item in page.items {
                    if !shared.items.iter().any(|i| i.message_id == item.message_id) {
                        shared.items.push(item);
                    }
                }
                shared.next = page.next;
                None
            }
            Err(e) => {
                shared.next = None;
                Some(e)
            }
        }
    };
    if let Some(e) = failure {
        ctx.fail(e);
    }
}

fn is_video(item: &SharedMedia) -> bool {
    item.media.mime.starts_with("video/")
}

// ---------------------------------------------------------------------------------------
// Actions

/// Starts a voice call with a friend, creating the one-to-one conversation if needed.
fn call(ctx: Ctx, user: User, direct: Option<i64>) {
    spawn_forever(async move {
        let conversation = match direct.or_else(|| friends::direct_with(ctx, user.id)) {
            Some(id) => id,
            None => {
                #[derive(serde::Deserialize)]
                struct Created {
                    id: i64,
                }
                let body = NewConversation { member_ids: vec![user.id], name: None };
                match api::post::<_, Created>(&ctx.token(), "/api/conversations", &body).await {
                    Ok(created) => {
                        ctx.refresh().await;
                        created.id
                    }
                    Err(e) => return ctx.fail(e),
                }
            }
        };
        let photo = user.avatar.clone().unwrap_or_default();
        js::start_call_with(conversation as f64, &user.display_name, false, &photo, user.id as f64);
    });
}

fn block(ctx: Ctx, user_id: i64) {
    spawn_forever(async move {
        match api::put_unit(&ctx.token(), &format!("/api/blocks/{user_id}"), &()).await {
            Ok(()) => {
                ctx.notify("Utilisateur bloqué.");
                ctx.back();
                ctx.load_blocked().await;
                friends::load(ctx).await;
                ctx.refresh().await;
            }
            Err(e) => ctx.fail(e),
        }
    });
}

// ---------------------------------------------------------------------------------------
// Pieces

fn link_icon(kind: &str, url: &str) -> &'static str {
    let u = url.to_ascii_lowercase();
    let k = kind.to_ascii_lowercase();
    if k == "github" || u.contains("github.com") {
        "🐙"
    } else if k == "steam" || u.contains("steamcommunity.com") || u.contains("steampowered.com") {
        "🎮"
    } else if k == "youtube" || u.contains("youtube.com") || u.contains("youtu.be") {
        "📺"
    } else if k == "spotify" || u.contains("open.spotify.com") {
        "🎧"
    } else if k == "discord" || u.contains("discord.gg") || u.contains("discord.com") {
        "💬"
    } else if k == "twitch" || u.contains("twitch.tv") {
        "🟣"
    } else if k == "instagram" || u.contains("instagram.com") {
        "📸"
    } else if k == "soundcloud" || u.contains("soundcloud.com") {
        "☁️"
    } else if k == "x" || u.contains("x.com") || u.contains("twitter.com") {
        "✖️"
    } else {
        "🔗"
    }
}

fn card_custom_style(c: &ProfileCustom, banner: Option<&str>, name_color: &str) -> String {
    let mut s = String::new();
    if !c.card_bg.is_empty() {
        let b2 = if c.card_bg_2.is_empty() { &c.card_bg } else { &c.card_bg_2 };
        let b3 = if c.card_bg_3.is_empty() { b2 } else { &c.card_bg_3 };
        s.push_str(&format!(
            "--pc-bg: {}; --pc-bg-2: {b2}; --pc-bg-3: {b3}; --pc-angle: {}deg; ",
            c.card_bg, c.card_angle
        ));
    }
    if !c.card_surface.is_empty() {
        s.push_str(&format!("--pc-surface: {}; ", c.card_surface));
    }
    if !c.card_text.is_empty() {
        s.push_str(&format!("--pc-text: {}; ", c.card_text));
    }
    if !c.card_accent.is_empty() {
        s.push_str(&format!("--pc-accent: {}; ", c.card_accent));
    }
    if c.banner_tint {
        if let Some(b) = banner {
            s.push_str(&format!("--pc-banner-url: url('{}'); ", api::media_url(b)));
        }
    }
    if !name_color.is_empty() {
        s.push_str(&format!("--tint: {name_color}; "));
    }
    s
}

/// `--pc-font` of a profile card (the uploaded font wins over the bundled one), none for
/// the system font. Containers with it get the `has-card-font` class.
fn card_font_var(user: &User) -> Option<String> {
    if let Some(id) = user.profile_font_media.as_deref().filter(|id| !id.is_empty()) {
        fonts::ensure_profile_font(id);
        return Some(format!("--pc-font: '{}', var(--app-font); ", fonts::profile_font_family(id)));
    }
    FONTS
        .iter()
        .find(|f| f.id == user.profile_font)
        .map(|f| format!("--pc-font: 'GC {}', var(--app-font); ", f.name))
}

fn stop_audio(cell: &RefCell<Option<HtmlAudioElement>>) {
    if let Some(a) = cell.borrow_mut().take() {
        let _ = a.pause();
        let _ = a.remove_attribute("src");
    }
}

#[component]
fn AnthemPlayer(anthem: ProfileAnthem, autoplay: bool, pane: bool) -> Element {
    let mut playing = use_signal(|| false);
    let audio_cell = use_hook(|| Rc::new(RefCell::new(None::<HtmlAudioElement>)));
    // Stops the song when the profile closes. (A Drop guard kept by `use_hook` would be
    // cloned and dropped on every render, stopping the song right after it starts.)
    {
        let cell = audio_cell.clone();
        use_drop(move || stop_audio(&cell));
    }

    let (title, artist, url, start) = match &anthem {
        ProfileAnthem::Track { track, start } => (
            track.title.clone(),
            track.artist.clone(),
            music::stream_url(track),
            *start as f64,
        ),
        ProfileAnthem::Audio {
            media_id,
            title,
            artist,
            start,
        } => (
            title.clone(),
            artist.clone(),
            api::media_url(media_id),
            *start as f64,
        ),
    };

    let mut start_play = {
        let audio_cell = audio_cell.clone();
        let url = url.clone();
        move || {
            stop_audio(&audio_cell);
            if url.is_empty() {
                return;
            }
            if let Ok(audio) = HtmlAudioElement::new_with_src(&url) {
                audio.set_loop(true);
                if start > 0.0 {
                    let a = audio.clone();
                    let on_meta = Closure::once(move |_: web_sys::Event| {
                        let d = a.duration();
                        if d.is_finite() && d > start + 2.0 {
                            a.set_current_time(start);
                        }
                    });
                    let _ = audio.add_event_listener_with_callback(
                        "loadedmetadata",
                        on_meta.as_ref().unchecked_ref(),
                    );
                    on_meta.forget();
                }
                *audio_cell.borrow_mut() = Some(audio.clone());
                playing.set(true);
                spawn(async move {
                    if let Ok(p) = audio.play() {
                        if JsFuture::from(p).await.is_err() {
                            playing.set(false);
                        }
                    }
                });
            }
        }
    };

    {
        let mut start_play = start_play.clone();
        use_hook(move || {
            if autoplay && !pane {
                start_play();
            }
        });
    }

    let toggle = move |_| {
        if playing() {
            if let Some(a) = audio_cell.borrow().as_ref() {
                let _ = a.pause();
            }
            playing.set(false);
        } else {
            start_play();
        }
    };

    rsx! {
        div { class: if playing() { "profile-anthem playing" } else { "profile-anthem" },
            button {
                class: "anthem-disc",
                title: if playing() { "Pause" } else { "Écouter l'hymne" },
                onclick: toggle,
                Icon { name: ui::pick(playing(), "pause", "play") }
            }
            div { class: "anthem-meta",
                div { class: "anthem-title", "{title}" }
                if !artist.is_empty() {
                    div { class: "anthem-artist", "{artist}" }
                }
            }
            if playing() {
                div { class: "anthem-eq", span {} span {} span {} span {} }
            }
        }
    }
}

/// Banner, big animated avatar, name, username, bio, custom theme, particles, anthem, scrapbook & links.
#[component]
fn ProfileCard(profile: UserProfile, #[props(default)] pane: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let user = profile.user.clone();
    let id = user.id;
    let me = profile.relation == Relation::Me || id == ctx.my_id();
    let online = me || ctx.is_online(id);
    let track = activity::track_of(ctx, id);
    let reel = ctx.stories.read().iter().find(|r| r.user.id == id && !r.stories.is_empty()).map(|r| r.unseen);
    let c = &profile.custom;
    let card_style_id = if c.card_style.is_empty() { "default" } else { c.card_style.as_str() };
    let banner_fx_id = if c.banner_effect.is_empty() { "none" } else { c.banner_effect.as_str() };
    // fx-live: frame and name effects play here (lists show them still, profile.css).
    let mut card_cls = format!("profile-card fx-live card-style-{card_style_id}");
    if pane {
        card_cls.push_str(" pane");
    }
    if !c.card_bg.is_empty() {
        card_cls.push_str(" has-custom-bg");
    }
    if c.banner_tint && profile.banner.is_some() {
        card_cls.push_str(" has-banner-tint");
    }
    let mut inline_style = card_custom_style(c, profile.banner.as_deref(), &user.name_color);
    if let Some(font) = card_font_var(&user) {
        card_cls.push_str(" has-card-font");
        inline_style.push_str(&font);
    }
    let size = if pane { 84 } else { 108 };
    let has_status = !c.status_emoji.is_empty() || !c.status_text.is_empty();

    rsx! {
        div { class: "{card_cls}", style: "{inline_style}",
            if !c.particles.is_empty() {
                particles::ProfileParticles { kind: c.particles.clone(), color: c.particles_color.clone(), custom: c.custom_particles.clone() }
            }
            div { class: "profile-banner banner-fx-{banner_fx_id}",
                if let Some(banner) = profile.banner.clone() {
                    img { src: api::media_url(&banner), alt: "", draggable: "false" }
                }
                if !c.stickers.is_empty() {
                    div { class: "profile-scrapbook",
                        for (idx, st) in c.stickers.iter().enumerate() {
                            img {
                                key: "{idx}-{st.media_id}",
                                class: "scrapbook-sticker",
                                src: api::media_url(&st.media_id),
                                alt: "",
                                draggable: "false",
                                style: "left: {st.x * 100.0}%; top: {st.y * 100.0}%; transform: translate(-50%, -50%) scale({st.scale}) rotate({st.rotation}deg);",
                            }
                        }
                    }
                }
            }
            div { class: "profile-head",
                if let Some(unseen) = reel {
                    button { class: if unseen { "profile-avatar story-ring unseen" } else { "profile-avatar story-ring" },
                        title: "Voir la story", onclick: move |_| ctx.open_overlay(Overlay::Stories { user_id: id }),
                        UserAvatar { user: user.clone(), animate: true, online, size: Some(size) }
                    }
                } else {
                    div { class: "profile-avatar",
                        UserAvatar { user: user.clone(), animate: true, online, size: Some(size) }
                    }
                }
            }
            div { class: "profile-body",
                div { class: "profile-name", Name { user: user.clone() } }
                div { class: "profile-handle-row",
                    span { class: "profile-handle", "@{user.username}" }
                    if !c.pronouns.is_empty() {
                        span { class: "profile-pronouns", "{c.pronouns}" }
                    }
                }
                if has_status {
                    div { class: "profile-status-pill",
                        if !c.status_emoji.is_empty() {
                            span { class: "status-ico", "{c.status_emoji}" }
                        }
                        if !c.status_text.is_empty() {
                            span { "{c.status_text}" }
                        }
                    }
                }
                if !c.badges.is_empty() {
                    div { class: "profile-badges",
                        for (idx, b) in c.badges.iter().enumerate() {
                            span {
                                key: "{idx}-{b.label}",
                                class: "profile-badge",
                                style: if b.color.is_empty() { String::new() } else { format!("--badge-c: {}", b.color) },
                                if !b.icon.is_empty() { "{b.icon} " }
                                "{b.label}"
                            }
                        }
                    }
                }
                if let Some(anthem) = c.anthem.clone() {
                    AnthemPlayer { key: "{id}-{pane}", anthem, autoplay: c.anthem_autoplay, pane }
                }
                if let Some(t) = track {
                    div { class: "listening profile-listening", "{activity::line(&t)}" }
                }
                if !profile.bio.is_empty() {
                    rich_text::RichBio { text: profile.bio.clone() }
                }
                if !c.links.is_empty() {
                    div { class: "profile-links",
                        for (idx, l) in c.links.iter().enumerate() {
                            a {
                                key: "{idx}-{l.url}",
                                class: "profile-link-pill",
                                href: "{l.url}",
                                target: "_blank",
                                rel: "noopener noreferrer",
                                span { "{link_icon(&l.kind, &l.url)}" }
                                span { "{l.label}" }
                            }
                        }
                    }
                }
                if profile.joined_at > 0 || profile.friends_since.is_some() {
                    div { class: "profile-facts",
                        if profile.joined_at > 0 {
                            div { Icon { name: "calendar" } span { "Membre depuis le {ui::long_day(profile.joined_at)}" } }
                        }
                        if let Some(since) = profile.friends_since {
                            div { Icon { name: "usercheck" } span { "Amis depuis le {ui::long_day(since)}" } }
                        }
                    }
                }
            }
        }
    }
}

/// What the viewer can do, by relation.
#[component]
fn ProfileActions(profile: UserProfile) -> Element {
    let ctx = use_context::<Ctx>();
    let mut busy = use_signal(|| false);
    let mut menu = use_signal(|| false);
    let mut safety = use_signal(|| false);
    let user = profile.user.clone();
    let id = user.id;
    let username = user.username.clone();
    let direct = profile.direct_id;
    let mut run = move |what: friends::Change| {
        busy.set(true);
        spawn(async move {
            friends::change(ctx, id, what).await;
            if let Ok(mut b) = busy.try_write() {
                *b = false;
            }
        });
    };
    let actions = match profile.relation {
        Relation::Me => rsx! {
            button { class: "primary", onclick: move |_| ctx.open(Screen::EditProfile), Icon { name: "edit" } "Modifier le profil" }
        },
        Relation::Friend => rsx! {
            button { class: "primary", onclick: move |_| match direct {
                    Some(conversation) => ctx.open(Screen::Chat(conversation)),
                    None => friends::open_direct(ctx, id),
                },
                Icon { name: "chat" } "Message"
            }
            button { class: "ghost", onclick: { let user = user.clone(); move |_| call(ctx, user.clone(), direct) },
                Icon { name: "phone" } "Appeler"
            }
            button { class: "ghost", onclick: move |_| safety.set(true),
                Icon { name: "lock" } "Sécurité"
            }
        },
        Relation::Incoming => rsx! {
            button { class: "primary", disabled: busy(), onclick: move |_| run(friends::Change::Accept), Icon { name: "usercheck" } "Accepter" }
            button { class: "ghost", disabled: busy(), onclick: move |_| run(friends::Change::Decline), "Refuser" }
        },
        Relation::Outgoing => rsx! {
            span { class: "pending", Icon { name: "check" } "Demande envoyée" }
            button { class: "ghost", disabled: busy(), onclick: move |_| run(friends::Change::Cancel), "Annuler" }
        },
        Relation::None => rsx! {
            button { class: "primary", disabled: busy(),
                onclick: move |_| {
                    busy.set(true);
                    let username = username.clone();
                    spawn(async move {
                        friends::send_request(ctx, username).await;
                        if let Ok(mut b) = busy.try_write() {
                            *b = false;
                        }
                    });
                },
                Icon { name: "userplus" } "Ajouter en ami"
            }
        },
    };
    rsx! {
        div { class: "profile-actions",
            {actions}
            if profile.relation != Relation::Me {
                button { class: "icon", title: "Plus", onclick: move |_| menu.set(true), Icon { name: "more" } }
            }
        }
        if menu() {
            ProfileMenu { user: user.clone(), friend: profile.relation == Relation::Friend, on_close: move |_| menu.set(false) }
        }
        if safety() {
            crate::e2ee::SafetyCodeModal { user: user.clone(), on_close: move |_| safety.set(false) }
        }
    }
}

/// "Retirer des amis" and "Bloquer", each confirmed by a second tap.
#[component]
fn ProfileMenu(user: User, friend: bool, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let id = user.id;
    let mut confirm = use_signal(|| None::<&'static str>);
    rsx! {
        div { class: "backdrop", onclick: move |_| on_close.call(()),
            div { class: "sheet", onclick: move |e| e.stop_propagation(),
                div { class: "sheet-title", Name { user: user.clone() } }
                if friend {
                    button { class: "action danger",
                        onclick: move |_| {
                            if confirm() != Some("remove") {
                                confirm.set(Some("remove"));
                                return;
                            }
                            on_close.call(());
                            spawn_forever(friends::change(ctx, id, friends::Change::Remove));
                        },
                        if confirm() == Some("remove") { "Confirmer : retirer des amis" } else { "Retirer des amis" }
                    }
                }
                button { class: "action danger",
                    onclick: move |_| {
                        if confirm() != Some("block") {
                            confirm.set(Some("block"));
                            return;
                        }
                        on_close.call(());
                        block(ctx, id);
                    },
                    if confirm() == Some("block") { "Confirmer : bloquer" } else { "Bloquer" }
                }
                button { class: "action", onclick: move |_| on_close.call(()), "Annuler" }
            }
        }
    }
}

/// The grid of photos and videos exchanged with this user (3 columns, squares).
#[component]
fn SharedPhotos(user_id: i64, #[props(default)] limit: Option<usize>) -> Element {
    let ctx = use_context::<Ctx>();
    use_hook(move || {
        spawn(load_photos(ctx, user_id, true));
        if *SCROLL_TO_PHOTOS.peek() {
            *SCROLL_TO_PHOTOS.write() = false;
            scroll_to("profile-photos");
        }
    });
    let shared = SHARED.read().clone();
    let mine = shared.user_id == user_id;
    let mut items = if mine { shared.items } else { vec![] };
    let more = mine && shared.next.is_some();
    let clipped = limit.is_some_and(|n| items.len() > n);
    if let Some(n) = limit {
        items.truncate(n);
    }
    rsx! {
        section { class: "profile-photos", id: "profile-photos",
            h3 { class: "section-title", Icon { name: "grid" } "Photos" }
            if mine && shared.loaded && items.is_empty() {
                div { class: "hint", "Aucune photo ni vidéo échangée pour l'instant." }
            }
            div { class: "photo-grid",
                for item in items {
                    {
                        let message_id = item.message_id;
                        let url = api::media_url(&item.media.id);
                        let video = is_video(&item);
                        rsx! {
                            button { key: "{message_id}", class: "photo-cell",
                                onclick: move |_| ctx.open_overlay(Overlay::Media { user_id, message_id }),
                                if video {
                                    video { src: "{url}#t=0.1", preload: "metadata", muted: true, playsinline: true }
                                    span { class: "photo-play", Icon { name: "play" } }
                                } else {
                                    img { src: "{url}", alt: "", loading: "lazy", draggable: "false" }
                                }
                            }
                        }
                    }
                }
            }
            if !mine || (shared.loading && !shared.loaded) {
                div { class: "hint", "Chargement…" }
            }
            if clipped {
                button { class: "link", onclick: move |_| { *SCROLL_TO_PHOTOS.write() = true; ctx.open(Screen::Profile(user_id)); }, "Tout voir" }
            } else if more && limit.is_none() {
                button { class: "link", disabled: shared.loading,
                    onclick: move |_| { spawn(load_photos(ctx, user_id, false)); },
                    if shared.loading { "Chargement…" } else { "Voir plus" }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Screens

/// A user's profile, full screen (`Screen::Profile`).
#[component]
pub fn ProfileScreen(user_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let (data, missing) = use_profile(user_id);
    // Shown at once from what the app knows (friends, conversations, self).
    let known = data.read().clone().or_else(|| {
        if user_id == ctx.my_id() {
            // Dressed: the frame, fonts and colours live in the sealed profile.
            return ctx.session.peek().as_ref().map(|s| placeholder(crate::e2ee::dress(&s.user), Relation::Me));
        }
        if let Some(friend) = ctx.friend(user_id) {
            return Some(placeholder(friend.user, Relation::Friend));
        }
        None
    });
    let title = known.as_ref().map(|p| p.user.display_name.clone()).unwrap_or_else(|| "Profil".into());
    let show_photos = known.as_ref().is_some_and(|p| p.relation != Relation::Me);
    rsx! {
        div { class: "screen profile-screen",
            header {
                button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                h2 { "{title}" }
            }
            div { class: "list profile-scroll", id: "profile-scroll",
                onscroll: move |_| {
                    if near_bottom("profile-scroll") {
                        spawn(load_photos(ctx, user_id, false));
                    }
                },
                if missing() && data.read().is_none() {
                    div { class: "empty", "Profil introuvable." }
                } else if let Some(profile) = known {
                    div { class: "profile-page",
                        ProfileCard { profile: profile.clone() }
                        if data.read().is_some() {
                            ProfileActions { profile: profile.clone() }
                            if profile.custom.guestbook_enabled || profile.relation == Relation::Me {
                                ProfileGuestbook {
                                    key: "{user_id}",
                                    user_id,
                                    font: card_font_var(&profile.user).unwrap_or_default(),
                                    can_post: profile.custom.guestbook_enabled
                                        && matches!(profile.relation, Relation::Me | Relation::Friend),
                                }
                            }
                            if matches!(profile.relation, Relation::Me | Relation::Friend) {
                                crate::posts::ProfilePosts { key: "posts-{user_id}", user_id }
                            }
                        }
                        if show_photos {
                            SharedPhotos { user_id }
                        }
                    }
                } else {
                    div { class: "empty", "Chargement…" }
                }
            }
        }
    }
}

/// The right pane of the desktop layout while a one-to-one conversation is open.
#[component]
pub fn ProfilePane(user_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let (data, missing) = use_profile(user_id);
    let known = data.read().clone().or_else(|| {
        let user = ctx
            .conversations
            .read()
            .iter()
            .flat_map(|c| c.members.iter())
            .find(|u| u.id == user_id)
            .cloned()?;
        Some(placeholder(user, Relation::None))
    });
    let Some(profile) = known else {
        return rsx! { div { class: "profile-pane" } };
    };
    rsx! {
        div { class: "profile-pane",
            ProfileCard { profile: profile.clone(), pane: true }
            if missing() {
                div { class: "hint pane-hint", "Ce profil n'est plus visible." }
            } else {
                div { class: "pane-buttons",
                    button { class: "ghost", onclick: move |_| ctx.open(Screen::Profile(user_id)), "Profil complet" }
                    button { class: "ghost",
                        onclick: move |_| {
                            *SCROLL_TO_PHOTOS.write() = true;
                            ctx.open(Screen::Profile(user_id));
                        },
                        Icon { name: "grid" } "Photos"
                    }
                }
                if data.read().is_some() {
                    SharedPhotos { key: "{user_id}", user_id, limit: Some(9) }
                }
            }
        }
    }
}

/// The "Profil" tab of the mobile home: own profile and the ways to everything personal.
#[component]
pub fn MyProfile() -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let (data, _) = use_profile(me);
    let requests = ctx.requests.read().incoming.len();
    let known = data
        .read()
        .clone()
        .or_else(|| ctx.session.read().as_ref().map(|s| placeholder(crate::e2ee::dress(&s.user), Relation::Me)));
    rsx! {
        div { class: "screen my-profile",
            header {
                h2 { "Profil" }
                button { class: "icon", title: "Réglages", onclick: move |_| ctx.open(Screen::Settings), Icon { name: "settings" } }
            }
            div { class: "list",
                if let Some(profile) = known {
                    ProfileCard { profile }
                }
                div { class: "menu-list",
                    button { class: "menu-item", onclick: move |_| ctx.open(Screen::EditProfile),
                        Icon { name: "edit" } span { "Modifier le profil" } Icon { name: "chevron" } }
                    button { class: "menu-item", onclick: move |_| ctx.open(Screen::Friends),
                        Icon { name: "users" } span { "Amis" }
                        if requests > 0 {
                            b { class: "badge", "{requests}" }
                        }
                        Icon { name: "chevron" } }
                    button { class: "menu-item", onclick: move |_| ctx.open(Screen::StoryArchive),
                        Icon { name: "archive" } span { "Archives des stories" } Icon { name: "chevron" } }
                    button { class: "menu-item", onclick: move |_| ctx.open(Screen::Stickers),
                        Icon { name: "sticker" } span { "Mes stickers" } Icon { name: "chevron" } }
                    button { class: "menu-item", onclick: move |_| ctx.open(Screen::Settings),
                        Icon { name: "settings" } span { "Réglages" } Icon { name: "chevron" } }
                }
                crate::posts::ProfilePosts { key: "my-posts-{me}", user_id: me }
            }
        }
    }
}

/// Guestbook / wall on a profile, in the profile's font (`font`, see `card_font_var`).
#[component]
fn ProfileGuestbook(user_id: i64, can_post: bool, #[props(default)] font: String) -> Element {
    let ctx = use_context::<Ctx>();
    let mut entries = use_signal(Vec::<GuestbookEntry>::new);
    let mut body = use_signal(String::new);
    let mut picked_sticker = use_signal(|| None::<Sticker>);
    let mut picking_sticker = use_signal(|| false);
    let mut sending = use_signal(|| false);
    let my_id = ctx.my_id();

    use_hook(move || {
        spawn(async move {
            if let Ok(mut list) = api::get::<Vec<GuestbookEntry>>(
                &ctx.token(),
                &format!("/api/users/{user_id}/guestbook"),
            )
            .await
            {
                for entry in list.iter_mut() {
                    crate::e2ee::open_entry(ctx, entry);
                }
                entries.set(list);
            }
        });
    });

    let submit = move |_| {
        if sending() {
            return;
        }
        let text = body().trim().to_string();
        let st = picked_sticker();
        if text.is_empty() && st.is_none() {
            return;
        }
        sending.set(true);
        spawn(async move {
            // E2EE: sealed with the owner's audience key (friends only).
            match crate::e2ee::post_guestbook(ctx, user_id, text, st.map(|s| s.media)).await {
                Ok(created) => {
                    body.set(String::new());
                    picked_sticker.set(None);
                    entries.write().insert(0, created);
                }
                Err(e) => ctx.notify(e),
            }
            sending.set(false);
        });
    };

    rsx! {
        div { class: ui::pick(!font.is_empty(), "profile-guestbook has-card-font", "profile-guestbook"),
            style: "{font}",
            div { class: "section-title",
                Icon { name: "note" }
                span { "Livre d'or" }
            }
            if can_post {
                div { class: "guestbook-compose",
                    input {
                        class: "field",
                        maxlength: "{limits::GUESTBOOK_CHARS}",
                        placeholder: "Laisser un mot ou un sticker sur ce mur…",
                        value: "{body}",
                        oninput: move |e| body.set(e.value()),
                    }
                    div { class: "guestbook-compose-actions",
                        button {
                            class: "icon",
                            title: "Ajouter un sticker",
                            onclick: move |_| picking_sticker.set(true),
                            Icon { name: "sticker" }
                        }
                        if let Some(st) = picked_sticker() {
                            div { class: "guestbook-sticker-chip",
                                img { src: api::media_url(&st.media.id), alt: "" }
                                button { class: "link", onclick: move |_| picked_sticker.set(None), "×" }
                            }
                        }
                        button {
                            class: "small-btn accent",
                            disabled: sending() || (body().trim().is_empty() && picked_sticker().is_none()),
                            onclick: submit,
                            if sending() { "…" } else { "Signer" }
                        }
                    }
                }
            }
            if entries().is_empty() {
                div { class: "hint", "Aucun mot pour l'instant." }
            } else {
                div { class: "guestbook-list",
                    for entry in entries() {
                        {
                            let eid = entry.id;
                            let can_del = my_id == user_id || my_id == entry.author.id;
                            rsx! {
                                div { key: "{eid}", class: "guestbook-entry",
                                    UserAvatar { user: entry.author.clone(), small: true }
                                    div { class: "guestbook-entry-body",
                                        div { class: "guestbook-entry-head",
                                            Name { user: entry.author.clone() }
                                            small { "{ui::short(entry.created_at)}" }
                                        }
                                        if !entry.body.is_empty() {
                                            p { "{entry.body}" }
                                        }
                                        if let Some(mid) = &entry.sticker_media {
                                            img { class: "guestbook-sticker", src: api::media_url(mid), alt: "Sticker" }
                                        }
                                    }
                                    if can_del {
                                        button {
                                            class: "icon",
                                            title: "Supprimer",
                                            onclick: move |_| {
                                                spawn(async move {
                                                    if api::delete(&ctx.token(), &format!("/api/users/{user_id}/guestbook/{eid}")).await.is_ok() {
                                                        entries.write().retain(|e| e.id != eid);
                                                    }
                                                });
                                            },
                                            Icon { name: "trash" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if picking_sticker() {
                stickers::StickerPicker {
                    on_pick: move |st: Sticker| {
                        picked_sticker.set(Some(st));
                        picking_sticker.set(false);
                    },
                    on_close: move |_| picking_sticker.set(false),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Viewer

/// 0.5.0: text and stickers of the messages shown by the viewer (`SharedMedia` carries
/// none), by message id: from the open conversation, else from one page of the one-to-one
/// conversation's history around the message.
static VIEWER_LAYERS: GlobalSignal<std::collections::HashMap<i64, Vec<proto::Layer>>> =
    Signal::global(std::collections::HashMap::new);

const VIEWER_MEDIA_ID: &str = "media-viewer-media";

fn viewer_direct(ctx: Ctx, user_id: i64) -> Option<i64> {
    ctx.friend(user_id).and_then(|f| f.direct_id).or_else(|| {
        ctx.conversations
            .peek()
            .iter()
            .find(|c| !c.is_group && c.members.iter().any(|m| m.id == user_id))
            .map(|c| c.id)
    })
}

/// Loads the layers of `message_id` (and its neighbours) once.
async fn viewer_load_layers(ctx: Ctx, user_id: i64, message_id: i64) {
    let Some(conversation) = viewer_direct(ctx, user_id) else { return };
    let path = format!("/api/conversations/{conversation}/messages?before={}", message_id + 1);
    let page = api::get::<Vec<proto::Message>>(&ctx.token(), &path).await.unwrap_or_default();
    let mut cache = VIEWER_LAYERS.write();
    for message in page {
        cache.insert(message.id, message.layers);
    }
    // Not in the page (deleted, or no access): never asked again.
    cache.entry(message_id).or_default();
}

/// Full-screen viewer of the photos and videos exchanged with a user (`Overlay::Media`):
/// arrows or swipe to move, Escape / back to close.
#[component]
pub fn MediaViewer(user_id: i64, message_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mut current = use_signal(|| message_id);
    let mut start = use_signal(|| None::<f64>);
    // (message id, width / height) of the media shown, for its layer box.
    let mut shape = use_signal(|| (0i64, 0.0f64));
    use_hook(|| js::focus_input("media-viewer"));
    // Layers of a message outside the open conversation come from its history.
    use_effect(move || {
        let id = current();
        let known = ctx.messages.peek().iter().any(|m| m.id == id) || VIEWER_LAYERS.peek().contains_key(&id);
        if !known {
            spawn(viewer_load_layers(ctx, user_id, id));
        }
    });
    let shared = SHARED.read().clone();
    let items = if shared.user_id == user_id { shared.items } else { vec![] };
    let index = items.iter().position(|i| i.message_id == current());
    let total = items.len();

    let mut go = move |delta: i64| {
        let (target, near_end, more) = {
            let shared = SHARED.peek();
            let Some(pos) = shared.items.iter().position(|i| i.message_id == *current.peek()) else { return };
            let target = pos as i64 + delta;
            if target < 0 || target as usize >= shared.items.len() {
                return;
            }
            let target = target as usize;
            (shared.items[target].message_id, target + 3 >= shared.items.len(), shared.next.is_some())
        };
        current.set(target);
        if near_end && more {
            spawn(load_photos(ctx, user_id, false));
        }
    };

    let item = index.map(|i| items[i].clone());
    let shown_id = current();
    let layers: Vec<proto::Layer> = ctx
        .messages
        .read()
        .iter()
        .find(|m| m.id == shown_id)
        .map(|m| m.layers.clone())
        .or_else(|| VIEWER_LAYERS.read().get(&shown_id).cloned())
        .unwrap_or_default();
    let ratio = if shape().0 == shown_id { shape().1 } else { 0.0 };
    let mut measure = move |id: i64| {
        let r = crate::decor::media_ratio(VIEWER_MEDIA_ID);
        if r > 0.0 {
            shape.set((id, r));
        }
    };
    let me = ctx.my_id();
    let sender = item.as_ref().map(|i| {
        if i.sender_id == me {
            "Vous".to_string()
        } else {
            ctx.friend(i.sender_id).map(|f| f.user.display_name).unwrap_or_default()
        }
    });
    rsx! {
        div { class: "media-viewer", id: "media-viewer", tabindex: "0",
            onkeydown: move |e| match e.key() {
                Key::ArrowLeft => go(-1),
                Key::ArrowRight => go(1),
                _ => {}
            },
            onpointerdown: move |e| start.set(Some(e.client_coordinates().x)),
            onpointerup: move |e| {
                if let Some(x) = start() {
                    let dx = e.client_coordinates().x - x;
                    if dx > 60.0 {
                        go(-1);
                    } else if dx < -60.0 {
                        go(1);
                    }
                }
                start.set(None);
            },
            div { class: "media-top",
                button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "back" } }
                div { class: "media-info",
                    if let (Some(item), Some(sender)) = (&item, &sender) {
                        b { "{sender}" }
                        span { "{ui::long_day(item.created_at)} · {ui::time(item.created_at)}" }
                    }
                }
                if let Some(i) = index {
                    span { class: "media-count", "{i + 1} / {total}" }
                }
            }
            div { class: "media-stage framed",
                if let Some(item) = item.clone() {
                    // The media box of contract 0.5.0 §5.2, with the message's layers over it.
                    div { class: "decor-fit media-fit", style: crate::decor::ratio_style(ratio),
                        div { class: "decor-box media-box",
                            if is_video(&item) {
                                video { key: "{item.message_id}", id: VIEWER_MEDIA_ID, src: api::media_url(&item.media.id),
                                    controls: true, autoplay: true, playsinline: true,
                                    onloadedmetadata: move |_| measure(shown_id) }
                            } else {
                                img { key: "{item.message_id}", id: VIEWER_MEDIA_ID, src: api::media_url(&item.media.id),
                                    alt: "", draggable: "false", onload: move |_| measure(shown_id) }
                            }
                            if ratio > 0.0 && !layers.is_empty() {
                                crate::decor::Layers { layers: layers.clone() }
                            }
                        }
                    }
                } else {
                    div { class: "hint", "Chargement…" }
                }
            }
            if index.is_some_and(|i| i > 0) {
                button { class: "media-nav prev", title: "Précédente", onclick: move |e| { e.stop_propagation(); go(-1) },
                    Icon { name: "back" } }
            }
            if index.is_some_and(|i| i + 1 < total) {
                button { class: "media-nav next", title: "Suivante", onclick: move |e| { e.stop_propagation(); go(1) },
                    Icon { name: "chevron" } }
            }
        }
    }
}
