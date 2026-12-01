//! Edit own profile (`Screen::EditProfile`): a menu of categories, each opening a focused
//! page, with the live preview beside the page (desktop) or pinned above it (phone), and one
//! "Enregistrer" for everything. The pages share the unsaved draft through [`Draft`], a
//! context of signals, so changes survive moving between categories.
//!
//! Back (header arrow, Escape, Android back) on a page returns to the menu: `Ctx::popped`
//! asks [`close_category`] first.

use super::{link_icon, profile_upload, ProfileCard, AVATAR_TYPES, BANNER_TYPES};
use crate::{
    api, fonts, js, music, stickers,
    ui::{self, Icon},
    Ctx,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::{
    limits, Profile, ProfileAnthem, ProfileBadge, ProfileCustom, ProfileLink, ProfileSticker, Relation, Sticker,
    Track, User, UserProfile, AVATAR_FRAMES, AVATAR_SHAPES, BANNER_EFFECTS, CARD_STYLES, FONTS, NAME_COLORS,
    NAME_EFFECTS, NAME_FONT_PROFILE, PARTICLE_TYPES,
};
use wasm_bindgen::JsCast;

/// The scroll container of the editor (scrolled to the top when the page changes).
const SCROLL_ID: &str = "edit-profile-scroll";
const NAME_FONT_INPUT: &str = "name-font-file";
const CARD_FONT_INPUT: &str = "card-font-file";
const ANTHEM_INPUT: &str = "profile-anthem-file";
const FONT_ACCEPT: &str = ".ttf,.otf,.woff2,font/ttf,font/otf,font/woff2";
const FONT_SAMPLE: &str = "Aa Bonjour !";

// ---------------------------------------------------------------------------------------
// Navigation between the menu and the category pages

mod designer;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Category {
    Styles,
    Identity,
    About,
    Fonts,
    Colors,
    Avatar,
    Banner,
    Anthem,
    Guestbook,
}

const CATEGORIES: [Category; 9] = [
    Category::Styles,
    Category::Identity,
    Category::About,
    Category::Fonts,
    Category::Colors,
    Category::Avatar,
    Category::Banner,
    Category::Anthem,
    Category::Guestbook,
];

impl Category {
    fn title(self) -> &'static str {
        match self {
            Category::Styles => "Styles prêts",
            Category::Identity => "Identité",
            Category::About => "À propos",
            Category::Fonts => "Polices",
            Category::Colors => "Couleurs & thème",
            Category::Avatar => "Avatar",
            Category::Banner => "Bannière & effets",
            Category::Anthem => "Hymne",
            Category::Guestbook => "Livre d'or",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Category::Styles => "sparkles",
            Category::Identity => "user",
            Category::About => "info",
            Category::Fonts => "text",
            Category::Colors => "droplet",
            Category::Avatar => "frame",
            Category::Banner => "sparkles",
            Category::Anthem => "music",
            Category::Guestbook => "note",
        }
    }
}

/// A picker sheet opened from a page. Rendered outside the scroll container, whose
/// container query would otherwise become the containing block of the fixed backdrop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker {
    Track,
    Sticker,
}

/// The open category page, none for the menu.
static OPEN: GlobalSignal<Option<Category>> = Signal::global(|| None);
static PICKER: GlobalSignal<Option<Picker>> = Signal::global(|| None);

/// Back was pressed on the edit screen: closes the open picker, else the open category.
/// False when the menu was showing, so the screen itself should be left.
pub fn close_category() -> bool {
    if PICKER.peek().is_some() {
        *PICKER.write() = None;
        return true;
    }
    if OPEN.peek().is_some() {
        show(None);
        return true;
    }
    false
}

fn show(category: Option<Category>) {
    *PICKER.write() = None;
    *OPEN.write() = category;
    if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(SCROLL_ID)) {
        el.set_scroll_top(0);
    }
}

// ---------------------------------------------------------------------------------------
// Draft

/// Every unsaved value of the editor, shared by the pages as a context.
#[derive(Clone, Copy)]
struct Draft {
    name: Signal<String>,
    bio: Signal<String>,
    name_font: Signal<String>,
    name_color: Signal<String>,
    name_font_media: Signal<Option<String>>,
    drop_name_font_media: Signal<bool>,
    card_font: Signal<String>,
    card_font_media: Signal<Option<String>>,
    drop_card_font_media: Signal<bool>,
    custom: Signal<ProfileCustom>,
    /// The saved photo and banner, and the replacements picked in the editor.
    saved_avatar: Signal<Option<String>>,
    new_avatar: Signal<Option<String>>,
    drop_avatar: Signal<bool>,
    saved_banner: Signal<Option<String>>,
    new_banner: Signal<Option<String>>,
    drop_banner: Signal<bool>,
    joined: Signal<i64>,
    /// What is uploading: "avatar", "banner", "name-font", "card-font" or "anthem".
    uploading: Signal<Option<&'static str>>,
    /// The banner sticker being moved.
    selected_sticker: Signal<Option<usize>>,
}

impl Draft {
    fn shown_avatar(&self) -> Option<String> {
        self.new_avatar.cloned().or_else(|| if self.drop_avatar.cloned() { None } else { self.saved_avatar.cloned() })
    }

    fn shown_banner(&self) -> Option<String> {
        self.new_banner.cloned().or_else(|| if self.drop_banner.cloned() { None } else { self.saved_banner.cloned() })
    }

    fn shown_name_font_media(&self) -> Option<String> {
        if self.drop_name_font_media.cloned() { None } else { self.name_font_media.cloned() }
    }

    fn shown_card_font_media(&self) -> Option<String> {
        if self.drop_card_font_media.cloned() { None } else { self.card_font_media.cloned() }
    }

    /// CSS font-family of the draft's profile font (uploaded wins), none for the system font.
    fn card_family(&self) -> Option<String> {
        if let Some(id) = self.shown_card_font_media() {
            fonts::ensure_profile_font(&id);
            return Some(format!("'{}'", fonts::profile_font_family(&id)));
        }
        bundled_family(&self.card_font.read())
    }
}

/// Writes a signal that may already be gone (an upload finishing after the screen closed).
fn put<T: 'static>(mut signal: Signal<T>, value: T) {
    if let Ok(mut w) = signal.try_write() {
        *w = value;
    }
}

fn bundled_family(id: &str) -> Option<String> {
    FONTS.iter().find(|f| f.id == id).map(|f| format!("'GC {}'", f.name))
}

fn font_name(id: &str) -> &'static str {
    FONTS.iter().find(|f| f.id == id).map(|f| f.name).unwrap_or("Système")
}

// ---------------------------------------------------------------------------------------
// Uploads (they outlive the page that started them, so they run with `spawn_forever`)

fn pick_image(ctx: Ctx, d: Draft, kind: &'static str) {
    let (input, max, types, error) = if kind == "avatar" {
        ("avatar-file", limits::AVATAR_BYTES, AVATAR_TYPES, "Choisissez une image JPEG, PNG, WebP ou GIF de 100 Mo au plus.")
    } else {
        ("banner-file", limits::BANNER_BYTES, BANNER_TYPES, "Choisissez une bannière JPEG, PNG, WebP ou GIF de 100 Mo au plus.")
    };
    put(d.uploading, Some(kind));
    spawn_forever(async move {
        // The photo stays public; the banner is part of the sealed profile.
        let result = profile_upload(input, max as f64, types, error, kind == "banner").await;
        put(d.uploading, None);
        match result {
            Ok(value) => {
                let Some(id) = value.as_string().filter(|s| !s.is_empty()) else { return };
                if kind == "avatar" {
                    put(d.new_avatar, Some(id));
                    put(d.drop_avatar, false);
                } else {
                    put(d.new_banner, Some(id));
                    put(d.drop_banner, false);
                }
            }
            Err(e) => ctx.notify(e.as_string().unwrap_or_else(|| "Échec de l'envoi.".into())),
        }
    });
}

/// The file picked in a file input, which is then cleared so the same file can be picked again.
fn chosen_file(input_id: &str) -> Option<web_sys::File> {
    let el = web_sys::window()?.document()?.get_element_by_id(input_id)?;
    let input = el.dyn_into::<web_sys::HtmlInputElement>().ok()?;
    let file = input.files()?.get(0);
    input.set_value("");
    file
}

/// Uploads a `.ttf`/`.otf`/`.woff2` for the profile card (`card`) or the display name.
fn upload_font(ctx: Ctx, d: Draft, card: bool) {
    let Some(file) = chosen_file(if card { CARD_FONT_INPUT } else { NAME_FONT_INPUT }) else { return };
    put(d.uploading, Some(if card { "card-font" } else { "name-font" }));
    spawn_forever(async move {
        let result = encrypted_font(ctx, &file).await;
        put(d.uploading, None);
        match result {
            Ok(id) => {
                fonts::ensure_profile_font(&id);
                if card {
                    put(d.card_font_media, Some(id));
                    put(d.drop_card_font_media, false);
                    ctx.notify("Police du profil importée !");
                } else {
                    put(d.name_font_media, Some(id));
                    put(d.drop_name_font_media, false);
                    ctx.notify("Police du nom importée !");
                }
            }
            Err(err) => ctx.notify(err),
        }
    });
}

fn upload_anthem(ctx: Ctx, d: Draft) {
    let Some(file) = chosen_file(ANTHEM_INPUT) else { return };
    put(d.uploading, Some("anthem"));
    spawn_forever(async move {
        let result = encrypted_anthem(ctx, &file).await;
        put(d.uploading, None);
        match result {
            Ok(media_id) => {
                let name = file.name();
                let title = name.trim_end_matches(".mp3").trim_end_matches(".MP3").to_string();
                let mut custom = d.custom;
                if let Ok(mut c) = custom.try_write() {
                    c.anthem = Some(ProfileAnthem::Audio {
                        media_id,
                        title: if title.is_empty() { "Hymne MP3".into() } else { title },
                        artist: "Audio importé".into(),
                        start: 0,
                    });
                }
                ctx.notify("Hymne MP3 importé !");
            }
            Err(err) => ctx.notify(err),
        }
    });
}

/// Checks a picked font and uploads it encrypted (it belongs to the sealed profile).
async fn encrypted_font(ctx: Ctx, file: &web_sys::File) -> Result<String, String> {
    if file.size() > limits::FONT_BYTES as f64 {
        return Err("Police trop volumineuse (100 Mo max).".into());
    }
    let bytes = crate::local_store::read_file_bytes(file).await?;
    let mime = fonts::detect_font_mime(&bytes)
        .ok_or_else(|| "Format de police invalide (.ttf, .otf ou .woff2 requis).".to_string())?;
    let stored = crate::e2ee::upload_bytes(ctx, &bytes, mime.into(), file.name()).await?;
    Ok(stored.media().id)
}

/// Checks a picked MP3 and uploads it encrypted.
async fn encrypted_anthem(ctx: Ctx, file: &web_sys::File) -> Result<String, String> {
    if file.size() > limits::ANTHEM_BYTES as f64 {
        return Err("Fichier audio trop volumineux (100 Mo max).".into());
    }
    let bytes = crate::local_store::read_file_bytes(file).await?;
    let mp3 = bytes.starts_with(b"ID3") || (bytes.len() > 1 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0);
    if !mp3 {
        return Err("Choisissez un fichier MP3.".into());
    }
    let stored = crate::e2ee::upload_bytes(ctx, &bytes, "audio/mpeg".into(), file.name()).await?;
    Ok(stored.media().id)
}

// ---------------------------------------------------------------------------------------
// Labels and summaries

fn effect_label(id: &str) -> &'static str {
    match id {
        "" => "Aucun",
        "gradient" => "Dégradé",
        "shimmer" => "Reflet",
        "neon" => "Néon",
        "rainbow" => "Arc-en-ciel",
        "glitch" => "Glitch",
        "fire" => "Feu",
        "wave" => "Vague",
        "aurora" => "Aurore",
        "chrome" => "Chrome",
        _ => "Effet",
    }
}

fn frame_label(id: &str) -> &'static str {
    match id {
        "" => "Aucun",
        "neon-spin" => "Néon rotatif",
        "rainbow" => "Arc-en-ciel",
        "fire" => "Flamme",
        "glitch" => "Glitch",
        "sparkle" => "Étincelles",
        "pixel" => "Pixel",
        "cyber" => "Cyber",
        "gold" => "Or",
        "aurora" => "Aurore",
        "ice" => "Glace",
        "love" => "Cœur",
        "galaxy" => "Galaxie",
        "custom" => "✎ Perso",
        _ => "Cadre",
    }
}

fn shape_label(id: &str) -> &'static str {
    match id {
        "squircle" => "Squircle",
        "hexagon" => "Hexagone",
        "diamond" => "Losange",
        "star" => "Étoile",
        _ => "Cercle",
    }
}

fn particle_label(id: &str) -> &'static str {
    match id {
        "" => "Aucune",
        "snow" => "Neige",
        "embers" => "Braises",
        "stars" => "Étoiles",
        "matrix" => "Matrix",
        "sakura" => "Sakura",
        "confetti" => "Confettis",
        "sparkles" => "Paillettes",
        "hearts" => "Cœurs",
        "bubbles" => "Bulles",
        "fireflies" => "Lucioles",
        "rain" => "Pluie",
        "custom" => "✎ Perso",
        _ => "Effet",
    }
}

fn card_style_label(id: &str) -> &'static str {
    match id {
        "glass" => "Verre",
        "crt" => "CRT",
        "retro90s" => "Rétro 90s",
        "brutalist" => "Brutaliste",
        "wireframe" => "Néon filaire",
        _ => "Standard",
    }
}

fn banner_fx_label(id: &str) -> &'static str {
    match id {
        "fade" => "Fondu",
        "blur" => "Flou",
        "scanlines" => "Scanlines",
        "tilt" => "3D",
        "duotone" => "Duotone",
        _ => "Normal",
    }
}

/// "3 badges", "1 lien".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n > 1 { many } else { one })
}

fn join(parts: Vec<String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// One line of the current values of a category, for the menu.
fn summary(category: Category, d: &Draft) -> String {
    let c = d.custom.read();
    match category {
        Category::Styles => format!("{} looks en un geste, ou les vôtres", designer::PRESETS.len()),
        Category::Identity => {
            let media = match (d.shown_avatar().is_some(), d.shown_banner().is_some()) {
                (true, true) => "photo et bannière",
                (true, false) => "photo",
                (false, true) => "bannière",
                (false, false) => "sans photo",
            };
            join(vec![d.name.read().trim().to_string(), c.pronouns.clone(), media.into()])
        }
        Category::About => {
            let status: String = format!("{} {}", c.status_emoji, c.status_text).trim().chars().take(28).collect();
            let mut parts = vec![status];
            if !d.bio.read().trim().is_empty() {
                parts.push("bio".into());
            }
            if !c.badges.is_empty() {
                parts.push(count(c.badges.len(), "badge", "badges"));
            }
            if !c.links.is_empty() {
                parts.push(count(c.links.len(), "lien", "liens"));
            }
            let line = join(parts);
            if line.is_empty() { "Statut, bio, badges et liens".into() } else { line }
        }
        Category::Fonts => {
            let card = if d.shown_card_font_media().is_some() { "importée" } else { font_name(&d.card_font.read()) };
            let name_font = d.name_font.read();
            let name = if *name_font == NAME_FONT_PROFILE {
                "identique au profil"
            } else if d.shown_name_font_media().is_some() {
                "importée"
            } else {
                font_name(&name_font)
            };
            format!("Profil : {card} · Nom : {name}")
        }
        Category::Colors => {
            let effect = if c.name_effect.is_empty() { "Sans effet" } else { effect_label(&c.name_effect) };
            let mut parts = vec![effect.to_string(), card_style_label(&c.card_style).to_string()];
            if !c.card_bg.is_empty() {
                parts.push("couleurs perso".into());
            }
            join(parts)
        }
        Category::Avatar => {
            let frame = if c.avatar_frame.is_empty() {
                "Sans cadre".to_string()
            } else {
                format!("Cadre {}", frame_label(&c.avatar_frame).to_lowercase())
            };
            join(vec![frame, shape_label(&c.avatar_shape).into()])
        }
        Category::Banner => {
            let fx = format!("Bannière {}", banner_fx_label(&c.banner_effect).to_lowercase());
            let particles = if c.particles.is_empty() { "sans particules".to_string() } else { particle_label(&c.particles).to_string() };
            let stickers = if c.stickers.is_empty() { String::new() } else { count(c.stickers.len(), "sticker", "stickers") };
            join(vec![fx, particles, stickers])
        }
        Category::Anthem => match &c.anthem {
            Some(ProfileAnthem::Track { track, .. }) => join(vec![track.title.clone(), track.artist.clone()]),
            Some(ProfileAnthem::Audio { title, .. }) => title.clone(),
            None => "Aucun hymne".into(),
        },
        Category::Guestbook => (if c.guestbook_enabled { "Activé" } else { "Désactivé" }).into(),
    }
}

// ---------------------------------------------------------------------------------------
// Screen

/// Fills the draft from the saved profile: the sealed one when there is one (opened from
/// what the server sends, not from the cache), else the old plaintext fields. Returns the
/// sealed blob and its version, which the save checks and builds on.
async fn load_draft(ctx: Ctx, d: Draft) -> Result<(Option<String>, u64), String> {
    let me = ctx.my_id();
    let mut profile = api::get::<UserProfile>(&ctx.token(), &format!("/api/users/{me}")).await.map_err(|e| {
        if e.status == 401 {
            ctx.fail(e.clone());
        }
        e.message
    })?;
    let blob = profile.sealed.clone();
    let sealed = crate::e2ee::open_own(ctx, blob.as_deref())?;
    // Also refreshes the cache that names, avatars and the profile page read.
    crate::e2ee::dress_profile(ctx, &mut profile);
    put(d.joined, profile.joined_at);
    let rev = match sealed {
        Some(s) => {
            put(d.bio, s.bio);
            put(d.saved_banner, s.banner);
            put(d.custom, s.custom);
            put(d.name_font, s.name_font);
            put(d.name_color, s.name_color);
            put(d.name_font_media, s.name_font_media);
            put(d.card_font, s.profile_font);
            put(d.card_font_media, s.profile_font_media);
            s.rev
        }
        None => {
            put(d.bio, profile.bio);
            put(d.saved_banner, profile.banner);
            put(d.custom, profile.custom);
            put(d.name_font, profile.user.name_font);
            put(d.name_color, profile.user.name_color);
            put(d.name_font_media, profile.user.name_font_media);
            put(d.card_font, profile.user.profile_font);
            put(d.card_font_media, profile.user.profile_font_media);
            0
        }
    };
    Ok((blob, rev))
}

/// Edit own profile (`Screen::EditProfile`).
#[component]
pub fn EditProfile() -> Element {
    let ctx = use_context::<Ctx>();
    let Some(user) = ctx.session.read().as_ref().map(|s| s.user.clone()) else { return rsx! {} };
    // Fonts, colours and frame come from the sealed profile.
    let user = crate::e2ee::dress(&user);
    let draft = use_hook(|| Draft {
        name: Signal::new(user.display_name.clone()),
        bio: Signal::new(String::new()),
        name_font: Signal::new(user.name_font.clone()),
        name_color: Signal::new(user.name_color.clone()),
        name_font_media: Signal::new(user.name_font_media.clone()),
        drop_name_font_media: Signal::new(false),
        card_font: Signal::new(user.profile_font.clone()),
        card_font_media: Signal::new(user.profile_font_media.clone()),
        drop_card_font_media: Signal::new(false),
        custom: Signal::new(ProfileCustom::default()),
        saved_avatar: Signal::new(user.avatar.clone()),
        new_avatar: Signal::new(None),
        drop_avatar: Signal::new(false),
        saved_banner: Signal::new(None),
        new_banner: Signal::new(None),
        drop_banner: Signal::new(false),
        joined: Signal::new(0),
        uploading: Signal::new(None),
        selected_sticker: Signal::new(None),
    });
    use_context_provider(|| draft);
    let mut saving = use_signal(|| false);
    let mut preview_open = use_signal(|| true);
    // A later visit starts on the menu.
    use_drop(|| {
        *PICKER.write() = None;
        *OPEN.write() = None;
    });

    // 0.8.4: nothing can be edited or saved before the saved profile is in the draft.
    // Saving earlier wrote an empty look over the real one (slow network, or a device that
    // could not open the sealed profile yet), and a late load wiped edits already made.
    let mut load = use_signal(|| None::<Result<(), String>>);
    // The sealed profile the draft started from (blob as the server sent it, and version).
    let base = use_signal(|| (None::<String>, 0u64));
    use_hook(move || {
        spawn_forever(async move {
            let result = load_draft(ctx, draft).await.map(|b| put(base, b));
            put(load, Some(result));
        });
    });

    let d = draft;
    let loaded = matches!(*load.read(), Some(Ok(())));
    let open = *OPEN.read();
    let picker = *PICKER.read();
    let c = d.custom.cloned();
    let name = d.name.cloned();
    let bio = d.bio.cloned();
    let bio_ok = bio.trim().chars().count() <= limits::BIO_CHARS && bio.trim().lines().count() <= limits::BIO_LINES;
    let name_ok = (1..=40).contains(&name.trim().chars().count());
    let can_save = loaded && !saving() && d.uploading.read().is_none() && bio_ok && name_ok;

    let preview_user = User {
        display_name: if name.trim().is_empty() { user.display_name.clone() } else { name.trim().to_string() },
        avatar: d.shown_avatar(),
        avatar_still: None,
        name_font: d.name_font.cloned(),
        name_color: d.name_color.cloned(),
        name_font_media: d.shown_name_font_media(),
        profile_font: d.card_font.cloned(),
        profile_font_media: d.shown_card_font_media(),
        name_effect: c.name_effect.clone(),
        name_color_2: c.name_color_2.clone(),
        avatar_frame: c.avatar_frame.clone(),
        avatar_frame_color: c.avatar_frame_color.clone(),
        avatar_frame_custom: c.custom_frame.clone().filter(|_| c.avatar_frame == "custom"),
        avatar_shape: c.avatar_shape.clone(),
        status_emoji: c.status_emoji.clone(),
        ..user.clone()
    };
    let preview = UserProfile {
        user: preview_user,
        bio: bio.trim().to_string(),
        banner: d.shown_banner(),
        relation: Relation::Me,
        joined_at: d.joined.cloned(),
        custom: c,
        ..Default::default()
    };

    let save = move |_| {
        if *saving.peek() || d.uploading.peek().is_some() || !matches!(*load.peek(), Some(Ok(()))) {
            return;
        }
        let mut custom = d.custom.cloned();
        if let Err(e) = custom.validate() {
            ctx.notify(e);
            return;
        }
        saving.set(true);
        // Public: the display name and the photo, sent only when they changed (each save
        // used to cost two requests of the same hourly allowance). Everything else is
        // sealed for friends.
        let name = d.name.cloned().trim().to_string();
        let new_avatar = d.new_avatar.cloned();
        let remove_avatar = d.drop_avatar.cloned() && new_avatar.is_none();
        let saved_name = ctx.session.peek().as_ref().map(|s| s.user.display_name.clone()).unwrap_or_default();
        let public = (name != saved_name || new_avatar.is_some() || remove_avatar).then(|| Profile {
            display_name: name,
            avatar_id: new_avatar,
            remove_avatar,
            ..Default::default()
        });
        let (base_blob, base_rev) = base.cloned();
        let sealed = crate::e2ee::SealedProfile {
            bio: d.bio.cloned().trim().to_string(),
            banner: d.shown_banner(),
            name_font: d.name_font.cloned(),
            name_color: d.name_color.cloned().to_lowercase(),
            name_font_media: d.shown_name_font_media(),
            profile_font: d.card_font.cloned(),
            profile_font_media: d.shown_card_font_media(),
            custom,
            files: vec![],
            rev: base_rev,
        };
        spawn_forever(async move {
            let result = async {
                let fail = |e: api::Failure| {
                    if e.status == 401 {
                        ctx.fail(e.clone());
                    }
                    e.message
                };
                // Changed on another device since this editor opened: say so once instead
                // of silently replacing it. Saving again keeps this draft.
                let me = ctx.my_id();
                let now = api::get::<UserProfile>(&ctx.token(), &format!("/api/users/{me}")).await.map_err(fail)?;
                if now.sealed != base_blob {
                    let rev = crate::e2ee::open_own(ctx, now.sealed.as_deref()).ok().flatten().map_or(0, |p| p.rev);
                    put(base, (now.sealed, rev.max(base_rev)));
                    return Err("Votre profil a changé sur un autre appareil depuis l'ouverture de l'éditeur. \
                                Enregistrez encore pour le remplacer par celui-ci, ou revenez en arrière pour voir l'autre."
                        .to_string());
                }
                crate::e2ee::save_profile(ctx, sealed).await?;
                if let Some(public) = public {
                    let user = api::put::<_, User>(&ctx.token(), "/api/me", &public).await.map_err(fail)?;
                    ctx.set_user(user);
                }
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {
                    ctx.notify("Profil enregistré.");
                    // Leave the screen, not just the open category.
                    *PICKER.write() = None;
                    *OPEN.write() = None;
                    ctx.back();
                }
                Err(e) => ctx.notify(e),
            }
            put(saving, false);
        });
    };

    let title = open.map(Category::title).unwrap_or("Modifier le profil");
    let preview_cls = match (open.is_some(), preview_open()) {
        (false, _) => "edit-preview",
        (true, true) => "edit-preview pinned",
        (true, false) => "edit-preview pinned collapsed",
    };
    let page = match (load.read().clone(), open) {
        (None, _) => rsx! { div { class: "empty", "Chargement du profil…" } },
        (Some(Err(e)), _) => rsx! {
            div { class: "empty",
                p { "{e}" }
                button { class: "ghost",
                    onclick: move |_| {
                        load.set(None);
                        spawn_forever(async move {
                            let result = load_draft(ctx, d).await.map(|b| put(base, b));
                            put(load, Some(result));
                        });
                    },
                    "Réessayer"
                }
            }
        },
        (Some(Ok(())), None) => rsx! { CategoryMenu {} },
        (Some(Ok(())), Some(category)) => {
            let body = match category {
                Category::Styles => rsx! { designer::StylesPage {} },
                Category::Identity => rsx! { IdentityPage {} },
                Category::About => rsx! { AboutPage {} },
                Category::Fonts => rsx! { FontsPage {} },
                Category::Colors => rsx! { ColorsPage {} },
                Category::Avatar => rsx! { AvatarPage {} },
                Category::Banner => rsx! { BannerPage {} },
                Category::Anthem => rsx! { AnthemPage {} },
                Category::Guestbook => rsx! { GuestbookPage {} },
            };
            rsx! {
                div { key: "{category:?}", class: "edit-page", {body} }
            }
        }
    };

    rsx! {
        div { class: "screen edit-profile",
            header {
                button { class: "icon", title: if open.is_some() { "Toutes les catégories" } else { "Retour" },
                    onclick: move |_| if OPEN.peek().is_some() { show(None) } else { ctx.back() },
                    Icon { name: "back" }
                }
                h2 { "{title}" }
                button { class: "primary header-save", disabled: !can_save, onclick: save,
                    if saving() { "Enregistrement…" } else { "Enregistrer" }
                }
            }
            input { id: "avatar-file", class: "hidden", r#type: "file", accept: AVATAR_TYPES, onchange: move |_| pick_image(ctx, d, "avatar") }
            input { id: "banner-file", class: "hidden", r#type: "file", accept: BANNER_TYPES, onchange: move |_| pick_image(ctx, d, "banner") }
            div { class: "list edit-body", id: SCROLL_ID,
                div { class: ui::pick(open.is_some(), "edit-layout on-page", "edit-layout"),
                    div { class: preview_cls,
                        div { class: "edit-preview-head",
                            span { class: "setting-label", "Aperçu en direct" }
                            if open.is_some() {
                                button { class: "link preview-toggle", aria_expanded: "{preview_open}",
                                    onclick: move |_| {
                                        let v = !*preview_open.peek();
                                        preview_open.set(v);
                                    },
                                    if preview_open() { "Masquer" } else { "Afficher" }
                                }
                            }
                        }
                        div { class: "edit-preview-frame",
                            ProfileCard { profile: preview, pane: true }
                        }
                    }
                    div { class: "edit-main",
                        {page}
                        button { class: "primary edit-save", disabled: !can_save, onclick: save,
                            if saving() { "Enregistrement…" } else { "Enregistrer" }
                        }
                    }
                }
            }
            if open == Some(Category::Anthem) && picker == Some(Picker::Track) {
                music::TrackPicker {
                    on_pick: move |t: Track| {
                        *PICKER.write() = None;
                        let start = if t.duration > 60 { 30 } else { 0 };
                        let mut custom = d.custom;
                        custom.write().anthem = Some(ProfileAnthem::Track { track: t, start });
                    },
                    on_close: move |_| *PICKER.write() = None,
                }
            }
            if open == Some(Category::Banner) && picker == Some(Picker::Sticker) {
                stickers::StickerPicker {
                    on_pick: move |st: Sticker| {
                        *PICKER.write() = None;
                        let (mut custom, mut selected) = (d.custom, d.selected_sticker);
                        let mut w = custom.write();
                        if w.stickers.len() < limits::PROFILE_STICKERS {
                            let idx = w.stickers.len();
                            let x = 0.18 + ((idx % 4) as f32) * 0.21;
                            let y = 0.35 + ((idx / 4) as f32) * 0.24;
                            w.stickers.push(ProfileSticker {
                                media_id: st.media.id,
                                x: x.min(0.9),
                                y: y.min(0.9),
                                scale: 1.0,
                                rotation: if idx % 2 == 0 { -8.0 } else { 8.0 },
                            });
                            selected.set(Some(idx));
                        }
                    },
                    on_close: move |_| *PICKER.write() = None,
                }
            }
        }
    }
}

/// The list of categories, each with a line of its current values.
#[component]
fn CategoryMenu() -> Element {
    let d = use_context::<Draft>();
    rsx! {
        p { class: "hint edit-intro", "Choisissez quoi personnaliser. Vos changements restent en attente d'une catégorie à l'autre, jusqu'à « Enregistrer »." }
        nav { class: "edit-cats", aria_label: "Catégories",
            for category in CATEGORIES {
                button { key: "{category:?}", class: "edit-cat", onclick: move |_| show(Some(category)),
                    span { class: "edit-cat-icon", Icon { name: category.icon() } }
                    span { class: "edit-cat-text",
                        span { class: "edit-cat-title", "{category.title()}" }
                        span { class: "edit-cat-summary", "{summary(category, &d)}" }
                    }
                    Icon { name: "chevron" }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Pages

/// Photo, banner, display name and pronouns.
#[component]
fn IdentityPage() -> Element {
    let mut d = use_context::<Draft>();
    let avatar = d.shown_avatar();
    let banner = d.shown_banner();
    let up = *d.uploading.read();
    let name_ok = (1..=40).contains(&d.name.read().trim().chars().count());
    let pronouns = d.custom.read().pronouns.clone();
    rsx! {
        section { class: "edit-section",
            h3 { "Photo de profil" }
            div { class: "media-pick",
                div { class: "media-thumb avatar-thumb",
                    if let Some(id) = &avatar {
                        img { src: api::media_url(id), alt: "", draggable: "false" }
                    } else {
                        Icon { name: "user" }
                    }
                }
                div { class: "media-pick-actions",
                    button { class: "ghost", disabled: up.is_some(), onclick: move |_| js::pick_file("avatar-file"),
                        if up == Some("avatar") { "Envoi…" } else if avatar.is_some() { "Changer" } else { "Choisir une photo" }
                    }
                    if avatar.is_some() {
                        button { class: "link", onclick: move |_| { d.new_avatar.set(None); d.drop_avatar.set(true); }, "Retirer" }
                    }
                }
            }
            p { class: "hint", "JPEG, PNG, WebP ou GIF animé, 100 Mo au plus." }
        }
        section { class: "edit-section",
            h3 { "Bannière" }
            div { class: "media-pick",
                div { class: "media-thumb banner-thumb",
                    if let Some(id) = &banner {
                        img { src: api::media_url(id), alt: "", draggable: "false" }
                    } else {
                        Icon { name: "image" }
                    }
                }
                div { class: "media-pick-actions",
                    button { class: "ghost", disabled: up.is_some(), onclick: move |_| js::pick_file("banner-file"),
                        if up == Some("banner") { "Envoi…" } else if banner.is_some() { "Changer" } else { "Choisir une bannière" }
                    }
                    if banner.is_some() {
                        button { class: "link", onclick: move |_| { d.new_banner.set(None); d.drop_banner.set(true); }, "Retirer" }
                    }
                }
            }
            p { class: "hint", "Format 3:1 conseillé, JPEG, PNG, WebP ou GIF animé, 100 Mo au plus." }
        }
        section { class: "edit-section",
            label { class: "edit-field",
                span { "Nom affiché" }
                input { class: "field", maxlength: "40", placeholder: "Nom affiché", value: "{d.name}",
                    oninput: move |e| d.name.set(e.value()) }
            }
            if !name_ok {
                div { class: "field-error", "Nom affiché : 1 à 40 caractères." }
            }
            label { class: "edit-field",
                span { "Pronoms" }
                input { class: "field", maxlength: "24", placeholder: "ex. il/lui, elle, iel", value: "{pronouns}",
                    oninput: move |e| d.custom.write().pronouns = e.value() }
            }
        }
    }
}

const PRESET_BADGES: [(&str, &str, &str); 4] =
    [("🎮", "Gamer", "#6c4cf1"), ("🎵", "Mélomane", "#ec4899"), ("🌙", "Noctambule", "#3b82f6"), ("⚡", "Dev", "#f59e0b")];

/// Status and mood, bio, badges and links.
#[component]
fn AboutPage() -> Element {
    let ctx = use_context::<Ctx>();
    let mut d = use_context::<Draft>();
    let mut badge_icon = use_signal(String::new);
    let mut badge_label = use_signal(String::new);
    let mut badge_color = use_signal(|| "#6c4cf1".to_string());
    let mut link_label = use_signal(String::new);
    let mut link_url = use_signal(String::new);
    let c = d.custom.cloned();
    let bio = d.bio.cloned();
    let bio_chars = bio.trim().chars().count();
    let bio_lines = bio.trim().lines().count();
    let bio_ok = bio_chars <= limits::BIO_CHARS && bio_lines <= limits::BIO_LINES;
    let badges_full = c.badges.len() >= limits::PROFILE_BADGES;
    rsx! {
        section { class: "edit-section",
            h3 { "Statut & humeur" }
            div { class: "edit-row-grid status-grid",
                input { class: "field emoji-in", maxlength: "8", placeholder: "😎", value: "{c.status_emoji}", aria_label: "Emoji d'humeur",
                    oninput: move |e| d.custom.write().status_emoji = e.value() }
                input { class: "field", maxlength: "60", placeholder: "Votre humeur ou activité du moment…", value: "{c.status_text}",
                    oninput: move |e| d.custom.write().status_text = e.value() }
            }
        }
        section { class: "edit-section",
            h3 { "Bio" }
            textarea { class: "field bio-field", rows: "4", placeholder: "Quelques mots sur vous…", value: "{bio}",
                oninput: move |e| d.bio.set(e.value()) }
            div { class: "edit-row spread",
                span { class: "hint small", "**gras**, *italique*, `code`, ~~barré~~, liens https://" }
                span { class: if bio_ok { "counter" } else { "counter over" },
                    "{bio_chars} / {limits::BIO_CHARS}"
                    if bio_lines > limits::BIO_LINES { " · {limits::BIO_LINES} lignes au plus" }
                }
            }
        }
        section { class: "edit-section",
            div { class: "edit-section-head",
                h3 { "Badges" }
                span { class: "counter", "{c.badges.len()} / {limits::PROFILE_BADGES}" }
            }
            if !c.badges.is_empty() {
                div { class: "edit-chips",
                    for (idx, b) in c.badges.iter().enumerate() {
                        span { key: "{idx}-{b.label}", class: "edit-chip",
                            style: if b.color.is_empty() { String::new() } else { format!("--badge-c: {}", b.color) },
                            "{b.icon} {b.label}"
                            button { class: "edit-chip-x", title: "Retirer ce badge",
                                onclick: move |_| {
                                    let mut w = d.custom.write();
                                    if idx < w.badges.len() {
                                        w.badges.remove(idx);
                                    }
                                },
                                "×"
                            }
                        }
                    }
                }
            }
            if !badges_full {
                div { class: "fx-pills",
                    for (icon, lbl, col) in PRESET_BADGES {
                        button { key: "{lbl}", class: "filter-chip",
                            onclick: move |_| {
                                let mut w = d.custom.write();
                                if w.badges.len() < limits::PROFILE_BADGES {
                                    w.badges.push(ProfileBadge { icon: icon.into(), label: lbl.into(), color: col.into() });
                                }
                            },
                            "+ {icon} {lbl}"
                        }
                    }
                }
                details { class: "more-options",
                    summary { "Créer un badge perso" }
                    div { class: "more-body edit-row",
                        input { class: "field emoji-in", maxlength: "8", placeholder: "✨", value: "{badge_icon}", aria_label: "Emoji du badge",
                            oninput: move |e| badge_icon.set(e.value()) }
                        input { class: "field flex1", maxlength: "24", placeholder: "Texte du badge", value: "{badge_label}",
                            oninput: move |e| badge_label.set(e.value()) }
                        input { class: "mini-color", r#type: "color", value: "{badge_color}", title: "Couleur du badge",
                            oninput: move |e| badge_color.set(e.value()) }
                        button { class: "small-btn accent",
                            onclick: move |_| {
                                let label = badge_label.peek().trim().to_string();
                                if label.is_empty() {
                                    return;
                                }
                                let mut w = d.custom.write();
                                if w.badges.len() < limits::PROFILE_BADGES {
                                    w.badges.push(ProfileBadge {
                                        icon: badge_icon.peek().trim().to_string(),
                                        label,
                                        color: badge_color.peek().clone(),
                                    });
                                }
                                badge_icon.set(String::new());
                                badge_label.set(String::new());
                            },
                            "Ajouter"
                        }
                    }
                }
            }
        }
        section { class: "edit-section",
            div { class: "edit-section-head",
                h3 { "Liens" }
                span { class: "counter", "{c.links.len()} / {limits::PROFILE_LINKS}" }
            }
            for (idx, l) in c.links.iter().enumerate() {
                div { key: "{idx}-{l.url}", class: "custom-asset-row",
                    span { class: "asset-name", "{link_icon(&l.kind, &l.url)} {l.label} — {l.url}" }
                    button { class: "link",
                        onclick: move |_| {
                            let mut w = d.custom.write();
                            if idx < w.links.len() {
                                w.links.remove(idx);
                            }
                        },
                        "Supprimer"
                    }
                }
            }
            if c.links.len() < limits::PROFILE_LINKS {
                div { class: "edit-row",
                    input { class: "field flex1", maxlength: "32", placeholder: "Nom (ex. GitHub)", value: "{link_label}",
                        oninput: move |e| link_label.set(e.value()) }
                    input { class: "field flex2", placeholder: "https://…", value: "{link_url}", inputmode: "url",
                        oninput: move |e| link_url.set(e.value()) }
                    button { class: "small-btn accent",
                        onclick: move |_| {
                            let label = link_label.peek().trim().to_string();
                            let url = link_url.peek().trim().to_string();
                            if label.is_empty() || !proto::valid_http_url(&url) {
                                ctx.notify("Indiquez un nom et une URL http(s):// valide.");
                                return;
                            }
                            d.custom.write().links.push(ProfileLink { label, url, kind: String::new() });
                            link_label.set(String::new());
                            link_url.set(String::new());
                        },
                        "Ajouter"
                    }
                }
            }
        }
    }
}

/// Profile card font (bundled or uploaded) and display-name font.
#[component]
fn FontsPage() -> Element {
    let ctx = use_context::<Ctx>();
    let mut d = use_context::<Draft>();
    let card_font = d.card_font.cloned();
    let card_media = d.shown_card_font_media();
    let name_font = d.name_font.cloned();
    let name_media = d.shown_name_font_media();
    let up = *d.uploading.read();
    let display = {
        let n = d.name.read().trim().to_string();
        if n.is_empty() { "Aa".to_string() } else { n }
    };
    let same_style = d.card_family().map(|f| format!("font-family: {f}, var(--app-font)")).unwrap_or_default();
    let name_media_style = name_media
        .as_deref()
        .map(|id| format!("font-family: '{}', var(--app-font)", fonts::profile_font_family(id)))
        .unwrap_or_default();
    rsx! {
        section { class: "edit-section",
            h3 { "Police du profil" }
            p { class: "hint", "Bio, statut, pronoms, badges, liens, titres et livre d'or de votre profil. Visible par tous." }
            div { class: "font-grid",
                button { class: ui::pick(card_font.is_empty() && card_media.is_none(), "font-choice on", "font-choice"),
                    onclick: move |_| d.card_font.set(String::new()),
                    span { class: "sample", "{FONT_SAMPLE}" }
                    small { "Système" }
                }
                for f in FONTS {
                    button { key: "{f.id}", class: if card_font == f.id && card_media.is_none() { "font-choice on" } else { "font-choice" },
                        onclick: move |_| d.card_font.set(f.id.to_string()),
                        span { class: "sample", style: "font-family: 'GC {f.name}', var(--app-font)", "{FONT_SAMPLE}" }
                        small { "{f.name}" }
                    }
                }
            }
            div { class: ui::pick(card_media.is_some(), "custom-asset-row on", "custom-asset-row"),
                span { class: "asset-name",
                    if card_media.is_some() {
                        span { class: "sample", style: "{same_style}", "{FONT_SAMPLE}" }
                        small { "Police importée, prioritaire sur la police choisie" }
                    } else {
                        "Ou importez la vôtre (.ttf, .otf, .woff2)"
                    }
                }
                label { class: "upload-btn",
                    input { id: CARD_FONT_INPUT, r#type: "file", accept: FONT_ACCEPT, disabled: up.is_some(),
                        onchange: move |_| upload_font(ctx, d, true) }
                    if up == Some("card-font") { "Envoi…" } else if card_media.is_some() { "Remplacer" } else { "Importer" }
                }
                if card_media.is_some() {
                    button { class: "link", onclick: move |_| { d.card_font_media.set(None); d.drop_card_font_media.set(true); }, "Retirer" }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Police du nom" }
            div { class: "font-grid",
                button { class: ui::pick(name_font.is_empty(), "font-choice on", "font-choice"),
                    onclick: move |_| d.name_font.set(String::new()),
                    span { class: "name", "{display}" }
                    small { "Police système" }
                }
                button { class: ui::pick(name_font == NAME_FONT_PROFILE, "font-choice on", "font-choice"),
                    onclick: move |_| d.name_font.set(NAME_FONT_PROFILE.to_string()),
                    span { class: "name", style: "{same_style}", "{display}" }
                    small { "Identique au profil" }
                }
                for f in FONTS {
                    button { key: "{f.id}", class: if name_font == f.id { "font-choice on" } else { "font-choice" },
                        onclick: move |_| d.name_font.set(f.id.to_string()),
                        span { class: "name font-{f.id}", "{display}" }
                        small { "{f.name}" }
                    }
                }
            }
            if name_media.is_some() {
                p { class: "hint",
                    if name_font == NAME_FONT_PROFILE {
                        "Votre police importée pour le nom est ignorée tant que « Identique au profil » est choisi."
                    } else {
                        "Votre police importée pour le nom est prioritaire sur la police choisie ci-dessus."
                    }
                }
            }
            details { class: "more-options", open: name_media.is_some(),
                summary { "Importer une police pour le nom" }
                div { class: ui::pick(name_media.is_some(), "more-body custom-asset-row on", "more-body custom-asset-row"),
                    span { class: "asset-name",
                        if name_media.is_some() {
                            span { class: "name", style: "{name_media_style}", "{display}" }
                            small { "Police importée pour le nom" }
                        } else {
                            "Aucune police importée (.ttf, .otf, .woff2)"
                        }
                    }
                    label { class: "upload-btn",
                        input { id: NAME_FONT_INPUT, r#type: "file", accept: FONT_ACCEPT, disabled: up.is_some(),
                            onchange: move |_| upload_font(ctx, d, false) }
                        if up == Some("name-font") { "Envoi…" } else if name_media.is_some() { "Remplacer" } else { "Importer" }
                    }
                    if name_media.is_some() {
                        button { class: "link", onclick: move |_| { d.name_font_media.set(None); d.drop_name_font_media.set(true); }, "Retirer" }
                    }
                }
            }
        }
    }
}

/// The six card colours of the custom theme: label, picker value when unset, unset label.
const CARD_COLORS: [(&str, &str, &str); 6] = [
    ("Fond 1", "#191923", "Thème"),
    ("Fond 2 (dégradé)", "#271b45", "Auto"),
    ("Fond 3", "#13131c", "Auto"),
    ("Panneaux / pills", "#242437", "Auto"),
    ("Texte carte", "#f0f0f7", "Thème"),
    ("Accent carte", "#a855f7", "Thème"),
];

fn card_color(c: &mut ProfileCustom, i: usize) -> &mut String {
    match i {
        0 => &mut c.card_bg,
        1 => &mut c.card_bg_2,
        2 => &mut c.card_bg_3,
        3 => &mut c.card_surface,
        4 => &mut c.card_text,
        _ => &mut c.card_accent,
    }
}

/// Name colour and animated effect, card style and card theme.
#[component]
fn ColorsPage() -> Element {
    let mut d = use_context::<Draft>();
    let mut c = d.custom.cloned();
    let color = d.name_color.cloned();
    let adjusted = !color.is_empty() && crate::theme::name_color(&color) != color;
    let picker_value = if color.is_empty() { "#6c4cf1".to_string() } else { color.clone() };
    let custom_color = !color.is_empty() && !NAME_COLORS.contains(&color.as_str());
    let card_values: Vec<String> = (0..CARD_COLORS.len()).map(|i| card_color(&mut c, i).clone()).collect();
    rsx! {
        section { class: "edit-section",
            h3 { "Couleur du nom" }
            div { class: "swatches",
                button { class: ui::pick(color.is_empty(), "swatch default on", "swatch default"), title: "Par défaut",
                    onclick: move |_| d.name_color.set(String::new()), "Aa" }
                for col in NAME_COLORS {
                    button { key: "{col}", class: if color == col { "swatch on" } else { "swatch" }, title: "{col}",
                        style: "background: {col}", onclick: move |_| d.name_color.set(col.to_string()) }
                }
                label { class: ui::pick(custom_color, "swatch custom on", "swatch custom"), title: "Couleur libre",
                    input { r#type: "color", value: "{picker_value}", oninput: move |e| d.name_color.set(e.value().to_lowercase()) }
                }
            }
            div { class: "hint",
                if color.is_empty() { "Par défaut" } else { "{color}" }
                if adjusted { " · ajustée pour rester lisible" }
            }
        }
        section { class: "edit-section",
            h3 { "Effet animé du nom" }
            div { class: "fx-pills",
                for fx in NAME_EFFECTS {
                    button { key: "{fx}", class: ui::pick(c.name_effect == fx, "filter-chip on", "filter-chip"),
                        onclick: move |_| d.custom.write().name_effect = fx.to_string(),
                        "{effect_label(fx)}"
                    }
                }
            }
            div { class: "edit-row",
                input { class: "mini-color", r#type: "color", title: "Couleur secondaire",
                    value: if c.name_color_2.is_empty() { "#ec4899" } else { c.name_color_2.as_str() },
                    oninput: move |e| d.custom.write().name_color_2 = e.value().to_lowercase() }
                span { class: "hint", "Couleur secondaire (Dégradé, Néon) : "
                    if c.name_color_2.is_empty() { "auto" } else { "{c.name_color_2}" }
                }
                if !c.name_color_2.is_empty() {
                    button { class: "link", onclick: move |_| d.custom.write().name_color_2.clear(), "Auto" }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Style de carte" }
            div { class: "fx-pills",
                for st in CARD_STYLES {
                    button { key: "{st}", class: ui::pick(c.card_style == st, "filter-chip on", "filter-chip"),
                        onclick: move |_| d.custom.write().card_style = st.to_string(),
                        "{card_style_label(st)}"
                    }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Thème de la carte" }
            button { class: "switch-row", role: "switch", aria_checked: "{c.banner_tint}",
                onclick: move |_| {
                    let v = !d.custom.peek().banner_tint;
                    d.custom.write().banner_tint = v;
                },
                div {
                    div { "Teinte ambiante de la bannière" }
                    div { class: "hint", "Floute les couleurs de votre bannière en fond de carte." }
                }
                span { class: ui::pick(c.banner_tint, "switch on", "switch") }
            }
            details { class: "more-options",
                summary {
                    "Plus d'options : couleurs de la carte"
                    if !c.card_bg.is_empty() { span { class: "more-state", " · personnalisées" } }
                }
                div { class: "more-body",
                    div { class: "palette-grid",
                        for (i, (label, fallback, unset)) in CARD_COLORS.iter().enumerate() {
                            {
                                let value = card_values[i].clone();
                                rsx! {
                                    div { key: "{label}", class: "palette-item",
                                        input { r#type: "color", value: if value.is_empty() { fallback.to_string() } else { value.clone() },
                                            oninput: move |e| *card_color(&mut d.custom.write(), i) = e.value().to_lowercase() }
                                        div { class: "palette-item-meta",
                                            span { "{label}" }
                                            small { if value.is_empty() { "{unset}" } else { "{value}" } }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "ring-start",
                        span { "Angle du dégradé : {c.card_angle}°" }
                        input { r#type: "range", min: "0", max: "360", step: "5", value: "{c.card_angle}",
                            oninput: move |e| {
                                if let Ok(v) = e.value().parse::<u16>() {
                                    d.custom.write().card_angle = v;
                                }
                            }
                        }
                    }
                    button { class: "link",
                        onclick: move |_| {
                            let mut w = d.custom.write();
                            for i in 0..CARD_COLORS.len() {
                                card_color(&mut w, i).clear();
                            }
                            w.banner_tint = false;
                        },
                        "Réinitialiser les couleurs"
                    }
                }
            }
        }
    }
}

/// Animated frame, its colour, and shape.
#[component]
fn AvatarPage() -> Element {
    let mut d = use_context::<Draft>();
    let c = d.custom.cloned();
    rsx! {
        section { class: "edit-section",
            h3 { "Cadre animé" }
            div { class: "fx-pills",
                for fr in AVATAR_FRAMES {
                    button { key: "{fr}", class: ui::pick(c.avatar_frame == fr, "filter-chip on", "filter-chip"),
                        onclick: move |_| {
                            let mut w = d.custom.write();
                            w.avatar_frame = fr.to_string();
                            if fr == "custom" && w.custom_frame.is_none() {
                                w.custom_frame = Some(proto::CustomFrame::default());
                            }
                        },
                        "{frame_label(fr)}"
                    }
                }
            }
            if c.avatar_frame == "custom" {
                designer::FrameDesigner {}
            } else if !c.avatar_frame.is_empty() {
                div { class: "edit-row",
                    input { class: "mini-color", r#type: "color", title: "Couleur du cadre",
                        value: if c.avatar_frame_color.is_empty() { "#6c4cf1" } else { c.avatar_frame_color.as_str() },
                        oninput: move |e| d.custom.write().avatar_frame_color = e.value().to_lowercase() }
                    span { class: "hint", "Couleur du cadre : "
                        if c.avatar_frame_color.is_empty() { "auto" } else { "{c.avatar_frame_color}" }
                    }
                    if !c.avatar_frame_color.is_empty() {
                        button { class: "link", onclick: move |_| d.custom.write().avatar_frame_color.clear(), "Auto" }
                    }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Forme" }
            div { class: "fx-pills",
                for sh in AVATAR_SHAPES {
                    button { key: "{sh}", class: ui::pick(c.avatar_shape == sh, "filter-chip on", "filter-chip"),
                        onclick: move |_| d.custom.write().avatar_shape = sh.to_string(),
                        "{shape_label(sh)}"
                    }
                }
            }
        }
    }
}

/// Banner effect, live particles and the sticker scrapbook over the banner.
#[component]
fn BannerPage() -> Element {
    let mut d = use_context::<Draft>();
    let c = d.custom.cloned();
    let selected = d.selected_sticker.cloned().filter(|&i| i < c.stickers.len());
    rsx! {
        section { class: "edit-section",
            h3 { "Effet sur la bannière" }
            div { class: "fx-pills",
                for fx in BANNER_EFFECTS {
                    button { key: "{fx}", class: ui::pick(c.banner_effect == fx, "filter-chip on", "filter-chip"),
                        onclick: move |_| d.custom.write().banner_effect = fx.to_string(),
                        "{banner_fx_label(fx)}"
                    }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Particules animées" }
            div { class: "fx-pills",
                for pt in PARTICLE_TYPES {
                    button { key: "{pt}", class: ui::pick(c.particles == pt, "filter-chip on", "filter-chip"),
                        onclick: move |_| {
                            let mut w = d.custom.write();
                            w.particles = pt.to_string();
                            if pt == "custom" && w.custom_particles.is_none() {
                                w.custom_particles = Some(proto::CustomParticles::default());
                            }
                        },
                        "{particle_label(pt)}"
                    }
                }
            }
            if c.particles == "custom" {
                designer::ParticleDesigner {}
            } else if !c.particles.is_empty() {
                div { class: "edit-row",
                    input { class: "mini-color", r#type: "color", title: "Couleur des particules",
                        value: if c.particles_color.is_empty() { "#ffffff" } else { c.particles_color.as_str() },
                        oninput: move |e| d.custom.write().particles_color = e.value().to_lowercase() }
                    span { class: "hint", "Couleur des particules : "
                        if c.particles_color.is_empty() { "auto" } else { "{c.particles_color}" }
                    }
                    if !c.particles_color.is_empty() {
                        button { class: "link", onclick: move |_| d.custom.write().particles_color.clear(), "Auto" }
                    }
                }
            }
        }
        section { class: "edit-section",
            div { class: "edit-section-head",
                h3 { "Stickers sur la bannière" }
                span { class: "counter", "{c.stickers.len()} / {limits::PROFILE_STICKERS}" }
            }
            div { class: "scrapbook-thumbs",
                for (idx, st) in c.stickers.iter().enumerate() {
                    button { key: "{idx}-{st.media_id}", class: ui::pick(selected == Some(idx), "scrap-thumb on", "scrap-thumb"),
                        title: "Déplacer ce sticker",
                        onclick: move |_| d.selected_sticker.set(Some(idx)),
                        img { src: api::media_url(&st.media_id), alt: "" }
                    }
                }
                if c.stickers.len() < limits::PROFILE_STICKERS {
                    button { class: "scrap-thumb add", title: "Ajouter un sticker",
                        onclick: move |_| *PICKER.write() = Some(Picker::Sticker),
                        Icon { name: "plus" }
                    }
                }
            }
            if let Some(idx) = selected {
                {
                    let st = c.stickers[idx].clone();
                    rsx! {
                        div { class: "palette-box",
                            div { class: "ring-start",
                                span { "X : {(st.x * 100.0).round()}%" }
                                input { r#type: "range", min: "5", max: "95", value: "{(st.x * 100.0).round()}",
                                    oninput: move |e| { if let Ok(v) = e.value().parse::<f32>() { if let Some(s) = d.custom.write().stickers.get_mut(idx) { s.x = v / 100.0; } } } }
                            }
                            div { class: "ring-start",
                                span { "Y : {(st.y * 100.0).round()}%" }
                                input { r#type: "range", min: "10", max: "95", value: "{(st.y * 100.0).round()}",
                                    oninput: move |e| { if let Ok(v) = e.value().parse::<f32>() { if let Some(s) = d.custom.write().stickers.get_mut(idx) { s.y = v / 100.0; } } } }
                            }
                            div { class: "ring-start",
                                span { "Taille : {st.scale:.1}×" }
                                input { r#type: "range", min: "4", max: "20", value: "{(st.scale * 10.0).round()}",
                                    oninput: move |e| { if let Ok(v) = e.value().parse::<f32>() { if let Some(s) = d.custom.write().stickers.get_mut(idx) { s.scale = v / 10.0; } } } }
                            }
                            div { class: "ring-start",
                                span { "Angle : {st.rotation.round()}°" }
                                input { r#type: "range", min: "-180", max: "180", value: "{st.rotation.round()}",
                                    oninput: move |e| { if let Ok(v) = e.value().parse::<f32>() { if let Some(s) = d.custom.write().stickers.get_mut(idx) { s.rotation = v; } } } }
                            }
                            button { class: "link",
                                onclick: move |_| {
                                    let mut w = d.custom.write();
                                    if idx < w.stickers.len() {
                                        w.stickers.remove(idx);
                                    }
                                    d.selected_sticker.set(None);
                                },
                                "Retirer ce sticker"
                            }
                        }
                    }
                }
            }
            if selected.is_none() && !c.stickers.is_empty() {
                p { class: "hint", "Touchez un sticker pour le déplacer, le tourner ou le redimensionner." }
            }
        }
    }
}

/// The song played on the profile: a goofysound track or an uploaded `.mp3`.
#[component]
fn AnthemPage() -> Element {
    let ctx = use_context::<Ctx>();
    let mut d = use_context::<Draft>();
    let c = d.custom.cloned();
    let up = *d.uploading.read();
    rsx! {
        section { class: "edit-section",
            h3 { "Hymne du profil" }
            if let Some(anthem) = &c.anthem {
                {
                    let (label, start) = match anthem {
                        ProfileAnthem::Track { track, start } => (format!("🎵 {} — {}", track.title, track.artist), Some(*start)),
                        ProfileAnthem::Audio { title, .. } => (format!("🎧 {title}"), None),
                    };
                    rsx! {
                        div { class: "custom-asset-row on",
                            span { class: "asset-name", "{label}" }
                            button { class: "link", onclick: move |_| d.custom.write().anthem = None, "Retirer" }
                        }
                        if let Some(start) = start {
                            div { class: "ring-start",
                                span { "Début à {start} s" }
                                input { r#type: "range", min: "0", max: "180", step: "5", value: "{start}",
                                    oninput: move |e| {
                                        if let Ok(v) = e.value().parse::<u32>() {
                                            if let Some(ProfileAnthem::Track { start, .. }) = &mut d.custom.write().anthem {
                                                *start = v;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                p { class: "hint", "Aucun hymne : choisissez un morceau ou importez un .mp3." }
            }
            div { class: "edit-row",
                button { class: "ghost", onclick: move |_| *PICKER.write() = Some(Picker::Track),
                    Icon { name: "music" } "Choisir sur goofysound"
                }
                label { class: "upload-btn",
                    input { id: ANTHEM_INPUT, r#type: "file", accept: ".mp3,audio/mpeg", disabled: up.is_some(),
                        onchange: move |_| upload_anthem(ctx, d) }
                    if up == Some("anthem") { "Envoi…" } else { "Importer un .mp3" }
                }
            }
        }
        if c.anthem.is_some() {
            section { class: "edit-section",
                button { class: "switch-row", role: "switch", aria_checked: "{c.anthem_autoplay}",
                    onclick: move |_| {
                        let v = !d.custom.peek().anthem_autoplay;
                        d.custom.write().anthem_autoplay = v;
                    },
                    div {
                        div { "Lecture automatique" }
                        div { class: "hint", "Joue l'hymne quand quelqu'un ouvre votre profil complet." }
                    }
                    span { class: ui::pick(c.anthem_autoplay, "switch on", "switch") }
                }
            }
        }
    }
}

/// Whether friends can sign the wall under the full profile.
#[component]
fn GuestbookPage() -> Element {
    let mut d = use_context::<Draft>();
    let enabled = d.custom.read().guestbook_enabled;
    rsx! {
        section { class: "edit-section",
            button { class: "switch-row", role: "switch", aria_checked: "{enabled}",
                onclick: move |_| {
                    let v = !d.custom.peek().guestbook_enabled;
                    d.custom.write().guestbook_enabled = v;
                },
                div {
                    div { "Activer le livre d'or" }
                    div { class: "hint", "Vos amis peuvent laisser des mots ou des stickers sous votre profil complet." }
                }
                span { class: ui::pick(enabled, "switch on", "switch") }
            }
            p { class: "hint", "Vous pouvez supprimer n'importe quel mot depuis votre profil." }
        }
    }
}
