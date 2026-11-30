//! Profiles: editing one's own (photo, banner, bio, name font and colour), viewing
//! someone's, the photos shared with them, and the friends search.

use crate::{
    account::{announce, conversations_of},
    auth::{now_ms, user_by_id, Auth, UserRow, USER_COLS},
    error::{bad, not_found, Error, Result},
    friends, imaging, media, music, presence,
    state::AppState,
    stickers,
};
use axum::{
    extract::{Multipart, Path, Query, State},
    http::StatusCode,
    Json,
};
use proto::*;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

/// Copies public summary cosmetics from `profile_custom` JSON onto `User`.
pub fn hydrate_user_cosmetics(user: &mut User, custom_json: &str) {
    if custom_json.trim().is_empty() || custom_json == "{}" {
        if user.avatar_shape.is_empty() {
            user.avatar_shape = "circle".into();
        }
        return;
    }
    if let Ok(custom) = serde_json::from_str::<ProfileCustom>(custom_json) {
        user.name_effect = custom.name_effect;
        user.name_color_2 = custom.name_color_2;
        user.avatar_frame = custom.avatar_frame;
        user.avatar_frame_color = custom.avatar_frame_color;
        user.avatar_frame_custom = custom.custom_frame.filter(|_| user.avatar_frame == "custom");
        user.avatar_shape = if custom.avatar_shape.is_empty() {
            "circle".into()
        } else {
            custom.avatar_shape
        };
        user.status_emoji = custom.status_emoji;
    }
}

/// Trimmed, with Windows line ends folded; at most 300 characters and 8 lines.
pub fn normalize_bio(input: &str) -> Option<String> {
    let bio = input.replace("\r\n", "\n").replace('\r', "\n");
    let bio = bio.trim().to_string();
    let ok = bio.chars().count() <= limits::BIO_CHARS && bio.split('\n').count() <= limits::BIO_LINES;
    ok.then_some(bio)
}

pub fn detect_font_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    if bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"true") {
        Some("font/ttf")
    } else if bytes.starts_with(b"OTTO") {
        Some("font/otf")
    } else if bytes.starts_with(b"wOF2") {
        Some("font/woff2")
    } else {
        None
    }
}

pub fn looks_like_mp3(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    if bytes.starts_with(b"ID3") {
        return true;
    }
    bytes
        .windows(2)
        .take(4096)
        .any(|w| w[0] == 0xFF && (w[1] & 0xE0) == 0xE0)
}

async fn read_limited_part(mut multipart: Multipart, max: usize) -> Result<(String, Vec<u8>)> {
    let mut field = multipart
        .next_field()
        .await
        .map_err(|_| bad("Envoi invalide."))?
        .ok_or_else(|| bad("Fichier manquant."))?;
    let name: String = field.file_name().unwrap_or("fichier").chars().take(120).collect();
    let mut buf = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| bad("Envoi interrompu."))? {
        if buf.len() + chunk.len() > max {
            return Err(media::too_large("Fichier trop volumineux."));
        }
        buf.extend_from_slice(&chunk);
    }
    if buf.is_empty() {
        return Err(bad("Fichier vide."));
    }
    Ok((name, buf))
}

pub async fn upload_font(
    State(state): State<AppState>,
    Auth(user): Auth,
    multipart: Multipart,
) -> Result<Json<Media>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    if !state.allow(user.id.to_string(), "upload-font", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop d'envois, patientez.".into()));
    }
    let (name, bytes) = read_limited_part(multipart, limits::FONT_BYTES as usize).await?;
    let mime = detect_font_mime(&bytes)
        .ok_or_else(|| bad("Format de police invalide (.ttf, .otf ou .woff2 requis)."))?;
    let rem = media::remaining(&state, user.id).await?;
    if bytes.len() as u64 > rem {
        return Err(media::too_large("Espace de stockage épuisé."));
    }
    let id = media::store(&state, user.id, mime, &name, &bytes).await?;
    Ok(Json(Media {
        id,
        mime: mime.into(),
        name,
        size: bytes.len() as i64,
    }))
}

pub async fn upload_anthem_audio(
    State(state): State<AppState>,
    Auth(user): Auth,
    multipart: Multipart,
) -> Result<Json<Media>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    if !state.allow(user.id.to_string(), "upload-anthem", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop d'envois, patientez.".into()));
    }
    let (name, bytes) = read_limited_part(multipart, limits::ANTHEM_BYTES as usize).await?;
    if !looks_like_mp3(&bytes) {
        return Err(bad("Fichier audio MP3 invalide."));
    }
    let rem = media::remaining(&state, user.id).await?;
    if bytes.len() as u64 > rem {
        return Err(media::too_large("Espace de stockage épuisé."));
    }
    let id = media::store(&state, user.id, "audio/mpeg", &name, &bytes).await?;
    Ok(Json(Media {
        id,
        mime: "audio/mpeg".into(),
        name,
        size: bytes.len() as i64,
    }))
}

/// Mime and size of a media row owned by `user`.
async fn owned(state: &AppState, user: i64, id: &str) -> Result<Option<(String, i64)>> {
    Ok(sqlx::query_as("SELECT mime, size FROM media WHERE id = ? AND owner_id = ?")
        .bind(id)
        .bind(user)
        .fetch_optional(&state.db)
        .await?)
}

/// Records the format found by decoding, when the uploader declared another one.
async fn fix_mime(state: &AppState, id: &str, declared: &str, info: &imaging::Info) -> Result<()> {
    if declared != info.mime() {
        sqlx::query("UPDATE media SET mime = ? WHERE id = ?").bind(info.mime()).bind(id).execute(&state.db).await?;
    }
    Ok(())
}

/// Checks a new profile photo; returns the PNG still when it is animated.
async fn check_avatar(state: &AppState, user: i64, id: &str) -> Result<Option<Vec<u8>>> {
    let refused = || bad("Choisissez une image JPEG, PNG, WebP ou GIF de 8 Mo au plus.");
    let (mime, size) = owned(state, user, id).await?.ok_or_else(refused)?;
    if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp" | "image/gif")
        || size > limits::AVATAR_BYTES
    {
        return Err(refused());
    }
    let bytes = media::read(state, id).await?;
    let checked = imaging::run(state, move || imaging::avatar(&bytes)).await?.ok_or_else(refused)?;
    fix_mime(state, id, &mime, &checked.info).await?;
    Ok(checked.still)
}

/// Checks an uploaded font (`POST /api/me/font`) used for the name or the profile card.
async fn check_font(state: &AppState, user: i64, id: &str) -> Result<()> {
    let (mime, size) = owned(state, user, id).await?.ok_or_else(|| bad("Police personnalisée introuvable."))?;
    if !matches!(mime.as_str(), "font/ttf" | "font/otf" | "font/woff2") || size > limits::FONT_BYTES {
        return Err(bad("Fichier de police invalide."));
    }
    Ok(())
}

async fn check_banner(state: &AppState, user: i64, id: &str) -> Result<()> {
    let refused = || bad("Choisissez une bannière JPEG, PNG ou WebP de 8 Mo au plus.");
    let (mime, size) = owned(state, user, id).await?.ok_or_else(refused)?;
    if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp") || size > limits::BANNER_BYTES {
        return Err(refused());
    }
    let bytes = media::read(state, id).await?;
    let info = imaging::run(state, move || {
        imaging::probe(&bytes).filter(|i| i.format != image::ImageFormat::WebP || !imaging::webp_animated(&bytes))
    })
    .await?
    .filter(|i| {
        i.format != image::ImageFormat::Gif && i.width <= limits::IMAGE_SIDE && i.height <= limits::IMAGE_SIDE
    })
    .ok_or_else(refused)?;
    fix_mime(state, id, &mime, &info).await
}

pub async fn update_profile(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<Profile>,
) -> Result<Json<User>> {
    if state.e2ee_cutover()
        && (input.bio.is_some()
            || input.banner_id.is_some()
            || input.remove_banner
            || input.name_font.is_some()
            || input.name_color.is_some()
            || input.name_font_media.is_some()
            || input.remove_name_font_media
            || input.profile_font.is_some()
            || input.profile_font_media.is_some()
            || input.remove_profile_font_media
            || input.custom.is_some())
    {
        return Err(crate::legacy::retired());
    }
    let display_name = input.display_name.trim().to_string();
    if !(1..=40).contains(&display_name.chars().count()) {
        return Err(bad("Nom affiché : 1 à 40 caractères."));
    }
    let bio = match &input.bio {
        Some(b) => Some(normalize_bio(b).ok_or_else(|| bad("Bio : 300 caractères et 8 lignes au plus."))?),
        None => None,
    };
    if input.name_font.as_deref().is_some_and(|f| !valid_name_font(f)) {
        return Err(bad("Police inconnue."));
    }
    if input.profile_font.as_deref().is_some_and(|f| !valid_font(f)) {
        return Err(bad("Police du profil inconnue."));
    }
    let name_color = input.name_color.map(|c| c.to_ascii_lowercase());
    if name_color.as_deref().is_some_and(|c| !valid_name_color(c)) {
        return Err(bad("Couleur inconnue."));
    }
    let mut custom_json: Option<String> = None;
    let mut custom_media: Vec<(String, &'static str)> = Vec::new();
    if let Some(mut custom) = input.custom {
        custom.validate().map_err(bad)?;
        match &mut custom.anthem {
            Some(ProfileAnthem::Track { track, .. }) => {
                *track = music::lookup(&state, user.id, &track.id).await?;
            }
            Some(ProfileAnthem::Audio { media_id, .. }) => {
                let (mime, _): (String, i64) = owned(&state, user.id, media_id)
                    .await?
                    .ok_or_else(|| bad("Audio d'hymne introuvable."))?;
                if !mime.starts_with("audio/") {
                    return Err(bad("Fichier audio requis pour l'hymne."));
                }
                custom_media.push((media_id.clone(), "anthem"));
            }
            None => {}
        }
        for s in &custom.stickers {
            let in_lib: Option<(i64,)> = sqlx::query_as(
                "SELECT 1 FROM stickers WHERE owner_id = ? AND media_id = ?
                 UNION ALL
                 SELECT 1 FROM profile_media WHERE user_id = ? AND media_id = ? AND kind = 'sticker'
                 LIMIT 1",
            )
            .bind(user.id)
            .bind(&s.media_id)
            .bind(user.id)
            .bind(&s.media_id)
            .fetch_optional(&state.db)
            .await?;
            if in_lib.is_none() {
                return Err(bad("Sticker introuvable dans votre bibliothèque."));
            }
            custom_media.push((s.media_id.clone(), "sticker"));
        }
        custom_json = Some(serde_json::to_string(&custom).map_err(|_| bad("Personnalisation invalide."))?);
    }
    if !state.allow(user.id.to_string(), "profile", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de changements, patientez.".into()));
    }

    let (old_still, old_banner, old_font_media, old_card_font_media): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as("SELECT avatar_still, banner, name_font_media, profile_font_media FROM users WHERE id = ?")
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    let old_avatar = user.avatar.clone();
    let (mut avatar, mut still) = (old_avatar.clone(), old_still.clone());
    if input.remove_avatar {
        (avatar, still) = (None, None);
    } else if let Some(id) = input.avatar_id.filter(|id| old_avatar.as_ref() != Some(id)) {
        still = match check_avatar(&state, user.id, &id).await? {
            Some(png) => Some(media::store(&state, user.id, "image/png", "avatar-still.png", &png).await?),
            None => None,
        };
        avatar = Some(id);
    }
    let mut banner = old_banner.clone();
    if input.remove_banner {
        banner = None;
    } else if let Some(id) = input.banner_id.filter(|id| old_banner.as_ref() != Some(id)) {
        check_banner(&state, user.id, &id).await?;
        banner = Some(id);
    }
    let mut font_media = old_font_media.clone();
    if input.remove_name_font_media {
        font_media = None;
    } else if let Some(id) = input.name_font_media.filter(|id| old_font_media.as_ref() != Some(id)) {
        check_font(&state, user.id, &id).await?;
        font_media = Some(id);
    }
    let mut card_font_media = old_card_font_media.clone();
    if input.remove_profile_font_media {
        card_font_media = None;
    } else if let Some(id) = input.profile_font_media.filter(|id| old_card_font_media.as_ref() != Some(id)) {
        check_font(&state, user.id, &id).await?;
        card_font_media = Some(id);
    }

    let mut old_custom_media: Vec<String> = Vec::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET display_name = ?, avatar = ?, avatar_still = ?, banner = ?, name_font_media = ?,
           profile_font_media = ?,
           bio = COALESCE(?, bio), name_font = COALESCE(?, name_font), name_color = COALESCE(?, name_color),
           profile_custom = COALESCE(?, profile_custom), profile_font = COALESCE(?, profile_font)
         WHERE id = ?",
    )
    .bind(&display_name)
    .bind(&avatar)
    .bind(&still)
    .bind(&banner)
    .bind(&font_media)
    .bind(&card_font_media)
    .bind(&bio)
    .bind(&input.name_font)
    .bind(&name_color)
    .bind(&custom_json)
    .bind(&input.profile_font)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;

    if custom_json.is_some() {
        let prev: Vec<(String,)> = sqlx::query_as("SELECT media_id FROM profile_media WHERE user_id = ?")
            .bind(user.id)
            .fetch_all(&mut *tx)
            .await?;
        let keep: HashSet<&str> = custom_media.iter().map(|(id, _)| id.as_str()).collect();
        for (id,) in prev {
            if !keep.contains(id.as_str()) {
                old_custom_media.push(id);
            }
        }
        sqlx::query("DELETE FROM profile_media WHERE user_id = ?")
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
        for (media_id, kind) in custom_media {
            sqlx::query("INSERT OR IGNORE INTO profile_media (user_id, media_id, kind) VALUES (?, ?, ?)")
                .bind(user.id)
                .bind(media_id)
                .bind(kind)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;

    for (old, new) in [
        (old_avatar, &avatar),
        (old_still, &still),
        (old_banner, &banner),
        (old_font_media, &font_media),
        (old_card_font_media, &card_font_media),
    ] {
        if let Some(old) = old.filter(|old| new.as_ref() != Some(old)) {
            media::discard(&state, &old).await?;
        }
    }
    for old in old_custom_media {
        media::discard(&state, &old).await?;
    }
    let user = user_by_id(&state, user.id).await?.ok_or_else(crate::error::unauthorized)?;
    let audience = music::audience(&state, user.id).await?;
    state.send(&audience, &ServerEvent::UserChanged { user: user.clone() });
    announce(&state, &conversations_of(&state, user.id).await?).await?;
    Ok(Json(user))
}

fn no_user() -> Error {
    Error(StatusCode::NOT_FOUND, "Utilisateur introuvable.".into())
}

pub async fn profile(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
) -> Result<Json<UserProfile>> {
    if !friends::visible(&state, me.id, id).await? {
        return Err(no_user());
    }
    let user = user_by_id(&state, id).await?.ok_or_else(no_user)?;
    let (bio, banner, joined_at, custom_json): (String, Option<String>, i64, String) =
        sqlx::query_as("SELECT bio, banner, created_at, profile_custom FROM users WHERE id = ?")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    let mut custom: ProfileCustom = serde_json::from_str(&custom_json).unwrap_or_default();
    if let Some(ProfileAnthem::Track { track, .. }) = &mut custom.anthem {
        track.key = music::track_key(&state, &track.id);
    }
    let relation = friends::relation(&state, me.id, id).await?;
    let friends_since = match relation {
        Relation::Friend => friends::friends_since(&state, me.id, id).await?,
        _ => None,
    };
    let online = matches!(relation, Relation::Friend | Relation::Me) && presence::is_online(&state, id);
    let sealed = match relation {
        Relation::Friend | Relation::Me => crate::sealed::profile_of(&state, id).await?,
        _ => None,
    };
    Ok(Json(UserProfile {
        user,
        bio,
        banner,
        relation,
        friends_since,
        joined_at,
        online,
        direct_id: friends::direct_id(&state, me.id, id).await?,
        custom,
        sealed,
    }))
}

#[derive(Deserialize)]
pub struct Before {
    before: Option<i64>,
}

const MEDIA_PAGE: usize = 60;

/// Photos and videos of the one-to-one conversation with someone, newest first.
pub async fn shared_media(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Query(page): Query<Before>,
) -> Result<Json<SharedMediaPage>> {
    if !friends::visible(&state, me.id, id).await? {
        return Err(no_user());
    }
    let Some(conversation) = friends::direct_id(&state, me.id, id).await? else {
        return Ok(Json(SharedMediaPage::default()));
    };
    let rows: Vec<(i64, i64, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT m.id, m.sender_id, f.id, f.mime, f.name, f.size, m.created_at
         FROM messages m JOIN media f ON f.id = m.media_id
         WHERE m.conversation_id = ? AND m.deleted = 0 AND m.sticker = 0 AND m.id < ?
           AND (f.mime LIKE 'image/%' OR f.mime LIKE 'video/%')
         ORDER BY m.id DESC LIMIT ?",
    )
    .bind(conversation)
    .bind(page.before.unwrap_or(i64::MAX))
    .bind(MEDIA_PAGE as i64)
    .fetch_all(&state.db)
    .await?;
    let items: Vec<SharedMedia> = rows
        .into_iter()
        .map(|(message_id, sender_id, id, mime, name, size, created_at)| SharedMedia {
            message_id,
            sender_id,
            media: Media { id, mime, name, size },
            created_at,
        })
        .collect();
    let next = (items.len() == MEDIA_PAGE).then(|| items.last().map(|i| i.message_id)).flatten();
    Ok(Json(SharedMediaPage { items, next }))
}

#[derive(Deserialize)]
pub struct Search {
    /// Empty lists every friend.
    #[serde(default)]
    q: String,
}

/// The caller's friends, optionally filtered by part of the username or display name.
pub async fn search_users(
    State(state): State<AppState>,
    Auth(user): Auth,
    Query(search): Query<Search>,
) -> Result<Json<Vec<User>>> {
    let q = search.q.trim().to_lowercase();
    if q.chars().count() > 40 {
        return Ok(Json(vec![]));
    }
    let escaped = q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    let rows: Vec<UserRow> = sqlx::query_as(&format!(
        "SELECT {USER_COLS} FROM friendships f
         JOIN users u ON u.id = CASE WHEN f.user_a = ?1 THEN f.user_b ELSE f.user_a END
         WHERE (f.user_a = ?1 OR f.user_b = ?1)
           AND (u.username LIKE ?2 ESCAPE '\\' OR u.display_name LIKE ?2 ESCAPE '\\')
         ORDER BY u.display_name COLLATE NOCASE, u.username LIMIT 100"
    ))
    .bind(user.id)
    .bind(format!("%{escaped}%"))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

// ---- 0.6.0: profile guestbook / wall ----

#[derive(sqlx::FromRow)]
struct GuestbookRow {
    id: i64,
    profile_user_id: i64,
    body: String,
    sticker_media: Option<String>,
    created_at: i64,
    sealed: String,
    #[sqlx(flatten)]
    author: UserRow,
}

impl From<GuestbookRow> for GuestbookEntry {
    fn from(r: GuestbookRow) -> Self {
        GuestbookEntry {
            id: r.id,
            profile_user_id: r.profile_user_id,
            author: r.author.into(),
            body: r.body,
            sticker_media: r.sticker_media,
            created_at: r.created_at,
            sealed: Some(r.sealed).filter(|s| !s.is_empty()),
        }
    }
}

pub async fn guestbook_list(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
) -> Result<Json<Vec<GuestbookEntry>>> {
    if !friends::visible(&state, me.id, id).await? {
        return Err(no_user());
    }
    let rows: Vec<GuestbookRow> = sqlx::query_as(&format!(
        "SELECT g.id, g.profile_user_id, g.body, g.sticker_media, g.created_at, g.sealed, {USER_COLS}
         FROM profile_guestbook g
         JOIN users u ON u.id = g.author_id
         WHERE g.profile_user_id = ?
         ORDER BY g.id DESC LIMIT 50"
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    // Sealed entries are for the owner's friends: others do not even see who wrote.
    let friend = matches!(friends::relation(&state, me.id, id).await?, Relation::Me | Relation::Friend);
    Ok(Json(rows.into_iter().filter(|r| friend || r.sealed.is_empty()).map(Into::into).collect()))
}

pub async fn guestbook_post(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(input): Json<NewGuestbookEntry>,
) -> Result<Json<GuestbookEntry>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    if !friends::visible(&state, me.id, id).await? {
        return Err(no_user());
    }
    let rel = friends::relation(&state, me.id, id).await?;
    if !matches!(rel, Relation::Me | Relation::Friend) {
        return Err(Error(StatusCode::FORBIDDEN, "Réservé aux amis.".into()));
    }
    let (custom_json,): (String,) = sqlx::query_as("SELECT profile_custom FROM users WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let custom: ProfileCustom = serde_json::from_str(&custom_json).unwrap_or_default();
    if !custom.guestbook_enabled && id != me.id {
        return Err(Error(StatusCode::FORBIDDEN, "Ce livre d'or est désactivé.".into()));
    }
    let body = input.body.replace("\r\n", "\n").replace('\r', "\n").trim().to_string();
    if body.is_empty() && input.sticker_id.is_none() {
        return Err(bad("Message vide."));
    }
    if body.chars().count() > limits::GUESTBOOK_CHARS {
        return Err(bad("Message trop long (200 caractères max)."));
    }
    if !state.allow(me.id.to_string(), "guestbook", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de messages sur les murs, patientez.".into()));
    }
    let sticker_media = match input.sticker_id {
        Some(sid) => Some(
            stickers::own_sticker(&state, me.id, sid)
                .await?
                .ok_or_else(|| bad("Sticker introuvable."))?
                .id,
        ),
        None => None,
    };
    let created_at = now_ms();
    let entry_id = sqlx::query(
        "INSERT INTO profile_guestbook (profile_user_id, author_id, body, sticker_media, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(me.id)
    .bind(&body)
    .bind(&sticker_media)
    .bind(created_at)
    .execute(&state.db)
    .await?
    .last_insert_rowid();
    Ok(Json(GuestbookEntry {
        id: entry_id,
        profile_user_id: id,
        author: me,
        body,
        sticker_media,
        created_at,
        sealed: None,
    }))
}

pub async fn guestbook_delete(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path((profile_id, entry_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT author_id, sticker_media FROM profile_guestbook WHERE id = ? AND profile_user_id = ?",
    )
    .bind(entry_id)
    .bind(profile_id)
    .fetch_optional(&state.db)
    .await?;
    let (author_id, sticker_media) = row.ok_or_else(not_found)?;
    if me.id != profile_id && me.id != author_id {
        return Err(Error(StatusCode::FORBIDDEN, "Suppression refusée.".into()));
    }
    sqlx::query("DELETE FROM profile_guestbook WHERE id = ?")
        .bind(entry_id)
        .execute(&state.db)
        .await?;
    if let Some(media_id) = sticker_media {
        media::discard(&state, &media_id).await?;
    }
    crate::sealed::drop_refs(&state, "guestbook", entry_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Unsealed guestbook entries on `user_id`'s wall, oldest first, for E2EE migration.
pub(crate) async fn legacy_guestbook_of(state: &AppState, user_id: i64) -> Result<Vec<GuestbookEntry>> {
    let rows: Vec<GuestbookRow> = sqlx::query_as(&format!(
        "SELECT g.id, g.profile_user_id, g.body, g.sticker_media, g.created_at, g.sealed, {USER_COLS}
         FROM profile_guestbook g
         JOIN users u ON u.id = g.author_id
         WHERE g.profile_user_id = ? AND g.sealed = ''
         ORDER BY g.id ASC"
    ))
    .bind(user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}
