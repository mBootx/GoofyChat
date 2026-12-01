//! Stickers (0.5.0): each user's library of PNG / WebP images, sendable as a sticker
//! message or placed as a layer over a photo or video. Also the layer checks shared by
//! messages and stories.

use crate::{
    auth::{now_ms, Auth},
    error::{bad, not_found, Error, Result},
    imaging, media,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use image::ImageFormat;
use proto::*;
use std::time::Duration;

type StickerRow = (i64, i64, String, String, String, i64);

const STICKER_SELECT: &str = "SELECT s.id, s.created_at, f.id, f.mime, f.name, f.size
    FROM stickers s JOIN media f ON f.id = s.media_id";

fn sticker_of((id, created_at, media_id, mime, name, size): StickerRow) -> Sticker {
    Sticker { id, media: Media { id: media_id, mime, name, size }, created_at }
}

/// The media of one of `user`'s stickers.
pub async fn own_sticker(state: &AppState, user: i64, id: i64) -> Result<Option<Media>> {
    let row: Option<StickerRow> = sqlx::query_as(&format!("{STICKER_SELECT} WHERE s.id = ? AND s.owner_id = ?"))
        .bind(id)
        .bind(user)
        .fetch_optional(&state.db)
        .await?;
    Ok(row.map(|r| sticker_of(r).media))
}

/// `GET /api/stickers`: the caller's library, oldest first.
pub async fn list(State(state): State<AppState>, Auth(me): Auth) -> Result<Json<Vec<Sticker>>> {
    let rows: Vec<StickerRow> = sqlx::query_as(&format!("{STICKER_SELECT} WHERE s.owner_id = ? ORDER BY s.id"))
        .bind(me.id)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(rows.into_iter().map(sticker_of).collect()))
}

fn not_a_sticker() -> Error {
    bad("Un sticker est une image PNG ou WebP de 512 × 512 pixels et 100 Mo au plus.")
}

/// Whether `user` may add this media to their library: they uploaded it, or it is shown
/// to them as a sticker message or a sticker layer of a message in one of their
/// conversations, a sticker layer of a live story of a friend (or their own), or the
/// sticker of a friend's live note.
async fn may_add(state: &AppState, user: i64, media_id: &str) -> Result<bool> {
    let found = sqlx::query(
        "SELECT 1 WHERE
           EXISTS (SELECT 1 FROM media WHERE id = ?1 AND owner_id = ?2)
           OR EXISTS (SELECT 1 FROM messages m
                JOIN members mb ON mb.conversation_id = m.conversation_id AND mb.user_id = ?2
                WHERE m.media_id = ?1 AND m.sticker = 1 AND m.deleted = 0)
           OR EXISTS (SELECT 1 FROM layer_media l JOIN messages m ON m.id = l.message_id
                JOIN members mb ON mb.conversation_id = m.conversation_id AND mb.user_id = ?2
                WHERE l.media_id = ?1 AND m.deleted = 0)
           OR EXISTS (SELECT 1 FROM layer_media l JOIN stories s ON s.id = l.story_id
                WHERE l.media_id = ?1 AND s.state = 'live' AND s.expires_at > ?3
                  AND (s.author_id = ?2 OR EXISTS (SELECT 1 FROM friendships
                       WHERE user_a = MIN(?2, s.author_id) AND user_b = MAX(?2, s.author_id))))
           OR EXISTS (SELECT 1 FROM notes n
                WHERE n.sticker_media = ?1 AND n.expires_at > ?3
                  AND (n.user_id = ?2 OR EXISTS (SELECT 1 FROM friendships
                       WHERE user_a = MIN(?2, n.user_id) AND user_b = MAX(?2, n.user_id))))",
    )
    .bind(media_id)
    .bind(user)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?;
    Ok(found.is_some())
}

/// `POST /api/stickers`: adds an image to the caller's library. The same image twice
/// returns the existing sticker.
pub async fn add(
    State(state): State<AppState>,
    Auth(me): Auth,
    Json(input): Json<NewSticker>,
) -> Result<Json<Sticker>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let found: Option<(String, i64)> = sqlx::query_as("SELECT mime, size FROM media WHERE id = ?")
        .bind(&input.media_id)
        .fetch_optional(&state.db)
        .await?;
    let missing = || bad("Image introuvable.");
    let (mime, size) = found.ok_or_else(missing)?;
    if !may_add(&state, me.id, &input.media_id).await? {
        return Err(missing());
    }
    let existing: Option<StickerRow> =
        sqlx::query_as(&format!("{STICKER_SELECT} WHERE s.owner_id = ? AND s.media_id = ?"))
            .bind(me.id)
            .bind(&input.media_id)
            .fetch_optional(&state.db)
            .await?;
    if let Some(row) = existing {
        return Ok(Json(sticker_of(row)));
    }
    if size > limits::STICKER_BYTES || !mime.starts_with("image/") {
        return Err(not_a_sticker());
    }
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM stickers WHERE owner_id = ?")
        .bind(me.id)
        .fetch_one(&state.db)
        .await?;
    if count as usize >= limits::STICKERS {
        return Err(bad("Vous avez déjà 200 stickers : supprimez-en pour en ajouter."));
    }
    if !state.allow(me.id.to_string(), "sticker", 60, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de stickers ajoutés, patientez.".into()));
    }
    // By the content, not the declared type. Animated WebP is fine.
    let bytes = media::read(&state, &input.media_id).await?;
    let info = imaging::run(&state, move || imaging::probe(&bytes))
        .await?
        .filter(|i| matches!(i.format, ImageFormat::Png | ImageFormat::WebP))
        .filter(|i| i.width <= limits::STICKER_SIDE && i.height <= limits::STICKER_SIDE)
        .ok_or_else(not_a_sticker)?;
    if mime != info.mime() {
        sqlx::query("UPDATE media SET mime = ? WHERE id = ?")
            .bind(info.mime())
            .bind(&input.media_id)
            .execute(&state.db)
            .await?;
    }
    sqlx::query(
        "INSERT INTO stickers (owner_id, media_id, created_at) VALUES (?, ?, ?)
         ON CONFLICT(owner_id, media_id) DO NOTHING",
    )
    .bind(me.id)
    .bind(&input.media_id)
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    let row: StickerRow = sqlx::query_as(&format!("{STICKER_SELECT} WHERE s.owner_id = ? AND s.media_id = ?"))
        .bind(me.id)
        .bind(&input.media_id)
        .fetch_one(&state.db)
        .await?;
    state.send(&[me.id], &ServerEvent::Stickers);
    Ok(Json(sticker_of(row)))
}

/// `DELETE /api/stickers/{id}`: removes one of the caller's stickers. Messages, layers
/// and notes already using the image keep it.
pub async fn remove(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<StatusCode> {
    let removed: Option<(String,)> =
        sqlx::query_as("DELETE FROM stickers WHERE id = ? AND owner_id = ? RETURNING media_id")
            .bind(id)
            .bind(me.id)
            .fetch_optional(&state.db)
            .await?;
    let (media_id,) = removed.ok_or_else(not_found)?;
    media::discard(&state, &media_id).await?;
    state.send(&[me.id], &ServerEvent::Stickers);
    Ok(StatusCode::NO_CONTENT)
}

// ---- layers ----

/// Checks layers over a photo or video ([`valid_layers`], and every sticker image exists
/// and is a PNG or WebP of at most [`limits::STICKER_BYTES`]). Returns the sticker media
/// ids, once each, for `layer_media`.
pub async fn check_layers(state: &AppState, layers: &[Layer]) -> Result<Vec<String>> {
    if !valid_layers(layers) {
        return Err(bad("Texte ou sticker invalide sur la photo."));
    }
    let mut ids: Vec<String> = layers
        .iter()
        .filter_map(|l| match &l.content {
            LayerContent::Sticker { media_id } => Some(media_id.clone()),
            LayerContent::Text { .. } => None,
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    for id in &ids {
        let found: Option<(String, i64)> = sqlx::query_as("SELECT mime, size FROM media WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
        match found {
            Some((mime, size)) if matches!(mime.as_str(), "image/png" | "image/webp") && size <= limits::STICKER_BYTES => {}
            _ => return Err(bad("Sticker introuvable.")),
        }
    }
    Ok(ids)
}

/// Records the sticker images of a message's or a story's layers.
pub async fn link_layers(
    conn: &mut sqlx::SqliteConnection,
    ids: &[String],
    message: Option<i64>,
    story: Option<i64>,
) -> Result<()> {
    for id in ids {
        sqlx::query("INSERT INTO layer_media (media_id, message_id, story_id) VALUES (?, ?, ?)")
            .bind(id)
            .bind(message)
            .bind(story)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The stored form of layers: '' for none.
pub fn layers_json(layers: &[Layer]) -> String {
    if layers.is_empty() {
        String::new()
    } else {
        serde_json::to_string(layers).unwrap_or_default()
    }
}

/// Reads stored layers; anything unreadable counts as none.
pub fn parse_layers(stored: &str) -> Vec<Layer> {
    if stored.is_empty() {
        vec![]
    } else {
        serde_json::from_str(stored).unwrap_or_default()
    }
}
