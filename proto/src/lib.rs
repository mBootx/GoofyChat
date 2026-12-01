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
    pub const AVATAR_BYTES: i64 = 100 * MB;
    /// Width and height of an avatar or banner image.
    pub const IMAGE_SIDE: u32 = 4096;
    pub const BANNER_BYTES: i64 = 100 * MB;
    /// Side of the still first frame generated for an animated avatar.
    pub const AVATAR_STILL_SIDE: u32 = 256;
    pub const STORY_PHOTO_BYTES: i64 = 100 * MB;
    pub const STORY_VIDEO_BYTES: i64 = 240 * MB;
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
    /// Characters of a feedback message, and of an admin's note on it.
    pub const FEEDBACK_CHARS: usize = 2000;
    pub const FEEDBACK_NOTE_CHARS: usize = 500;

    // ---- 0.5.0 (docs/contract-0.5.0.md) ----
    /// Width and height of a sticker image (PNG or WebP with transparency).
    pub const STICKER_SIDE: u32 = 512;
    pub const STICKER_BYTES: i64 = 100 * MB;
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
    pub const NOTE_VIDEO_BYTES: i64 = 100 * MB;
    /// Text and sticker layers over one photo or video.
    pub const LAYERS: usize = 20;
    /// Characters of one text layer.
    pub const LAYER_TEXT_CHARS: usize = 200;

    // ---- 0.6.0: profile customization, custom fonts, anthems, temp files ----
    pub const FONT_BYTES: i64 = 100 * MB;
    pub const ANTHEM_BYTES: i64 = 100 * MB;
    pub const PROFILE_STICKERS: usize = 12;
    pub const PROFILE_BADGES: usize = 5;
    pub const PROFILE_LINKS: usize = 6;
    pub const GUESTBOOK_CHARS: usize = 200;
    pub const TEMP_FILE_BYTES: u64 = 5 * 1024 * 1024 * 1024;
    pub const TEMP_CHUNK_BYTES: usize = 4 * 1024 * 1024;
    pub const TEMP_FILE_TTL_MS: i64 = 24 * 3600 * 1000;

    // ---- 0.8.1: posts (docs/contract-0.8.1.md) ----
    /// Photos and videos in one post.
    pub const POST_ITEMS: usize = 10;
    pub const POST_CAPTION_CHARS: usize = 2200;
    /// A post's video (the whole file is encrypted in memory).
    pub const POST_VIDEO_BYTES: i64 = 380 * MB;
    pub const POST_COMMENT_CHARS: usize = 500;
    /// Base64 length of one sealed comment.
    pub const POST_COMMENT_SEALED: usize = 8 * 1024;
    /// Posts per page of a feed.
    pub const POSTS_PAGE: usize = 20;
    /// Comments returned for one post (the newest ones).
    pub const POST_COMMENTS: usize = 500;
    /// 0.8.2: mentions honoured in one comment.
    pub const POST_COMMENT_MENTIONS: usize = 20;
    /// 0.8.2: notifications kept and listed per user.
    pub const NOTICES: usize = 100;
    /// 0.8.2: polls.
    pub const POLL_OPTIONS: usize = 10;
    pub const POLL_QUESTION_CHARS: usize = 300;
    pub const POLL_OPTION_CHARS: usize = 100;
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
    /// E2EE: the note sealed with its author's audience key; the fields above are empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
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
    /// The user's own frame when `avatar_frame` is "custom".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_frame_custom: Option<CustomFrame>,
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
    /// Can read and manage feedback, and promote other admins ([`OWNER_USERNAME`] always is).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_admin: bool,
}

pub mod ui;

// ---- Feedback and admins ----

/// This account is always an admin and cannot lose the role.
pub const OWNER_USERNAME: &str = "mbootx";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Bug,
    Idea,
    #[default]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackStatus {
    #[default]
    Open,
    InProgress,
    Done,
}

/// `POST /api/feedback`, by any signed-in user.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NewFeedback {
    pub kind: FeedbackKind,
    pub body: String,
    /// App version and platform, filled in by the app.
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub platform: String,
}

/// An entry of `GET /api/feedback` (admins only), newest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FeedbackEntry {
    pub id: i64,
    pub kind: FeedbackKind,
    pub body: String,
    pub app_version: String,
    pub platform: String,
    pub created_at: i64,
    pub status: FeedbackStatus,
    /// Note for the other admins.
    pub note: String,
    /// None once the author deleted their account; `author_username` stays.
    pub author: Option<User>,
    pub author_username: String,
    /// The admin who last changed the status, and when.
    pub handled_by: Option<User>,
    pub handled_at: Option<i64>,
}

/// `PUT /api/feedback/{id}`: fields left out stay as they are.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FeedbackUpdate {
    #[serde(default)]
    pub status: Option<FeedbackStatus>,
    #[serde(default)]
    pub note: Option<String>,
}

/// `PUT /api/admins/{user_id}`: grant (to a friend) or revoke the admin role.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AdminChange {
    pub admin: bool,
}

// ---- 0.6.0: profile customization & guestbook ----

pub const NAME_EFFECTS: [&str; 10] =
    ["", "gradient", "shimmer", "neon", "rainbow", "glitch", "fire", "wave", "aurora", "chrome"];
/// "custom": the user's own frame, [`CustomFrame`].
pub const AVATAR_FRAMES: [&str; 14] = [
    "", "neon-spin", "rainbow", "fire", "glitch", "sparkle", "pixel", "cyber", "gold", "aurora", "ice", "love",
    "galaxy", "custom",
];
pub const AVATAR_SHAPES: [&str; 5] = ["circle", "squircle", "hexagon", "diamond", "star"];
/// "custom": the user's own particles, [`CustomParticles`].
pub const PARTICLE_TYPES: [&str; 13] = [
    "", "snow", "embers", "stars", "matrix", "sakura", "confetti", "sparkles", "hearts", "bubbles", "fireflies",
    "rain", "custom",
];

/// A particle effect designed by the user (`particles == "custom"`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CustomParticles {
    /// One of [`CustomParticles::SHAPES`]; "emoji" draws `emoji`.
    pub shape: String,
    /// One or two emoji (at most 16 bytes).
    pub emoji: String,
    /// 1 to 3 colors (hex); empty: a rainbow.
    pub colors: Vec<String>,
    /// 5 to 80.
    pub count: u8,
    /// Pixels, 2 to 28.
    pub size: f32,
    /// 0.1 to 4.
    pub speed: f32,
    /// One of [`CustomParticles::DIRECTIONS`].
    pub direction: String,
    pub spin: bool,
    pub wobble: bool,
    pub twinkle: bool,
    pub glow: bool,
}

impl CustomParticles {
    pub const SHAPES: [&'static str; 7] = ["dot", "star", "heart", "square", "ring", "line", "emoji"];
    pub const DIRECTIONS: [&'static str; 7] = ["down", "up", "left", "right", "float", "burst", "swirl"];

    fn validate(&mut self) -> Result<(), &'static str> {
        if !Self::SHAPES.contains(&self.shape.as_str()) || !Self::DIRECTIONS.contains(&self.direction.as_str()) {
            return Err("Particules perso invalides.");
        }
        self.emoji = self.emoji.trim().to_string();
        if self.emoji.len() > 16 || (self.shape == "emoji" && self.emoji.is_empty()) {
            return Err("Emoji de particule invalide.");
        }
        valid_colors(&mut self.colors)?;
        if !(5..=80).contains(&self.count)
            || !(2.0..=28.0).contains(&self.size)
            || !(0.1..=4.0).contains(&self.speed)
        {
            return Err("Particules perso invalides.");
        }
        Ok(())
    }
}

impl Default for CustomParticles {
    fn default() -> Self {
        CustomParticles {
            shape: "heart".into(),
            emoji: String::new(),
            colors: vec!["#ff5fa2".into(), "#ffd166".into()],
            count: 28,
            size: 8.0,
            speed: 1.0,
            direction: "up".into(),
            spin: false,
            wobble: true,
            twinkle: false,
            glow: true,
        }
    }
}

/// An avatar frame designed by the user (`avatar_frame == "custom"`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CustomFrame {
    /// One of [`CustomFrame::STYLES`].
    pub style: String,
    /// 1 to 3 colors (hex).
    pub colors: Vec<String>,
    /// Ring width in pixels, 2 to 8.
    pub width: u8,
    /// One of [`CustomFrame::ANIMATIONS`].
    pub animation: String,
    /// Seconds per cycle, 0.5 to 10.
    pub speed: f32,
    /// Glow radius in pixels, 0 to 24.
    pub glow: u8,
}

impl CustomFrame {
    pub const STYLES: [&'static str; 6] = ["solid", "dashed", "dotted", "double", "gradient", "conic"];
    pub const ANIMATIONS: [&'static str; 7] = ["none", "spin", "pulse", "breathe", "blink", "wobble", "hue"];

    fn validate(&mut self) -> Result<(), &'static str> {
        if !Self::STYLES.contains(&self.style.as_str()) || !Self::ANIMATIONS.contains(&self.animation.as_str()) {
            return Err("Cadre perso invalide.");
        }
        valid_colors(&mut self.colors)?;
        if self.colors.is_empty() || !(2..=8).contains(&self.width) || !(0.5..=10.0).contains(&self.speed) || self.glow > 24 {
            return Err("Cadre perso invalide.");
        }
        Ok(())
    }
}

impl Default for CustomFrame {
    fn default() -> Self {
        CustomFrame {
            style: "conic".into(),
            colors: vec!["#7c3aed".into(), "#06b6d4".into(), "#f472b6".into()],
            width: 3,
            animation: "spin".into(),
            speed: 3.0,
            glow: 10,
        }
    }
}

fn valid_colors(colors: &mut Vec<String>) -> Result<(), &'static str> {
    if colors.len() > 3 {
        return Err("Trois couleurs au plus.");
    }
    for c in colors.iter_mut() {
        *c = c.trim().to_ascii_lowercase();
        if c.is_empty() || !valid_hex_opt(c) {
            return Err("Couleur hexadécimale invalide.");
        }
    }
    Ok(())
}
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
    // 11. Own designs, used when `particles` / `avatar_frame` is "custom".
    pub custom_particles: Option<CustomParticles>,
    pub custom_frame: Option<CustomFrame>,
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
            custom_particles: None,
            custom_frame: None,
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
        if let Some(p) = &mut self.custom_particles {
            p.validate()?;
        }
        if let Some(f) = &mut self.custom_frame {
            f.validate()?;
        }
        if self.particles == "custom" && self.custom_particles.is_none() {
            return Err("Particules perso manquantes.");
        }
        if self.avatar_frame == "custom" && self.custom_frame.is_none() {
            return Err("Cadre perso manquant.");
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
    /// E2EE: the entry sealed with the profile owner's audience key (friends only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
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
    /// E2EE: the private profile sealed with the user's audience key (to friends and to
    /// oneself). Once set, `bio`, `banner` and `custom` stay empty on the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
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
    /// E2EE: the friend's sealed private profile (name effects, frame... live inside).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_profile: Option<String>,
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

/// A song found by the Downtify downloader (`GET /api/downtify/search?q=`): not in the
/// library yet.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DowntifySong {
    /// YouTube Music / Spotify page of the song, given back to download it.
    pub url: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds.
    pub duration: i64,
    /// Cover picture on the music service (shown as is, may be empty).
    pub cover_url: String,
}

/// `POST /api/downtify/download`: downloads a song into the goofysound library.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DowntifyDownload {
    pub url: String,
    pub title: String,
    pub artist: String,
}

/// A download in progress (`GET /api/downtify/jobs/{id}`, poll every few seconds).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DowntifyJob {
    pub id: String,
    /// "pending", "done" (then `track` is the song in the library) or "failed".
    pub state: String,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub error: String,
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
    /// E2EE migration: re-encrypted from pre-0.7.0 plaintext history ("importé").
    #[serde(default)]
    pub imported: bool,
    /// 0.8.2, app only (from the encrypted content, never from the server): a shared post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<SharedPost>,
    /// 0.8.2, app only: a poll, with the votes so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// 0.8.2, app only: a call's line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<CallLog>,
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
    /// E2EE: membership epoch of the conversation secret (0 before the first one).
    #[serde(default)]
    pub epoch: u32,
    /// E2EE: no valid delivery token (new conversation or membership changed): a member
    /// must post a new epoch (`PUT /api/conversations/{id}/delivery`) before anyone posts.
    #[serde(default)]
    pub needs_rotation: bool,
    /// E2EE: the newest event that is not deleted.
    #[serde(default)]
    pub last_event: Option<e2ee::Event>,
    /// E2EE: counting events after the caller's read mark. The server does not know who
    /// sent them, so the caller's own events are included: the app subtracts them.
    #[serde(default)]
    pub event_unread: i64,
    /// E2EE: read marks on events (`message_id` is an event id).
    #[serde(default)]
    pub event_reads: Vec<ReadMark>,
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
    /// E2EE: the song itself, put inside the encrypted message by the app (the server
    /// never learns which song was shared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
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
    /// E2EE: media, poster, size, layers and song sealed with the author's audience key.
    /// Such a story is never served by `/media` or `/poster`: its files are blobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
    /// Filled by the app from `sealed`: the story file and the video poster (`e:` ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<Media>,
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
    /// Group calls: the one participant an offer, answer or ICE candidate is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<i64>,
    /// Set by the server on every signal of a group conversation's call (a mesh: each
    /// participant has one connection with each other participant).
    #[serde(default)]
    pub group: bool,
}

/// Most people in one group call: every participant sends their audio and video to
/// every other one.
pub const GROUP_CALL_MAX: usize = 8;

/// 0.8.1: a group conversation's ongoing call, as its members see it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GroupCallInfo {
    pub call_id: String,
    pub video: bool,
    /// User ids, the one who started it first.
    pub participants: Vec<i64>,
    /// Unix ms when it started.
    pub since: i64,
}

// ---- 0.8.1: posts (docs/contract-0.8.1.md) ----

/// A post: caption and files sealed with the author's audience key (purpose `post`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Post {
    pub id: i64,
    pub author: User,
    pub created_at: i64,
    pub sealed: String,
    pub likes: i64,
    /// The caller likes it.
    pub liked: bool,
    pub comments: i64,
    /// 0.8.2: shown first on its author's profile (one pinned post per author).
    #[serde(default)]
    pub pinned: bool,
    /// 0.8.2: unix ms of the last caption edit.
    #[serde(default)]
    pub edited_at: Option<i64>,
}

/// `GET /api/posts?before=` and `GET /api/users/{id}/posts?before=`, newest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PostPage {
    pub posts: Vec<Post>,
    pub next: Option<i64>,
    /// 0.8.2, profiles only, first page only: the pinned post (also in `posts` where its
    /// date puts it, on whichever page that is).
    #[serde(default)]
    pub pinned: Option<Post>,
}

/// A comment, sealed with the post author's audience key (purpose `post_comment`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PostComment {
    pub id: i64,
    pub post_id: i64,
    pub author: User,
    pub created_at: i64,
    pub sealed: String,
    /// 0.8.2: the comment it answers (same post).
    #[serde(default)]
    pub reply_to: Option<i64>,
}

/// 0.8.2: `POST /api/posts/{id}/comments`. `reply_to` and `mentions` are plaintext so the
/// server can notify; the text stays sealed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct NewPostComment {
    pub blob: String,
    #[serde(default)]
    pub reply_to: Option<i64>,
    /// Users mentioned with "@username"; only those who can see the post are notified.
    #[serde(default)]
    pub mentions: Vec<i64>,
}

/// 0.8.2: `PUT /api/posts/{id}/pin`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct PinPost {
    pub pinned: bool,
}

/// 0.8.2: what happened around the recipient's posts and comments (Activité tab).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// `actor` likes the recipient's post.
    Like,
    /// `actor` commented on the recipient's post.
    Comment,
    /// `actor` answered the recipient's comment.
    Reply,
    /// `actor` mentioned the recipient in a comment.
    Mention,
}

/// 0.8.2: one notification. Comments are sealed, so their text is not part of it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Notice {
    pub id: i64,
    pub kind: NoticeKind,
    pub actor: User,
    pub post_id: i64,
    /// The comment of `Comment`, `Reply` and `Mention`.
    #[serde(default)]
    pub comment_id: Option<i64>,
    pub created_at: i64,
    pub read: bool,
}

/// 0.8.2: `GET /api/notices`: the newest notifications and how many are unread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Notices {
    pub notices: Vec<Notice>,
    pub unread: i64,
}

/// 0.8.2: a group call ended. The app of `last` (the last one to leave) writes the call
/// line in the conversation, encrypted like any message.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GroupCallEnded {
    pub call_id: String,
    pub video: bool,
    /// Unix ms.
    pub since: i64,
    pub ended_at: i64,
    /// Everyone who was in it at some point.
    pub people: i64,
    pub last: i64,
}

/// 0.8.2: a post shared in a conversation (inside the encrypted message). Whoever is not
/// a friend of its author sees "Publication non disponible".
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SharedPost {
    pub post_id: i64,
    pub author_id: i64,
}

/// 0.8.2: a poll in a group conversation (inside the encrypted message). `votes` is
/// filled by the app from the vote events; senders leave it empty.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Poll {
    pub question: String,
    pub options: Vec<String>,
    /// Several answers allowed.
    pub multi: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub votes: Vec<PollVote>,
}

/// 0.8.2: one member's current answer to a poll (indexes into `Poll::options`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PollVote {
    pub user_id: i64,
    pub choices: Vec<u32>,
}

/// 0.8.2: the line a call leaves in its conversation (inside the encrypted message).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct CallLog {
    pub video: bool,
    pub group: bool,
    /// 0: nobody answered.
    pub duration_ms: i64,
    /// Group calls: everyone who was in it.
    pub people: i64,
}

/// `PUT` / `DELETE /api/posts/{id}/like`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct PostLikes {
    pub likes: i64,
    pub liked: bool,
}

/// Sent by a client over the WebSocket.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEvent {
    /// Must be the first frame. `version`: the app version (E2EE releases refuse older
    /// apps, see [`e2ee::VERSION_HEADER`]).
    Auth {
        token: String,
        #[serde(default)]
        version: String,
    },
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
    /// E2EE: an encrypted event was posted (to every member, its sender included: the
    /// server does not know who sent it).
    Event { event: e2ee::Event },
    /// E2EE: an event was deleted by whoever held its delete secret.
    EventDeleted { conversation_id: i64, id: i64 },
    /// E2EE: a member's read mark on events moved.
    EventsRead { conversation_id: i64, mark: ReadMark },
    /// E2EE: new to-device messages for one of the recipient's devices: fetch them.
    ToDevice,
    /// E2EE: the devices or the master key of `user_id` changed: reload their keys.
    Devices { user_id: i64 },
    /// E2EE: the delivery token of a conversation was revoked (membership changed): a
    /// member must post a new epoch and send the new secret to every member device.
    Rotate { conversation_id: i64 },
    /// E2EE: an existing device approved a pending device-link request of this account.
    DeviceLink,
    /// E2EE: this app version is too old for the server; the socket closes after this.
    Outdated,
    /// Admins only: the feedback list changed. `from` is set when someone sent a new one.
    Feedback {
        #[serde(default)]
        from: Option<User>,
    },
    /// 0.8.1: a group conversation's call started, changed (joined, left) or ended (none).
    /// Sent to its members, and after `Ready` for every call under way.
    GroupCall {
        conversation_id: i64,
        call: Option<GroupCallInfo>,
        /// 0.8.2: set when the call just ended.
        #[serde(default)]
        ended: Option<GroupCallEnded>,
    },
    /// 0.8.1: posts. Sent to the author and the author's friends.
    Post { post: Post },
    PostGone { id: i64 },
    /// `user` liked (or no longer likes) post `id`, which now has `likes`.
    PostLiked { id: i64, likes: i64, user: User, liked: bool },
    PostCommented { comment: PostComment, comments: i64 },
    PostCommentGone { post_id: i64, id: i64, comments: i64 },
    /// 0.8.2: a new notification for the recipient, with their unread count.
    Notice { notice: Notice, unread: i64 },
    /// 0.8.2: the recipient's notifications were read or taken back (unliked, comment
    /// deleted): their unread count now.
    Notices { unread: i64 },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ApiError {
    pub error: String,
}

/// End-to-end encryption API (`docs/plan-e2ee.md`). The server stores and routes what
/// the app's `crypto` crate produces; it never reads it. Keys, signatures and blobs are
/// unpadded standard base64.
pub mod e2ee {
    use serde::{Deserialize, Serialize};

    /// Request header: the app version (`major.minor.patch`). Requests with a session or a
    /// delivery token, and sign-in, are refused with 426 when it is older than the
    /// server's `MIN_APP_VERSION`.
    pub const VERSION_HEADER: &str = "x-app-version";
    /// Request header of `POST /api/conversations/{id}/events`, instead of a session.
    pub const DELIVERY_HEADER: &str = "x-delivery-token";
    /// Request header of `DELETE /api/conversations/{id}/events/{event}`.
    pub const DELETE_HEADER: &str = "x-delete-secret";

    pub mod limits {
        /// Devices per account.
        pub const DEVICES: usize = 10;
        /// One-time keys stored per device.
        pub const ONE_TIME_KEYS: usize = 100;
        /// Base64 length of one event blob.
        pub const EVENT_BYTES: usize = 256 * 1024;
        /// Blobs one event may reference.
        pub const EVENT_REFS: usize = 50;
        /// JSON length of one to-device envelope.
        pub const TO_DEVICE_BYTES: usize = 64 * 1024;
        /// Messages per `POST /api/to-device`, and per fetch.
        pub const TO_DEVICE_BATCH: usize = 100;
        /// Undelivered to-device messages are dropped after this.
        pub const TO_DEVICE_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
        /// Base64 length of the key backup.
        pub const BACKUP_BYTES: usize = 8 * 1024 * 1024;
        /// Base64 length of the account data blob.
        pub const ACCOUNT_DATA_BYTES: usize = 1024 * 1024;
        /// Blobs the account data may reference (sticker library...).
        pub const ACCOUNT_REFS: usize = 1000;
        /// Base64 length of a sealed profile, note, story or guestbook entry.
        pub const SEALED_BYTES: usize = 512 * 1024;
        /// Blobs one of them may reference.
        pub const SEALED_REFS: usize = 50;
        /// Lifetime of a pending device-link code (5 minutes).
        pub const DEVICE_LINK_TTL_MS: i64 = 5 * 60 * 1000;
        /// Base64 length of a device-link request (keys + OTK).
        pub const DEVICE_LINK_REQ_BYTES: usize = 16 * 1024;
        /// Grace window before remaining pre-0.7.0 plaintext is automatically wiped (30 days).
        pub const LEGACY_CUTOVER_MS: i64 = 30 * 24 * 3600 * 1000;
        /// Messages imported per `POST /api/legacy/conversations/{id}/import` batch.
        pub const LEGACY_IMPORT_BATCH: usize = 50;
        /// Lease time for `POST /api/legacy/conversations/{id}/claim` (5 minutes).
        pub const LEGACY_CLAIM_TTL_MS: i64 = 5 * 60 * 1000;
    }

    /// Shape of an encrypted file as `crypto::media` writes it, so the server can refuse
    /// anything else: `"GCM1"`, a 16-byte prefix, then whole sealed chunks.
    pub mod blob {
        pub const MAGIC: &[u8; 4] = b"GCM1";
        pub const HEADER: u64 = 20;
        pub const SEALED_CHUNK: u64 = 64 * 1024 + 16;

        pub fn valid_len(len: u64) -> bool {
            len > HEADER && (len - HEADER) % SEALED_CHUNK == 0
        }
    }

    /// A device's public keys, signed by the device and by its user's master key. Same
    /// JSON as `crypto::identity::SignedDevice`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct DeviceKeys {
        pub user_id: i64,
        pub device_id: String,
        pub curve25519: String,
        pub ed25519: String,
        pub device_signature: String,
        pub master_signature: String,
    }

    /// Same JSON as `crypto::olm::SignedOneTimeKey`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct OneTimeKey {
        pub key_id: String,
        pub key: String,
        pub signature: String,
    }

    /// `PUT /api/keys/master`: the caller's master signing key (public part). Set once;
    /// `replace` starts over after a lost passphrase: every device, one-time key and the
    /// key backup of the account are deleted, and friends see a key change.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct MasterKey {
        pub public_key: String,
        #[serde(default)]
        pub replace: bool,
        /// The account password, required with `replace`.
        #[serde(default)]
        pub password: String,
    }

    /// `POST /api/keys/devices`: publishes the device of the calling session (the session
    /// is bound to it from now on) with its first keys.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct NewDevice {
        pub device: DeviceKeys,
        /// Shown in "Appareils", e.g. "Android", "Windows".
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub one_time_keys: Vec<OneTimeKey>,
        #[serde(default)]
        pub fallback_key: Option<OneTimeKey>,
    }

    /// `GET /api/keys/devices`: the caller's devices.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct OwnDevice {
        pub keys: DeviceKeys,
        pub name: String,
        pub created_at: i64,
        /// Last fetch of its to-device messages.
        pub last_seen: i64,
        /// The device of the calling session.
        pub current: bool,
    }

    /// `PUT /api/keys/devices/{device_id}`: renames one of the caller's devices.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct RenameDevice {
        pub name: String,
    }

    /// `POST /api/keys/link`: a new device waiting to be linked by QR or 6-word code.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct NewDeviceLink {
        pub code_hash: String,
        pub request: String,
    }

    /// `GET /api/keys/link/{code_hash}`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct DeviceLink {
        pub request: String,
        #[serde(default)]
        pub answer: Option<String>,
    }

    /// `PUT /api/keys/link/{code_hash}`: an existing device approves the link.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ApproveDeviceLink {
        pub answer: String,
    }

    /// `GET /api/users/{id}/keys`: for the user, their friends and people sharing a
    /// conversation with them. Apps check every device against the master key they
    /// pinned for this user, never against this one alone.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct UserKeys {
        pub user_id: i64,
        pub master_key: Option<String>,
        pub devices: Vec<DeviceKeys>,
    }

    /// `POST /api/keys/one-time`: more keys for the calling session's device.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct UploadKeys {
        #[serde(default)]
        pub one_time_keys: Vec<OneTimeKey>,
        /// Replaces the fallback key, handed out when no one-time key is left.
        #[serde(default)]
        pub fallback_key: Option<OneTimeKey>,
    }

    /// One-time keys the server holds for the calling session's device.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct KeyCount {
        pub one_time_keys: i64,
        pub has_fallback: bool,
    }

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct DeviceRef {
        pub user_id: i64,
        pub device_id: String,
    }

    /// `POST /api/keys/claim`: one key per device, to open Olm sessions.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Claim {
        pub devices: Vec<DeviceRef>,
    }

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ClaimedKey {
        pub user_id: i64,
        pub device_id: String,
        /// None when the device has no key left at all.
        pub key: Option<OneTimeKey>,
        /// `key` is the device's fallback key (reused until the device replaces it).
        pub fallback: bool,
    }

    /// An Olm message for one device. Same JSON as `crypto::olm::Envelope`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Envelope {
        pub sender_key: String,
        pub kind: u8,
        pub body: String,
    }

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct OutgoingToDevice {
        pub user_id: i64,
        pub device_id: String,
        pub envelope: Envelope,
    }

    /// `POST /api/to-device`, from the calling session's device.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct SendToDevice {
        pub messages: Vec<OutgoingToDevice>,
    }

    /// `GET /api/to-device?after=`: messages for the calling session's device, oldest
    /// first. `after` acknowledges (deletes) every message up to that id.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ToDeviceMessage {
        pub id: i64,
        pub sender_user: i64,
        pub sender_device: String,
        pub envelope: Envelope,
        pub created_at: i64,
    }

    /// `GET /api/keys/backup` (404 when there is none).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct KeyBackup {
        /// `crypto::backup::WrappedKey`: the backup key wrapped by the passphrase.
        pub wrapped: serde_json::Value,
        /// `crypto::backup::seal_backup` output.
        pub backup: String,
        pub version: i64,
        pub updated_at: i64,
    }

    /// `PUT /api/keys/backup`: replaces the backup if `expected_version` is the current
    /// version (0 for none); 409 otherwise (another device saved first: merge and retry).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct PutKeyBackup {
        pub wrapped: serde_json::Value,
        pub backup: String,
        pub expected_version: i64,
    }

    /// `GET /api/keys/account-data` (404 when there is none): the sticker library and
    /// synced settings, sealed by the app.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct AccountData {
        pub data: String,
        pub version: i64,
        pub updated_at: i64,
    }

    /// `PUT /api/keys/account-data`, same versioning as the backup. `refs`: the blobs it
    /// uses, kept on the server as long as the account data names them.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct PutAccountData {
        pub data: String,
        pub expected_version: i64,
        #[serde(default)]
        pub refs: Vec<String>,
    }

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Versioned {
        pub version: i64,
    }

    /// `POST /api/blobs` (raw body, an encrypted file): its id. Blobs are read by their
    /// unguessable id (`GET /api/blobs/{id}`, Range supported), like media.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Blob {
        pub id: String,
        pub size: i64,
    }

    /// `PUT /api/conversations/{id}/delivery`: a member starts epoch `epoch` (exactly the
    /// current one + 1) with the hash of its delivery token. 409 when someone else did
    /// first: use their secret (it arrives over Olm).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct SetDelivery {
        pub epoch: u32,
        /// `crypto::group::ConversationSecret::delivery_hash`: SHA-256, lowercase hex.
        pub delivery_hash: String,
    }

    /// `POST /api/conversations/{id}/events` with [`DELIVERY_HEADER`] and no session.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct NewEvent {
        /// `ConversationSecret::seal` output; its first 4 bytes are the current epoch.
        pub blob: String,
        /// SHA-256 (lowercase hex) of a secret the sender keeps to delete the event.
        #[serde(default)]
        pub delete_hash: Option<String>,
        /// Blobs the event uses (kept while it exists, deleted with it).
        #[serde(default)]
        pub refs: Vec<String>,
        /// Counts as unread and notifies (a message); false for reactions, edits, pins.
        #[serde(default)]
        pub counts: bool,
    }

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct PostedEvent {
        pub id: i64,
        pub created_at: i64,
    }

    /// An encrypted event of a conversation. No sender: it is inside the blob.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Event {
        pub id: i64,
        pub conversation_id: i64,
        pub created_at: i64,
        /// Empty once deleted.
        pub blob: String,
        pub counts: bool,
        pub deleted: bool,
    }

    /// `POST /api/conversations/{id}/events/read`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ReadEvents {
        pub up_to: i64,
    }

    /// `GET /api/keys/audience`: the caller's audience key epoch (0 before the first).
    /// `needs_rotation`: a friendship ended or someone was blocked since that epoch: seal
    /// nothing more with it.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct AudienceState {
        pub epoch: u32,
        pub needs_rotation: bool,
    }

    /// `PUT /api/keys/audience`: a device of the caller starts epoch `epoch` (exactly the
    /// current one + 1). 409 when another device did first: its key arrives over Olm.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct SetAudience {
        pub epoch: u32,
    }

    /// Something sealed with the author's audience key (`crypto::audience`): the private
    /// profile (`PUT /api/me/sealed`), a note (`PUT /api/notes/sealed`), a story
    /// (`POST /api/stories/sealed`) or a guestbook entry
    /// (`POST /api/users/{id}/guestbook/sealed`, sealed with the profile owner's key).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct Sealed {
        /// Base64; its first 4 bytes are the audience epoch.
        pub blob: String,
        /// The encrypted files it uses (kept while it exists).
        #[serde(default)]
        pub refs: Vec<String>,
        /// Profile only: whether friends may write in the guestbook (the server enforces it).
        #[serde(default)]
        pub guestbook_open: bool,
    }

    /// `GET /api/legacy/status`: pre-0.7.0 plaintext items waiting for this user's app to
    /// encrypt and re-upload before the 30-day automatic wipe (`cutoff_at`, unix ms).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct LegacyStatus {
        /// Conversation ids of the caller that still have unmigrated plaintext messages.
        pub conversations: Vec<i64>,
        /// Own profile still has unsealed private fields (`bio`, `banner`, fonts or `custom`).
        pub has_profile: bool,
        /// Own live note is still plaintext.
        pub has_note: bool,
        /// Legacy stickers in `GET /api/stickers`.
        pub stickers: usize,
        /// Own live or archived stories that are still plaintext.
        pub stories: Vec<crate::Story>,
        /// Plaintext guestbook entries written on the caller's own profile wall.
        pub guestbook: Vec<crate::GuestbookEntry>,
        /// Unix ms when the server will wipe all remaining plaintext automatically.
        pub cutoff_at: i64,
    }

    /// `POST /api/legacy/conversations/{id}/claim`.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ClaimLegacy {
        pub claimed: bool,
    }

    /// Legacy pin of a conversation before migration, returned with the first page.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct LegacyPin {
        pub message_id: i64,
        pub by: i64,
        pub at: i64,
    }

    /// `GET /api/legacy/conversations/{id}/messages?after=`: chronological page of
    /// plaintext messages (`system` lines excluded; those stay as membership lines).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct LegacyMessages {
        pub messages: Vec<crate::Message>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub pinned: Option<LegacyPin>,
    }

    /// One re-encrypted legacy event inside [`ImportLegacy`].
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct ImportedEvent {
        pub created_at: i64,
        pub blob: String,
        #[serde(default)]
        pub refs: Vec<String>,
    }

    /// `POST /api/legacy/conversations/{id}/import`: uploads a batch of re-encrypted events
    /// (`counts = false`) and optionally finishes the conversation's migration (`done`),
    /// wiping its plaintext messages and files.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct ImportLegacy {
        #[serde(default)]
        pub events: Vec<ImportedEvent>,
        #[serde(default)]
        pub done: bool,
    }

    /// Event ids assigned by `POST /api/legacy/conversations/{id}/import`, in input order.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
    pub struct ImportedBatch {
        pub ids: Vec<i64>,
    }

    /// `major.minor.patch` as numbers; anything after a `-` or `+` is ignored.
    pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
        let core = text.trim().split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
        let version = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    /// Whether `version` (missing, or unreadable, counts as too old) is below `minimum`.
    pub fn too_old(minimum: &str, version: Option<&str>) -> bool {
        match (parse_version(minimum), version.and_then(parse_version)) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(min), Some(got)) => got < min,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn versions() {
            assert_eq!(parse_version("0.7.0"), Some((0, 7, 0)));
            assert_eq!(parse_version(" 1.10.2-beta "), Some((1, 10, 2)));
            assert_eq!(parse_version("1.2"), None);
            assert_eq!(parse_version("1.2.3.4"), None);
            assert!(too_old("0.7.0", Some("0.6.2")));
            assert!(too_old("0.7.0", None));
            assert!(too_old("0.7.0", Some("garbage")));
            assert!(!too_old("0.7.0", Some("0.7.0")));
            assert!(!too_old("0.7.0", Some("0.10.0")));
            assert!(!too_old("", Some("0.1.0")), "no minimum");
        }

        #[test]
        fn blob_lengths() {
            assert!(blob::valid_len(20 + 65552));
            assert!(blob::valid_len(20 + 3 * 65552));
            assert!(!blob::valid_len(20));
            assert!(!blob::valid_len(20 + 65551));
        }
    }
}
