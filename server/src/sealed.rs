//! E2EE step 4 (docs/plan-e2ee.md): what a user shows to all their friends, sealed by the
//! app with the user's audience key (`crypto::audience`). The server keeps the audience
//! epoch of each user, stores the sealed profile, notes, stories and guestbook entries
//! next to the old plaintext columns (left empty for sealed rows), and keeps the files
//! they use alive through `blob_refs`. It reads none of it.

use crate::{
    account::{announce, conversations_of},
    auth::{now_ms, user_by_id, Auth},
    blobs,
    error::{bad, not_found, Error, Result},
    friends, media, music,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use proto::{
    e2ee::{limits, AudienceState, Sealed, SetAudience},
    *,
};
use sqlx::SqliteConnection;
use std::time::Duration;

fn slow_down() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "Trop de changements, patientez.".into())
}

/// Checks a sealed blob (base64, at least the epoch) and its refs (deduplicated).
pub(crate) fn check(input: &mut Sealed) -> Result<()> {
    let invalid = || bad("Contenu chiffré invalide.");
    if input.blob.len() > limits::SEALED_BYTES {
        return Err(invalid());
    }
    let bytes = base64_len(&input.blob).ok_or_else(invalid)?;
    // Epoch (4) + nonce and tag of the sealing.
    if bytes < 4 + 40 {
        return Err(invalid());
    }
    input.refs.sort_unstable();
    input.refs.dedup();
    if input.refs.len() > limits::SEALED_REFS || input.refs.iter().any(|r| r.is_empty() || r.len() > 64) {
        return Err(bad("Trop de fichiers."));
    }
    Ok(())
}

/// Decoded length of standard base64 (padded or not), None when it is not base64.
fn base64_len(text: &str) -> Option<usize> {
    let body = text.trim_end_matches('=');
    let valid = body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    (valid && !body.is_empty() && body.len() % 4 != 1).then_some(body.len() * 3 / 4)
}

/// Replaces the files `kind`/`ref_id` uses; returns the ones no longer used by it.
pub(crate) async fn set_refs(conn: &mut SqliteConnection, kind: &str, ref_id: i64, refs: &[String]) -> Result<Vec<String>> {
    for blob in refs {
        let found = sqlx::query("SELECT 1 FROM blobs WHERE id = ?").bind(blob).fetch_optional(&mut *conn).await?;
        if found.is_none() {
            return Err(bad("Fichier introuvable."));
        }
    }
    let old: Vec<(String,)> = sqlx::query_as("DELETE FROM blob_refs WHERE kind = ? AND ref_id = ? RETURNING blob_id")
        .bind(kind)
        .bind(ref_id)
        .fetch_all(&mut *conn)
        .await?;
    for blob in refs {
        sqlx::query("INSERT OR IGNORE INTO blob_refs (blob_id, kind, ref_id) VALUES (?, ?, ?)")
            .bind(blob)
            .bind(kind)
            .bind(ref_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(old.into_iter().map(|(id,)| id).filter(|id| !refs.contains(id)).collect())
}

/// Forgets what `kind`/`ref_id` used and deletes the files nothing else uses.
pub async fn drop_refs(state: &AppState, kind: &str, ref_id: i64) -> Result<()> {
    let old: Vec<(String,)> = sqlx::query_as("DELETE FROM blob_refs WHERE kind = ? AND ref_id = ? RETURNING blob_id")
        .bind(kind)
        .bind(ref_id)
        .fetch_all(&state.db)
        .await?;
    discard_all(state, old.into_iter().map(|(id,)| id)).await
}

pub(crate) async fn discard_all(state: &AppState, ids: impl IntoIterator<Item = String>) -> Result<()> {
    for id in ids {
        blobs::discard(state, &id).await?;
    }
    Ok(())
}

/// Copies what a story uses to its reshare.
pub async fn copy_refs(conn: &mut SqliteConnection, kind: &str, from: i64, to: i64) -> Result<()> {
    sqlx::query("INSERT OR IGNORE INTO blob_refs (blob_id, kind, ref_id) SELECT blob_id, kind, ? FROM blob_refs WHERE kind = ? AND ref_id = ?")
        .bind(to)
        .bind(kind)
        .bind(from)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

// ---- audience epochs ----

async fn audience_state(conn: &mut SqliteConnection, user: i64) -> Result<AudienceState> {
    let row: Option<(i64, bool)> = sqlx::query_as("SELECT epoch, needs_rotation FROM audience_epochs WHERE user_id = ?")
        .bind(user)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map_or(AudienceState::default(), |(epoch, needs_rotation)| AudienceState {
        epoch: epoch as u32,
        needs_rotation,
    }))
}

/// `GET /api/keys/audience`.
pub async fn get_audience(State(state): State<AppState>, Auth(user): Auth) -> Result<Json<AudienceState>> {
    let mut conn = state.db.acquire().await?;
    Ok(Json(audience_state(&mut conn, user.id).await?))
}

/// `PUT /api/keys/audience`.
pub async fn put_audience(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<SetAudience>,
) -> Result<StatusCode> {
    if !state.allow(user.id.to_string(), "audience", 60, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let mut tx = state.db.begin().await?;
    let current = audience_state(&mut tx, user.id).await?;
    if input.epoch != current.epoch + 1 {
        return Err(Error(StatusCode::CONFLICT, "Clé d'audience déjà renouvelée sur un autre appareil.".into()));
    }
    sqlx::query(
        "INSERT INTO audience_epochs (user_id, epoch, needs_rotation) VALUES (?, ?, 0)
         ON CONFLICT(user_id) DO UPDATE SET epoch = excluded.epoch, needs_rotation = 0",
    )
    .bind(user.id)
    .bind(input.epoch as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A friendship between these users ended (or a block): their next sealing starts a new
/// epoch, so the other no longer reads what comes next.
pub async fn ask_rotation(state: &AppState, users: &[i64]) -> Result<()> {
    for user in users {
        sqlx::query("UPDATE audience_epochs SET needs_rotation = 1 WHERE user_id = ? AND epoch > 0")
            .bind(user)
            .execute(&state.db)
            .await?;
    }
    Ok(())
}

// ---- profile ----

/// The sealed profile of `user`, when it has one.
pub async fn profile_of(state: &AppState, user: i64) -> Result<Option<String>> {
    let (sealed,): (String,) = sqlx::query_as("SELECT sealed_profile FROM users WHERE id = ?")
        .bind(user)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    Ok(Some(sealed).filter(|s| !s.is_empty()))
}

/// `PUT /api/me/sealed`: the private profile. The plaintext bio, banner, fonts and
/// customisation are wiped with their files; the display name and the photo stay public.
pub async fn put_profile(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(mut input): Json<Sealed>,
) -> Result<StatusCode> {
    check(&mut input)?;
    // 0.8.4: its own allowance. It shared PUT /api/me's 20 per hour, and every save of
    // the editor used both, so after about ten saves in an hour nothing saved any more.
    if !state.allow(user.id.to_string(), "sealed-profile", 60, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let mut tx = state.db.begin().await?;
    let old_files: (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT banner, name_font_media, profile_font_media FROM users WHERE id = ?")
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
    let old_custom: Vec<(String,)> = sqlx::query_as("DELETE FROM profile_media WHERE user_id = ? RETURNING media_id")
        .bind(user.id)
        .fetch_all(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE users SET sealed_profile = ?, guestbook_open = ?, bio = '', banner = NULL, name_font = '',
           name_color = '', name_font_media = NULL, profile_font = '', profile_font_media = NULL,
           profile_custom = '{}'
         WHERE id = ?",
    )
    .bind(&input.blob)
    .bind(input.guestbook_open)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    let unused = set_refs(&mut tx, "profile", user.id, &input.refs).await?;
    tx.commit().await?;
    let (banner, name_font, card_font) = old_files;
    let plain = [banner, name_font, card_font].into_iter().flatten().chain(old_custom.into_iter().map(|(id,)| id));
    for id in plain {
        media::discard(&state, &id).await?;
    }
    discard_all(&state, unused).await?;
    let id = user.id;
    let user = user_by_id(&state, id).await?.ok_or_else(crate::error::unauthorized)?;
    let audience = music::audience(&state, id).await?;
    state.send(&audience, &ServerEvent::UserChanged { user });
    announce(&state, &conversations_of(&state, id).await?).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- notes ----

/// `PUT /api/notes/sealed`: posts or replaces the caller's note.
pub async fn put_note(
    State(state): State<AppState>,
    Auth(me): Auth,
    Json(mut input): Json<Sealed>,
) -> Result<Json<NoteEntry>> {
    check(&mut input)?;
    if !state.allow(me.id.to_string(), "note", 30, Duration::from_secs(86400)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de notes aujourd'hui.".into()));
    }
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let old: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT sticker_media, video_media FROM notes WHERE user_id = ?")
            .bind(me.id)
            .fetch_optional(&mut *tx)
            .await?;
    sqlx::query(
        "INSERT INTO notes (user_id, text, sealed, created_at, expires_at) VALUES (?, '', ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET text = '', sealed = excluded.sealed, track_id = NULL,
           track_title = NULL, track_artist = NULL, track_album = NULL, track_duration = NULL,
           track_cover = NULL, sticker_media = NULL, video_media = NULL,
           created_at = excluded.created_at, expires_at = excluded.expires_at",
    )
    .bind(me.id)
    .bind(&input.blob)
    .bind(now)
    .bind(now + limits_note_lifetime())
    .execute(&mut *tx)
    .await?;
    let unused = set_refs(&mut tx, "note", me.id, &input.refs).await?;
    tx.commit().await?;
    if let Some((sticker, video)) = old {
        for file in [sticker, video].into_iter().flatten() {
            media::discard(&state, &file).await?;
        }
    }
    discard_all(&state, unused).await?;
    let entry = NoteEntry {
        user: me.clone(),
        note: Note {
            user_id: me.id,
            created_at: now,
            expires_at: now + limits_note_lifetime(),
            sealed: Some(input.blob),
            ..Default::default()
        },
    };
    state.send(&friends::self_and_friends(&state, me.id).await?, &ServerEvent::Note { entry: entry.clone() });
    Ok(Json(entry))
}

fn limits_note_lifetime() -> i64 {
    proto::limits::NOTE_LIFETIME_MS
}

// ---- stories ----

/// `POST /api/stories/sealed`: a story the app encrypted (no worker: it goes live at once).
pub async fn post_story(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(mut input): Json<Sealed>,
) -> Result<Json<Story>> {
    check(&mut input)?;
    if input.refs.is_empty() {
        return Err(bad("Une story a une photo ou une vidéo."));
    }
    crate::stories::check_limits(&state, user.id).await?;
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let id = sqlx::query(
        "INSERT INTO stories (author_id, is_video, state, created_at, expires_at, sealed)
         VALUES (?, 0, 'live', ?, ?, ?)",
    )
    .bind(user.id)
    .bind(now)
    .bind(now + proto::limits::STORY_LIFETIME_MS)
    .bind(&input.blob)
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();
    set_refs(&mut tx, "story", id, &input.refs).await?;
    tx.commit().await?;
    let row = crate::stories::load(&state, id).await?.ok_or_else(not_found)?;
    crate::stories::announce(&state, &row, true).await?;
    Ok(Json(crate::stories::story_of(&state, &row, true)))
}

// ---- guestbook ----

/// `POST /api/users/{id}/guestbook/sealed`: an entry sealed with the owner's audience key.
pub async fn post_guestbook(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(mut input): Json<Sealed>,
) -> Result<Json<GuestbookEntry>> {
    check(&mut input)?;
    let relation = friends::relation(&state, me.id, id).await?;
    if !matches!(relation, Relation::Me | Relation::Friend) {
        return Err(Error(StatusCode::FORBIDDEN, "Réservé aux amis.".into()));
    }
    let (open, custom_json, sealed): (bool, String, String) =
        sqlx::query_as("SELECT guestbook_open, profile_custom, sealed_profile FROM users WHERE id = ?")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    let open = if sealed.is_empty() {
        serde_json::from_str::<ProfileCustom>(&custom_json).unwrap_or_default().guestbook_enabled
    } else {
        open
    };
    if !open && id != me.id {
        return Err(Error(StatusCode::FORBIDDEN, "Ce livre d'or est désactivé.".into()));
    }
    if !state.allow(me.id.to_string(), "guestbook", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de messages sur les murs, patientez.".into()));
    }
    let created_at = now_ms();
    let mut tx = state.db.begin().await?;
    let entry_id = sqlx::query(
        "INSERT INTO profile_guestbook (profile_user_id, author_id, body, sealed, created_at) VALUES (?, ?, '', ?, ?)",
    )
    .bind(id)
    .bind(me.id)
    .bind(&input.blob)
    .bind(created_at)
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();
    set_refs(&mut tx, "guestbook", entry_id, &input.refs).await?;
    tx.commit().await?;
    Ok(Json(GuestbookEntry {
        id: entry_id,
        profile_user_id: id,
        author: me,
        body: String::new(),
        sticker_media: None,
        created_at,
        sealed: Some(input.blob),
    }))
}

/// Hourly: forgets the files of sealed things that are gone (deleted accounts cascade).
pub async fn cleanup(state: &AppState) -> Result<()> {
    for (kind, table, column) in [
        ("profile", "users", "id"),
        ("note", "notes", "user_id"),
        ("story", "stories", "id"),
        ("guestbook", "profile_guestbook", "id"),
        ("post", "posts", "id"),
    ] {
        sqlx::query(&format!(
            "DELETE FROM blob_refs WHERE kind = ?
               AND NOT EXISTS (SELECT 1 FROM {table} t WHERE t.{column} = blob_refs.ref_id)"
        ))
        .bind(kind)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}
