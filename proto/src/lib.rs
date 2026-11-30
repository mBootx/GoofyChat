//! Types shared by the server and the app.

use serde::{Deserialize, Serialize};

/// The reactions a message accepts.
pub const REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

/// The reaction a double tap gives (and takes back).
pub const LIKE: &str = "❤️";

/// A font bundled with the app (SIL OFL, woff2 in `app/fonts/`). See `docs/contract-0.4.0.md`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Font {
    /// Stored in `User::name_font` and in the per-device look; CSS class `font-<id>`.
    pub id: &'static str,
    /// Shown in the picker.
    pub name: &'static str,
    /// Readable enough for message text, not only for names.
    pub body: bool,
}

/// The bundled fonts. An empty id means the system font.
pub const FONTS: [Font; 10] = [
    Font { id: "inter", name: "Inter", body: true },
    Font { id: "nunito", name: "Nunito", body: true },
    Font { id: "atkinson", name: "Atkinson Hyperlegible", body: true },
    Font { id: "lora", name: "Lora", body: true },
    Font { id: "space-mono", name: "Space Mono", body: true },
    Font { id: "comfortaa", name: "Comfortaa", body: true },
    Font { id: "caveat", name: "Caveat", body: true },
    Font { id: "pacifico", name: "Pacifico", body: false },
    Font { id: "press-start", name: "Press Start 2P", body: false },
    Font { id: "bebas", name: "Bebas Neue", body: false },
];

/// Suggested name colours shown as swatches in the picker (any `#rrggbb` is accepted).
/// Empty means the default text colour.
pub const NAME_COLORS: [&str; 12] = [
    "#e5484d", "#f76b15", "#d69e00", "#46a758", "#12a594", "#0d93c9",
    "#3e63dd", "#6e56cf", "#ab4aba", "#e93d82", "#a07553", "#7c7f8a",
];

/// `true` for "" (system font) and for the id of a bundled font.
pub fn valid_font(id: &str) -> bool {
    id.is_empty() || FONTS.iter().any(|f| f.id == id)
}

/// Reserved `User::name_font` value: the display name uses the profile font
/// (`User::profile_font_media`, else `User::profile_font`, else the system font).
pub const NAME_FONT_PROFILE: &str = "profile";

/// `true` for what `User::name_font` accepts: [`valid_font`] or [`NAME_FONT_PROFILE`].
pub fn valid_name_font(id: &str) -> bool {
    id == NAME_FONT_PROFILE || valid_font(id)
}

/// `true` for "" (default colour) and for any `#rrggbb` colour (6 hex digits, either case;
/// the server stores it lowercase).
pub fn valid_name_color(color: &str) -> bool {
    color.is_empty()
        || (color.len() == 7
            && color.starts_with('#')
            && color[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_colors() {
        assert!(valid_name_color(""));
        assert!(valid_name_color("#a1b2c3"));
        assert!(valid_name_color("#A1B2C3"));
        assert!(NAME_COLORS.iter().all(|c| valid_name_color(c)));
        for bad in ["a1b2c3", "#a1b2c", "#a1b2c3d", "#g1b2c3", "red", "#fff", " #a1b2c3"] {
            assert!(!valid_name_color(bad), "{bad}");
        }
    }

    #[test]
    fn fonts() {
        assert!(valid_font("") && valid_font("bebas"));
        assert!(!valid_font("comic-sans"));
        assert!(!valid_font(NAME_FONT_PROFILE), "the profile font cannot point at itself");
        assert!(valid_name_font(NAME_FONT_PROFILE) && valid_name_font("") && valid_name_font("lora"));
        assert!(!valid_name_font("comic-sans"));
    }

    fn text(t: &str, color: &str) -> Layer {
        Layer {
            x: 0.5,
            y: 0.5,
            scale: 1.0,
            rotation: 0.0,
            content: LayerContent::Text { text: t.into(), color: color.into(), font: String::new(), style: TextStyle::Plain },
        }
    }

    #[test]
    fn layers() {
        assert!(valid_layers(&[]));
        assert!(valid_layers(&[text("Salut", "#ffffff")]));
        let sticker = Layer { content: LayerContent::Sticker { media_id: "abc".into() }, ..text("x", "#000000") };
        assert!(valid_layers(&[sticker.clone()]));
        assert!(!valid_layers(&[text("", "#ffffff")]));
        assert!(!valid_layers(&[text("   ", "#ffffff")]));
        assert!(!valid_layers(&[text("a", "")]));
        assert!(!valid_layers(&[text(&"a".repeat(limits::LAYER_TEXT_CHARS + 1), "#ffffff")]));
        assert!(!valid_layers(&[Layer { x: 1.5, ..sticker.clone() }]));
        assert!(!valid_layers(&[Layer { scale: 0.1, ..sticker.clone() }]));
        assert!(!valid_layers(&[Layer { rotation: f64::NAN, ..sticker.clone() }]));
        assert!(!valid_layers(&vec![sticker; limits::LAYERS + 1]));
        // Wire format: the content is flattened with a "kind" tag.
        let json = serde_json::to_value(text("Hi", "#ff0000")).unwrap();
        assert_eq!(json["kind"], "text");
        assert_eq!(json["style"], "plain");
        let back: Layer = serde_json::from_value(json).unwrap();
        assert_eq!(back, text("Hi", "#ff0000"));
    }
}

/// Shared limits, checked by the server and pre-checked by the app.
pub mod limits {
    pub const MB: i64 = 1024 * 1024;
    /// Characters of a profile bio.
    pub const BIO_CHARS: usize = 300;
    /// Lines of a profile bio.
    pub const BIO_LINES: usize = 8;
    /// Profile photo, still or animated (GIF, WebP).
    pub const AVATAR_BYTES: i64 = 8 * MB;
    /// Width and height of an avatar or banner image.
    pub const IMAGE_SIDE: u32 = 4096;
    pub const BANNER_BYTES: i64 = 8 * MB;
    /// Side of the still first frame generated for an animated avatar.
    pub const AVATAR_STILL_SIDE: u32 = 256;
    pub const STORY_PHOTO_BYTES: i64 = 15 * MB;
    pub const STORY_VIDEO_BYTES: i64 = 60 * MB;
    pub const STORY_VIDEO_MS: i64 = 30_000;
    /// How long a photo story stays on screen in the viewer.
    pub const STORY_PHOTO_MS: i64 = 5_000;
    /// How long a story stays visible to friends.
    pub const STORY_LIFETIME_MS: i64 = 24 * 3600 * 1000;
    /// Live (or processing) stories per author at once.
    pub const STORIES_LIVE: usize = 30;
    /// Long side of a photo story as uploaded by the app (it re-encodes to JPEG first).
    pub const STORY_PHOTO_SIDE: u32 = 1920;
    /// Mentions stored per message.
    pub const MENTIONS: usize = 20;
    /// Outgoing friend requests waiting at once.
    pub const PENDING_REQUESTS: usize = 50;

    // ---- 0.5.0 (docs/contract-0.5.0.md) ----
    /// Width and height of a sticker image (PNG or WebP with transparency).
    pub const STICKER_SIDE: u32 = 512;
    pub const STICKER_BYTES: i64 = MB;
    /// Stickers in one user's library.
    pub const STICKERS: usize = 200;
    /// Characters of a note.
    pub const NOTE_CHARS: usize = 100;
    /// 0.7.0: members of a group, its creator included (creation allows 1 + 49 others).
    pub const GROUP_MEMBERS: usize = 50;
    /// 0.7.0: "Ce jour-là": photos per past year, and how many years back to look.
    pub const ON_THIS_DAY_PER_YEAR: usize = 12;
    pub const ON_THIS_DAY_YEARS: i32 = 15;
    /// How long a note stays visible to friends.
    pub const NOTE_LIFETIME_MS: i64 = 24 * 3600 * 1000;
    /// A note's short video.
    pub const NOTE_VIDEO_MS: i64 = 10_000;
    pub const NOTE_VIDEO_BYTES: i64 = 20 * MB;
    /// Text and sticker layers over one photo or video.
    pub const LAYERS: usize = 20;
    /// Characters of one text layer.
    pub const LAYER_TEXT_CHARS: usize = 200;

    // ---- 0.6.0: profile customization, custom fonts, anthems, temp files ----
    pub const FONT_BYTES: i64 = 5 * MB;
    pub const ANTHEM_BYTES: i64 = 10 * MB;
    pub const PROFILE_STICKERS: usize = 12;
    pub const PROFILE_BADGES: usize = 5;
    pub const PROFILE_LINKS: usize = 6;
    pub const GUESTBOOK_CHARS: usize = 200;
    pub const TEMP_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    pub const TEMP_CHUNK_BYTES: usize = 4 * 1024 * 1024;
    pub const TEMP_FILE_TTL_MS: i64 = 24 * 3600 * 1000;
}

// ---- 0.5.0: layers (text and stickers over a photo or video) ----

/// How a text layer is drawn.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    /// Coloured text with a soft shadow.
    #[default]
    Plain,
    /// Text on a rounded box of its colour (the text turns black or white for contrast).
    Boxed,
    /// White text with an outline of its colour.
    Outline,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LayerContent {
    Text {
        /// 1 to [`limits::LAYER_TEXT_CHARS`] characters, may contain line breaks.
        text: String,
        /// `#rrggbb`.
        color: String,
        /// "" (system font) or one of [`FONTS`] ids.
        #[serde(default)]
        font: String,
        #[serde(default)]
        style: TextStyle,
    },
    /// A sticker image (PNG or WebP media, readable by its unguessable id).
    Sticker { media_id: String },
}

/// One text or sticker placed over a photo or video. Positions are relative to the
/// displayed media box so every screen size shows the same composition; the media is
/// never re-encoded (videos keep their quality, layers stay sharp).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Layer {
    /// Centre of the layer, as fractions (0..1) of the media width and height.
    pub x: f64,
    pub y: f64,
    /// 1.0 is the default size: text is 6% of the media width high per line, a sticker
    /// is 30% of the media width wide. Allowed range 0.2..=6.
    pub scale: f64,
    /// Degrees, clockwise.
    pub rotation: f64,
    #[serde(flatten)]
    pub content: LayerContent,
}

/// Checks a list of layers (count, ranges, text length, colour, font). Sticker media
/// ids are only checked for being non-empty here; the server checks they exist.
pub fn valid_layers(layers: &[Layer]) -> bool {
    layers.len() <= limits::LAYERS
        && layers.iter().all(|l| {
            (0.0..=1.0).contains(&l.x)
                && (0.0..=1.0).contains(&l.y)
                && (0.2..=6.0).contains(&l.scale)
                && l.rotation.is_finite()
                && match &l.content {
                    LayerContent::Text { text, color, font, .. } => {
                        let n = text.chars().count();
                        n >= 1
                            && n <= limits::LAYER_TEXT_CHARS
                            && !text.trim().is_empty()
                            && !color.is_empty()
                            && valid_name_color(color)
                            && valid_font(font)
                    }
                    LayerContent::Sticker { media_id } => !media_id.is_empty() && media_id.len() <= 128,
                }
        })
}

// ---- 0.5.0: stickers ----

/// A sticker of the caller's library (`GET /api/stickers`, oldest first).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sticker {
    pub id: i64,
    /// PNG or WebP, at most [`limits::STICKER_SIDE`] wide and high.
    pub media: Media,
    pub created_at: i64,
}

/// `POST /api/stickers`: adds an image to the caller's library. Either one the caller
/// just uploaded (`POST /api/media`, made by the app's sticker maker), or the media of a
/// sticker message or sticker layer visible to the caller ("Ajouter à mes stickers").
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NewSticker {
    pub media_id: String,
}

// ---- 0.5.0: notes ----

/// A friend's (or one's own) note: up to [`limits::NOTE_CHARS`] characters plus at most
/// one of a song, a sticker or a short video, visible to friends for 24 hours.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Note {
    pub user_id: i64,
    pub text: String,
    #[serde(default)]
    pub track: Option<Track>,
    /// The sticker image.
    #[serde(default)]
    pub sticker: Option<Media>,
    /// A short video (at most [`limits::NOTE_VIDEO_MS`]), played muted and looped in the bubble.
    #[serde(default)]
    pub video: Option<Media>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// An entry of `GET /api/notes`: the caller's own note (if any) and friends' live notes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NoteEntry {
    pub user: User,
    pub note: Note,
}

/// `PUT /api/notes`: replaces the caller's note. `text` may be empty only when an
/// attachment is given; at most one of `track_id`, `sticker_id`, `video_media_id`.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NewNote {
    pub text: String,
    #[serde(default)]
    pub track_id: Option<String>,
    /// One of the caller's stickers.
    #[serde(default)]
    pub sticker_id: Option<i64>,
    /// An uploaded video (`POST /api/media`), at most [`limits::NOTE_VIDEO_BYTES`].
    #[serde(default)]
    pub video_media_id: Option<String>,
}

/// What a message answering a note shows above its text (a copy taken when sent).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NoteQuote {
    /// The note's author.
    pub user_id: i64,
    pub text: String,
    /// "Titre — Artiste" when the note had a song.
    #[serde(default)]
    pub track: Option<String>,
    #[serde(default)]
    pub sticker: bool,
    #[serde(default)]
    pub video: bool,
    /// 0.7.0: the message is a reaction to the note: its body is one of [`REACTIONS`].
    #[serde(default)]
    pub reaction: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    /// Media id of the profile photo. May be animated (GIF or animated WebP).
    #[serde(default)]
    pub avatar: Option<String>,
    /// Media id of a still PNG of the first frame, only when `avatar` is animated.
    /// Lists show it; profiles (and hover on desktop) show `avatar`.
    #[serde(default)]
    pub avatar_still: Option<String>,
    /// One of [`FONTS`] ids, empty for the system font, or [`NAME_FONT_PROFILE`].
    #[serde(default)]
    pub name_font: String,
    /// One of [`NAME_COLORS`], or empty for the default colour.
    #[serde(default)]
    pub name_color: String,
    /// 0.6.0: uploaded custom `.ttf`/`.otf`/`.woff2` font media id for the profile name.
    #[serde(default)]
    pub name_font_media: Option<String>,
    /// 0.6.0: animated name effect id (see [`NAME_EFFECTS`]).
    #[serde(default)]
    pub name_effect: String,
    /// 0.6.0: secondary gradient/glow `#rrggbb` colour for the name effect.
    #[serde(default)]
    pub name_color_2: String,
    /// 0.6.0: animated avatar frame id (see [`AVATAR_FRAMES`]).
    #[serde(default)]
    pub avatar_frame: String,
    /// 0.6.0: `#rrggbb` accent colour for the avatar frame.
    #[serde(default)]
    pub avatar_frame_color: String,
    /// 0.6.0: avatar clip shape id (see [`AVATAR_SHAPES`]).
    #[serde(default)]
    pub avatar_shape: String,
    /// 0.6.0: mood emoji shown next to the display name.
    #[serde(default)]
    pub status_emoji: String,
    /// Font of the whole profile card: one of [`FONTS`] ids, or empty for the system font.
    #[serde(default)]
    pub profile_font: String,
    /// Uploaded `.ttf`/`.otf`/`.woff2` media id for the profile card; wins over `profile_font`.
    #[serde(default)]
    pub profile_font_media: Option<String>,
}

// ---- 0.6.0: profile customization & guestbook ----

pub const NAME_EFFECTS: [&str; 8] = ["", "gradient", "shimmer", "neon", "rainbow", "glitch", "fire", "wave"];
pub const AVATAR_FRAMES: [&str; 9] = ["", "neon-spin", "rainbow", "fire", "glitch", "sparkle", "pixel", "cyber", "gold"];
pub const AVATAR_SHAPES: [&str; 5] = ["circle", "squircle", "hexagon", "diamond", "star"];
pub const PARTICLE_TYPES: [&str; 8] = ["", "snow", "embers", "stars", "matrix", "sakura", "confetti", "sparkles"];
pub const CARD_STYLES: [&str; 6] = ["default", "glass", "crt", "retro90s", "brutalist", "wireframe"];
pub const BANNER_EFFECTS: [&str; 6] = ["none", "fade", "blur", "scanlines", "tilt", "duotone"];

pub fn valid_hex_opt(s: &str) -> bool {
    valid_name_color(s)
}

pub fn valid_http_url(s: &str) -> bool {
    let s = s.trim();
    (s.starts_with("https://") || s.starts_with("http://"))
        && s.len() <= 300
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileAnthem {
    Track {
        track: Track,
        #[serde(default)]
        start: u32,
    },
    Audio {
        media_id: String,
        title: String,
        artist: String,
        #[serde(default)]
        start: u32,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProfileSticker {
    pub media_id: String,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub rotation: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProfileBadge {
    #[serde(default)]
    pub icon: String,
    pub label: String,
    #[serde(default)]
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProfileLink {
    pub label: String,
    pub url: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ProfileCustom {
    // 1. Custom profile card theme
    pub card_bg: String,
    pub card_bg_2: String,
    pub card_bg_3: String,
    pub card_angle: u16,
    pub card_surface: String,
    pub card_text: String,
    pub card_accent: String,
    pub banner_tint: bool,
    // 2. Animated name effects
    pub name_effect: String,
    pub name_color_2: String,
    // 3. Avatar frames & shapes
    pub avatar_frame: String,
    pub avatar_frame_color: String,
    pub avatar_shape: String,
    // 4. Live particle effects
    pub particles: String,
    pub particles_color: String,
    // 5. Card & banner visual styles
    pub card_style: String,
    pub banner_effect: String,
    // 6. Profile anthem
    pub anthem: Option<ProfileAnthem>,
    pub anthem_autoplay: bool,
    // 7. Sticker scrapbook
    pub stickers: Vec<ProfileSticker>,
    // 8. Status, mood emoji, pronouns & flair badges
    pub status_emoji: String,
    pub status_text: String,
    pub pronouns: String,
    pub badges: Vec<ProfileBadge>,
    // 9. Social / website links
    pub links: Vec<ProfileLink>,
    // 10. Guestbook toggle
    pub guestbook_enabled: bool,
}

impl Default for ProfileCustom {
    fn default() -> Self {
        Self {
            card_bg: String::new(),
            card_bg_2: String::new(),
            card_bg_3: String::new(),
            card_angle: 135,
            card_surface: String::new(),
            card_text: String::new(),
            card_accent: String::new(),
            banner_tint: false,
            name_effect: String::new(),
            name_color_2: String::new(),
            avatar_frame: String::new(),
            avatar_frame_color: String::new(),
            avatar_shape: "circle".into(),
            particles: String::new(),
            particles_color: String::new(),
            card_style: "default".into(),
            banner_effect: "none".into(),
            anthem: None,
            anthem_autoplay: false,
            stickers: vec![],
            status_emoji: String::new(),
            status_text: String::new(),
            pronouns: String::new(),
            badges: vec![],
            links: vec![],
            guestbook_enabled: true,
        }
    }
}

impl ProfileCustom {
    pub fn validate(&mut self) -> Result<(), &'static str> {
        for hex in [
            &mut self.card_bg,
            &mut self.card_bg_2,
            &mut self.card_bg_3,
            &mut self.card_surface,
            &mut self.card_text,
            &mut self.card_accent,
            &mut self.name_color_2,
            &mut self.avatar_frame_color,
            &mut self.particles_color,
        ] {
            *hex = hex.trim().to_ascii_lowercase();
            if !valid_hex_opt(hex) {
                return Err("Couleur hexadécimale invalide.");
            }
        }
        if self.card_angle > 360 {
            self.card_angle %= 360;
        }
        if !NAME_EFFECTS.contains(&self.name_effect.as_str()) {
            return Err("Effet de nom inconnu.");
        }
        if !AVATAR_FRAMES.contains(&self.avatar_frame.as_str()) {
            return Err("Cadre d'avatar inconnu.");
        }
        if self.avatar_shape.is_empty() {
            self.avatar_shape = "circle".into();
        }
        if !AVATAR_SHAPES.contains(&self.avatar_shape.as_str()) {
            return Err("Forme d'avatar inconnue.");
        }
        if !PARTICLE_TYPES.contains(&self.particles.as_str()) {
            return Err("Effet de particules inconnu.");
        }
        if self.card_style.is_empty() {
            self.card_style = "default".into();
        }
        if !CARD_STYLES.contains(&self.card_style.as_str()) {
            return Err("Style de carte inconnu.");
        }
        if self.banner_effect.is_empty() {
            self.banner_effect = "none".into();
        }
        if !BANNER_EFFECTS.contains(&self.banner_effect.as_str()) {
            return Err("Effet de bannière inconnu.");
        }
        if let Some(ProfileAnthem::Audio { media_id, title, artist, .. }) = &mut self.anthem {
            if media_id.trim().is_empty() || media_id.len() > 128 {
                return Err("Audio d'hymne invalide.");
            }
            *title = title.trim().chars().take(80).collect();
            *artist = artist.trim().chars().take(80).collect();
            if title.is_empty() {
                *title = "Hymne perso".into();
            }
        }
        if self.stickers.len() > limits::PROFILE_STICKERS {
            return Err("Trop de stickers sur le profil.");
        }
        for s in &self.stickers {
            if s.media_id.is_empty() || s.media_id.len() > 128 {
                return Err("Sticker invalide.");
            }
            if !(0.0..=1.0).contains(&s.x)
                || !(0.0..=1.0).contains(&s.y)
                || !(0.3..=2.5).contains(&s.scale)
                || !s.rotation.is_finite()
            {
                return Err("Position du sticker invalide.");
            }
        }
        self.status_emoji = self.status_emoji.trim().chars().take(8).collect();
        self.status_text = self.status_text.trim().chars().take(60).collect();
        self.pronouns = self.pronouns.trim().chars().take(24).collect();
        if self.badges.len() > limits::PROFILE_BADGES {
            return Err("Trop de badges.");
        }
        for b in &mut self.badges {
            b.icon = b.icon.trim().chars().take(8).collect();
            b.label = b.label.trim().chars().take(24).collect();
            b.color = b.color.trim().to_ascii_lowercase();
            if b.label.is_empty() {
                return Err("Un badge ne peut pas être vide.");
            }
            if !valid_hex_opt(&b.color) {
                return Err("Couleur de badge invalide.");
            }
        }
        if self.links.len() > limits::PROFILE_LINKS {
            return Err("Trop de liens.");
        }
        for l in &mut self.links {
            l.label = l.label.trim().chars().take(32).collect();
            l.url = l.url.trim().to_string();
            l.kind = l.kind.trim().chars().take(24).collect();
            if l.label.is_empty() || !valid_http_url(&l.url) {
                return Err("Lien invalide (http:// ou https:// requis).");
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GuestbookEntry {
    pub id: i64,
    pub profile_user_id: i64,
    pub author: User,
    pub body: String,
    #[serde(default)]
    pub sticker_media: Option<String>,
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NewGuestbookEntry {
    pub body: String,
    #[serde(default)]
    pub sticker_id: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Register {
    pub username: String,
    pub display_name: String,
    pub password: String,
    /// Only checked when the server requires one.
    #[serde(default)]
    pub invite: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Login {
    pub username: String,
    pub password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Session {
    pub token: String,
    pub user: User,
}

/// `PUT /api/me`. Every field but `display_name` is optional: none (or false) keeps
/// the current value, so 0.3.0 apps keep working.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Profile {
    pub display_name: String,
    /// A new profile photo, or none to keep the current one.
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub remove_avatar: bool,
    /// New bio (empty clears it), at most [`limits::BIO_CHARS`] characters and [`limits::BIO_LINES`] lines.
    #[serde(default)]
    pub bio: Option<String>,
    /// A new banner image (JPEG, PNG or WebP), or none to keep the current one.
    #[serde(default)]
    pub banner_id: Option<String>,
    #[serde(default)]
    pub remove_banner: bool,
    /// "" or one of [`FONTS`] ids.
    #[serde(default)]
    pub name_font: Option<String>,
    /// "" or one of [`NAME_COLORS`].
    #[serde(default)]
    pub name_color: Option<String>,
    /// 0.6.0: uploaded custom font media id, or none to keep the current one.
    #[serde(default)]
    pub name_font_media: Option<String>,
    #[serde(default)]
    pub remove_name_font_media: bool,
    /// "" or one of [`FONTS`] ids for the whole profile card, or none to keep it.
    #[serde(default)]
    pub profile_font: Option<String>,
    /// An uploaded font (`POST /api/me/font`) for the profile card, or none to keep it.
    #[serde(default)]
    pub profile_font_media: Option<String>,
    #[serde(default)]
    pub remove_profile_font_media: bool,
    /// 0.6.0: full profile customization payload.
    #[serde(default)]
    pub custom: Option<ProfileCustom>,
}

/// How the caller relates to another user.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    #[default]
    None,
    /// The caller's own profile.
    Me,
    Friend,
    /// The caller sent a friend request that is waiting.
    Outgoing,
    /// This user sent the caller a friend request that is waiting.
    Incoming,
}

/// `GET /api/users/{id}`: the full profile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct UserProfile {
    pub user: User,
    pub bio: String,
    /// Media id of the banner image.
    pub banner: Option<String>,
    pub relation: Relation,
    /// Unix ms, when `relation` is `Friend`.
    pub friends_since: Option<i64>,
    /// Unix ms of the account creation.
    pub joined_at: i64,
    /// Only reported to friends (and to oneself); false otherwise.
    pub online: bool,
    /// The one-to-one conversation between the caller and this user, if any (it may be locked).
    pub direct_id: Option<i64>,
    /// 0.6.0: profile customization (card theme, effects, anthem, scrapbook, links, badges).
    #[serde(default)]
    pub custom: ProfileCustom,
}

/// An entry of `GET /api/friends`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Friend {
    pub user: User,
    /// Unix ms when the friendship started.
    pub since: i64,
    pub online: bool,
    /// The one-to-one conversation with this friend, if it exists.
    pub direct_id: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FriendRequest {
    /// The other person: the sender for incoming requests, the recipient for outgoing ones.
    pub user: User,
    pub created_at: i64,
}

/// `GET /api/friends/requests`, newest first in each list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct FriendRequests {
    pub incoming: Vec<FriendRequest>,
    pub outgoing: Vec<FriendRequest>,
}

/// `POST /api/friends/requests`: by exact username (case-insensitive, a leading "@" is ignored).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NewFriendRequest {
    pub username: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FriendRequestStatus {
    /// The request is waiting for the other person.
    Sent,
    /// The other person had already asked: you are now friends.
    Friends,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FriendRequestOutcome {
    pub status: FriendRequestStatus,
    pub user: User,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FriendNoticeKind {
    /// `user` sent you a friend request.
    Request,
    /// `user` accepted your friend request.
    Accepted,
}

/// Why a [`ServerEvent::Friends`] was sent, when the app should tell the user.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FriendNotice {
    pub kind: FriendNoticeKind,
    pub user: User,
}

/// A photo or video exchanged in the one-to-one conversation of two users.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SharedMedia {
    pub message_id: i64,
    pub sender_id: i64,
    pub media: Media,
    pub created_at: i64,
}

/// `GET /api/users/{id}/media?before=`, newest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SharedMediaPage {
    pub items: Vec<SharedMedia>,
    /// Pass as `before` for the next page; none at the end.
    pub next: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DeleteAccount {
    pub password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Media {
    /// Random, unguessable identifier. Knowing it grants read access.
    pub id: String,
    pub mime: String,
    pub name: String,
    pub size: i64,
}

/// A song of the goofysound (Navidrome) library.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    /// Navidrome song id.
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds.
    pub duration: i64,
    pub has_cover: bool,
    /// Signed by the server: grants `GET /api/music/{id}/stream?k=` and `/cover?k=`
    /// without a bearer header, so `<audio>` and `<img>` can use them.
    pub key: String,
}

/// What a member is listening to right now.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Activity {
    pub user_id: i64,
    pub track: Track,
    /// Player name reported by Navidrome, e.g. "SelfHost-hub".
    pub player: String,
    /// Unix time in milliseconds when this track was first seen playing.
    pub since: i64,
}

/// The SelfHost-hub services a Goofy Chat account is linked to.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Links {
    /// goofysound (Navidrome) username, when linked.
    pub navidrome: Option<String>,
    /// FileBrowser username, when linked.
    pub photos: Option<String>,
}

/// `POST /api/links/navidrome` and `POST /api/links/photos`. Verified against the
/// service before anything is stored.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LinkAccount {
    pub username: String,
    pub password: String,
}

/// A photo or video backed up by SelfHost-hub, from `GET /api/photos`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Photo {
    /// Path inside the user's FileBrowser space.
    pub path: String,
    pub name: String,
    pub is_video: bool,
    pub size: i64,
    /// Unix time in milliseconds: taken date when known, else the year/month folder or modified time.
    pub taken: i64,
    /// Signed by the server: grants `GET /api/photos/thumb?path=&k=` without a bearer header.
    pub key: String,
}

/// A page of `GET /api/photos`, newest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PhotoPage {
    pub photos: Vec<Photo>,
    /// Opaque cursor for the next page, none at the end.
    pub next: Option<String>,
}

/// 0.7.0: the photos of one past year taken on today's day and month.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct YearPhotos {
    pub year: i32,
    /// How many years ago (1 = last year).
    pub years_ago: i32,
    /// Newest first, at most [`limits::ON_THIS_DAY_PER_YEAR`].
    pub photos: Vec<Photo>,
}

/// 0.7.0: `GET /api/photos/on-this-day?date=YYYY-MM-DD&tz=<minutes east of UTC>`
/// ("Ce jour-là"). Most recent year first; empty when nothing matches or Photos is
/// not linked.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct OnThisDay {
    pub date: String,
    pub years: Vec<YearPhotos>,
}

/// `POST /api/photos/import`: copies a backed-up photo into Goofy Chat and returns its [`Media`].
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportPhoto {
    pub path: String,
}

/// The message another one answers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Quote {
    pub id: i64,
    /// Empty when the original no longer exists.
    pub sender_name: String,
    pub body: String,
    pub mime: Option<String>,
    pub deleted: bool,
    /// 0.5.0: the quoted message is a sticker.
    #[serde(default)]
    pub sticker: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reaction {
    pub user_id: i64,
    pub emoji: String,
}

/// 0.6.0: temporary large file shared in chat (up to 1 GB, expires after 24 h).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TempFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub expires_at: i64,
    #[serde(default)]
    pub expired: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InitTempUpload {
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InitTempResponse {
    pub id: String,
    pub chunk_size: usize,
    pub expires_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ChunkResponse {
    pub uploaded: u64,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    pub id: i64,
    pub conversation_id: i64,
    pub sender: User,
    pub body: String,
    pub media: Option<Media>,
    /// Unix time in milliseconds.
    pub created_at: i64,
    #[serde(default)]
    pub reply: Option<Quote>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    /// Deleted by its sender: body and media are empty.
    #[serde(default)]
    pub deleted: bool,
    /// A shared song.
    #[serde(default)]
    pub track: Option<Track>,
    /// Unix ms of the last edit by the sender; none if never edited.
    #[serde(default)]
    pub edited_at: Option<i64>,
    /// Members mentioned with "@username" in the body (parsed by the server, sender excluded).
    #[serde(default)]
    pub mentions: Vec<i64>,
    /// 0.5.0: `media` is a sticker: shown large, without a bubble.
    #[serde(default)]
    pub sticker: bool,
    /// 0.5.0: text and stickers drawn over `media` (a photo or video).
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// 0.5.0: the note this message answers.
    #[serde(default)]
    pub note: Option<NoteQuote>,
    /// 0.6.0: temporary 24h large file attachment (up to 1 GB).
    #[serde(default)]
    pub temp_file: Option<TempFile>,
    /// 0.7.0: a line written by the server (member added or left, message pinned).
    /// `sender` is who did it, `body` is empty; it can't be replied to, edited,
    /// reacted to, pinned or deleted, and never notifies.
    #[serde(default)]
    pub system: Option<SystemEvent>,
}

/// 0.7.0: what a system line in a conversation says.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemEvent {
    /// `sender` added these people to the group.
    Added { users: Vec<User> },
    /// `sender` left the group.
    Left,
    /// `sender` pinned the message `message_id` (shown as "X a épinglé un message").
    Pinned { message_id: i64 },
    /// `sender` unpinned the pinned message.
    Unpinned,
}

/// 0.7.0: the pinned message of a conversation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pinned {
    pub message: Message,
    /// Who pinned it.
    pub by: User,
    /// Unix ms.
    pub at: i64,
}

/// 0.7.0: `POST /api/conversations/{id}/members`: adds friends of the caller to a group.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AddMembers {
    pub user_ids: Vec<i64>,
}

/// 0.7.0: `PUT /api/conversations/{id}/pin`: pins a message of the conversation, or
/// unpins with none.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PinMessage {
    pub message_id: Option<i64>,
}

/// `PUT /api/messages/{id}`: new text of one of the caller's messages.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EditMessage {
    pub body: String,
}

/// How far a member has read a conversation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReadMark {
    pub user_id: i64,
    pub message_id: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Conversation {
    pub id: i64,
    /// Empty for a one-to-one conversation.
    pub name: String,
    pub is_group: bool,
    pub members: Vec<User>,
    pub last_message: Option<Message>,
    pub unread: i64,
    #[serde(default)]
    pub reads: Vec<ReadMark>,
    /// One-to-one conversation whose two members are not friends (or blocked either
    /// way): readable, but sending, editing, reacting and calling are refused.
    #[serde(default)]
    pub locked: bool,
    /// 0.7.0: the pinned message, if any (never a deleted or system message).
    #[serde(default)]
    pub pinned: Option<Pinned>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NewConversation {
    pub member_ids: Vec<i64>,
    /// A name makes it a group.
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NewMessage {
    pub body: String,
    pub media_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<i64>,
    /// Navidrome song id to share; needs a linked goofysound account. 0.5.0: may come
    /// with `media_id` (a photo or video with music).
    #[serde(default)]
    pub track_id: Option<String>,
    /// 0.5.0: send one of the caller's stickers (`body`, `media_id` and `track_id` empty).
    #[serde(default)]
    pub sticker_id: Option<i64>,
    /// 0.5.0: layers over `media_id` (needs a photo or video), see [`valid_layers`].
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// 0.5.0: answers this friend's live note (one-to-one conversation with its author).
    #[serde(default)]
    pub note_user_id: Option<i64>,
    /// 0.6.0: completed temporary large file id (`POST /api/temp-files/{id}/finish`).
    #[serde(default)]
    pub temp_file_id: Option<String>,
    /// 0.7.0: with `note_user_id`: a reaction to the note; `body` must be one of
    /// [`REACTIONS`] and nothing else may be attached.
    #[serde(default)]
    pub note_reaction: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct React {
    /// One of [`REACTIONS`], or none to remove the reaction.
    pub emoji: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CallAction {
    Invite,
    Accept,
    Reject,
    /// Also used mid-call to renegotiate (screen sharing).
    Offer,
    Answer,
    Ice,
    Hangup,
    /// Screen sharing started or stopped. Payload: [`ScreenShare`].
    Screen,
}

/// Payload of [`CallAction::Screen`], opaque to the server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ScreenShare {
    pub on: bool,
    /// `MediaStream.id` of the shared screen, so the receiver can tell it from the camera.
    #[serde(default)]
    pub stream: String,
}

// ---- stories ----

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum StoryState {
    /// A video being checked and transcoded by the worker. Only its author sees it.
    #[default]
    Processing,
    /// Visible to friends until `expires_at`.
    Live,
    /// Past its 24 hours: in the author's private archive.
    Archived,
    /// The worker refused or could not process it. Only its author sees it.
    Failed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Story {
    pub id: i64,
    /// The author.
    pub user_id: i64,
    pub is_video: bool,
    pub state: StoryState,
    pub created_at: i64,
    /// Unix ms; meaningful once live.
    pub expires_at: i64,
    /// Video length; [`limits::STORY_PHOTO_MS`] for photos.
    pub duration_ms: i64,
    pub width: i64,
    pub height: i64,
    /// Videos have a JPEG poster (`/api/stories/{id}/poster?k=`).
    pub has_poster: bool,
    /// Signs `GET /api/stories/{id}/media?k=` and `/poster?k=`: a live key (works only
    /// while the story is live) for friends, an archive key in the author's archive.
    pub key: String,
    /// The caller has viewed it.
    pub seen: bool,
    /// The archived copy has been compressed by the worker.
    pub compressed: bool,
    /// For a story shared again from the archive: the archived original.
    pub reshared_from: Option<i64>,
    /// 0.5.0: text and stickers drawn over the media.
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// 0.5.0: the song playing while the story is shown.
    #[serde(default)]
    pub track: Option<Track>,
}

/// One author's live stories, oldest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct StoryReel {
    pub user: User,
    pub stories: Vec<Story>,
    /// At least one story the caller has not viewed.
    pub unseen: bool,
}

/// `POST /api/stories`: publishes an uploaded file (`POST /api/media` first).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NewStory {
    pub media_id: String,
    /// 0.5.0, see [`valid_layers`].
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// 0.5.0: Navidrome song id; needs a linked goofysound account.
    #[serde(default)]
    pub track_id: Option<String>,
}

/// `GET /api/stories/archive?before=`, newest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct StoryPage {
    pub stories: Vec<Story>,
    pub next: Option<i64>,
}

/// Types of the internal API between the chat server and the stories worker
/// (`/internal/...` on `WORKER_BIND`, bearer `WORKER_TOKEN`). Never public.
pub mod worker {
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum JobKind {
        /// A new video story: probe, refuse if too long, transcode for playback, make a poster.
        Prepare,
        /// An expired story: compress heavily for the archive (photo or video).
        Archive,
    }

    /// Encoder settings chosen by the server; the worker applies them as given.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct EncodeProfile {
        /// Longest side of the output, in pixels (never upscaled).
        pub max_side: u32,
        /// Frame rate cap (video).
        pub fps: u32,
        /// x264 CRF (video).
        pub crf: u32,
        /// x264 maxrate in kbit/s, bufsize twice that (video).
        pub max_kbps: u32,
        /// AAC bitrate in kbit/s (video).
        pub audio_kbps: u32,
        /// 1 or 2 (video).
        pub audio_channels: u32,
        /// ffmpeg `-q:v` for JPEG output (photo, poster): 2 best .. 31 worst.
        pub jpeg_q: u32,
        /// Longest side of the poster (video).
        pub poster_side: u32,
        /// Inputs longer than this (plus 500 ms tolerance) are refused (video).
        pub max_duration_ms: i64,
    }

    /// `POST /internal/jobs/claim` answer (204 when there is nothing to do).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct WorkerJob {
        pub id: i64,
        pub kind: JobKind,
        pub is_video: bool,
        /// Mime type of `GET /internal/jobs/{id}/input`.
        pub input_mime: String,
        pub profile: EncodeProfile,
    }

    /// `POST /internal/jobs/{id}/done`, after the outputs were uploaded.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct WorkerResult {
        pub width: i64,
        pub height: i64,
        /// 0 for photos.
        pub duration_ms: i64,
    }

    /// `POST /internal/jobs/{id}/fail`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct WorkerFailure {
        /// For the server log only (English).
        pub error: String,
        /// A transient failure worth retrying (at most 3 attempts in total).
        pub retry: bool,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CallSignal {
    pub call_id: String,
    pub conversation_id: i64,
    pub action: CallAction,
    #[serde(default)]
    pub video: bool,
    /// SDP or ICE candidate, opaque to the server.
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Sent by a client over the WebSocket.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEvent {
    /// Must be the first frame.
    Auth { token: String },
    Call { signal: CallSignal },
    Typing { conversation_id: i64 },
    Ping,
    /// The interface is in use on this device (sent after `Ready` and on every change).
    /// Sockets that never send it (the Android background service, 0.3.0 apps) do not
    /// count as online.
    Active { active: bool },
}

/// Sent by the server over the WebSocket.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Ready,
    Message { message: Message },
    /// An existing message changed: reaction or deletion.
    Update { message: Message },
    /// A conversation appeared, changed or disappeared.
    Conversation { id: i64 },
    Read { conversation_id: i64, mark: ReadMark },
    Typing { conversation_id: i64, user_id: i64 },
    /// A member started or stopped listening (none). Sent to their friends and to
    /// everyone who shares a conversation with them, unless blocked either way.
    Activity { user_id: i64, activity: Option<Activity> },
    Call { from: User, signal: CallSignal },
    Pong,
    /// The friends list or the friend requests of the recipient changed: reload
    /// `/api/friends` and `/api/friends/requests` (and the stories).
    Friends {
        #[serde(default)]
        notice: Option<FriendNotice>,
    },
    /// A friend came online or went offline.
    Presence { user_id: i64, online: bool },
    /// Someone visible to the recipient changed their name, photo, font or colour.
    UserChanged { user: User },
    /// A story appeared or changed state. Friends receive live stories; the author's
    /// devices also receive processing, failed and archived ones.
    Story { story: Story, user: User },
    /// A story was deleted or left the live list (expired).
    StoryGone { id: i64, user_id: i64 },
    /// 0.5.0: a friend (or the recipient on another device) posted or replaced a note.
    Note { entry: NoteEntry },
    /// 0.5.0: a note was deleted. Expiry sends nothing: apps drop notes past `expires_at`.
    NoteGone { user_id: i64 },
    /// 0.5.0: the recipient's sticker library changed on another device: reload `/api/stickers`.
    Stickers,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ApiError {
    pub error: String,
}
