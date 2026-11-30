//! E2EE step 7 (docs/plan-e2ee.md): read-only access to pre-0.7.0 plaintext rows while
//! each user's app re-encrypts and re-uploads them, immediate plaintext deletion as each
//! item finishes migrating, and automatic wipe of anything left after 30 days.

use crate::{
    api::require_member,
    auth::{now_ms, Auth, AuthDevice},
    error::{bad, not_found, Error, Result},
    friends, media, messages, notes, profiles, sealed,
    state::AppState,
    stories,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use proto::{
    e2ee::{
        limits, ClaimLegacy, ImportLegacy, ImportedBatch, LegacyMessages, LegacyPin, LegacyStatus, Sealed,
    },
    NoteEntry, ServerEvent,
};
use serde::Deserialize;
use sqlx::SqliteConnection;
use std::{collections::HashSet, time::Duration};

const MIN_BLOB: usize = 4 + 24 + 16;

/// Returned by retired plaintext write endpoints once `MIN_APP_VERSION` is active.
pub fn retired() -> Error {
    Error(
        StatusCode::GONE,
        "Ce contenu est désormais chiffré de bout en bout : mettez Goofy Chat à jour.".into(),
    )
}

fn slow_down() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "Doucement ! Patientez un instant.".into())
}

fn claimer_id(auth: &AuthDevice) -> Result<String> {
    Ok(format!("{}:{}", auth.user.id, auth.require_device()?))
}

/// Unix ms when the 30-day legacy plaintext retention window ends.
pub async fn cutoff_at(state: &AppState) -> Result<i64> {
    let stored: Option<(String,)> = sqlx::query_as("SELECT value FROM meta WHERE key = 'e2ee_cutover_at'")
        .fetch_optional(&state.db)
        .await?;
    let start = stored.and_then(|(v,)| v.parse::<i64>().ok()).unwrap_or_else(now_ms);
    Ok(start.saturating_add(limits::LEGACY_CUTOVER_MS))
}

/// `GET /api/legacy/status`: lists pre-0.7.0 plaintext items this user's app should migrate.
pub async fn status(State(state): State<AppState>, Auth(me): Auth) -> Result<Json<LegacyStatus>> {
    let now = now_ms();
    let cutoff = cutoff_at(&state).await?;

    let conv_rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT c.id FROM conversations c
         JOIN members m ON m.conversation_id = c.id AND m.user_id = ?
         WHERE c.legacy_migrated = 0
           AND EXISTS (SELECT 1 FROM messages x WHERE x.conversation_id = c.id AND x.system IS NULL)
         ORDER BY c.id",
    )
    .bind(me.id)
    .fetch_all(&state.db)
    .await?;
    let conversations = conv_rows.into_iter().map(|(id,)| id).collect();

    let (has_profile,): (bool,) = sqlx::query_as(
        "SELECT sealed_profile = '' AND (
             bio != '' OR banner IS NOT NULL OR name_font != '' OR name_color != ''
             OR name_font_media IS NOT NULL OR profile_font != '' OR profile_font_media IS NOT NULL
             OR (profile_custom != '' AND profile_custom != '{}')
         )
         FROM users WHERE id = ?",
    )
    .bind(me.id)
    .fetch_one(&state.db)
    .await?;

    let has_note = sqlx::query("SELECT 1 FROM notes WHERE user_id = ? AND expires_at > ? AND sealed = ''")
        .bind(me.id)
        .bind(now)
        .fetch_optional(&state.db)
        .await?
        .is_some();

    let (stickers,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM stickers WHERE owner_id = ?")
        .bind(me.id)
        .fetch_one(&state.db)
        .await?;

    let story_rows: Vec<stories::StoryRow> = sqlx::query_as(&format!(
        "{} WHERE s.author_id = ?1 AND s.source_id IS NULL AND s.sealed = ''
            AND s.state IN ('live', 'archived')
            AND (s.state != 'live' OR s.expires_at > ?2)
         ORDER BY s.id ASC",
        stories::SELECT
    ))
    .bind(me.id)
    .bind(now)
    .fetch_all(&state.db)
    .await?;
    let stories = story_rows.iter().map(|r| stories::story_of(&state, r, true)).collect();

    let guestbook = profiles::legacy_guestbook_of(&state, me.id).await?;

    Ok(Json(LegacyStatus {
        conversations,
        has_profile,
        has_note,
        stickers: stickers.max(0) as usize,
        stories,
        guestbook,
        cutoff_at: cutoff,
    }))
}

/// `POST /api/legacy/conversations/{id}/claim`: acquires a 5-minute lease to migrate a
/// conversation so two devices or members do not encrypt and upload it twice.
pub async fn claim(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(id): Path<i64>,
) -> Result<Json<ClaimLegacy>> {
    require_member(&state, id, auth.user.id).await?;
    let claimer = claimer_id(&auth)?;
    let now = now_ms();
    let updated = sqlx::query(
        "UPDATE conversations
         SET legacy_claimer = ?1, legacy_claimed_at = ?2
         WHERE id = ?3 AND legacy_migrated = 0
           AND (legacy_claimer IS NULL OR legacy_claimer = ?1 OR legacy_claimed_at <= ?4)",
    )
    .bind(&claimer)
    .bind(now)
    .bind(id)
    .bind(now - limits::LEGACY_CLAIM_TTL_MS)
    .execute(&state.db)
    .await?
    .rows_affected();
    Ok(Json(ClaimLegacy { claimed: updated > 0 }))
}

#[derive(Deserialize)]
pub struct AfterQuery {
    after: Option<i64>,
    limit: Option<i64>,
}

/// `GET /api/legacy/conversations/{id}/messages?after=&limit=`: chronological batch of
/// plaintext messages for migration, plus the legacy pin on the first page.
pub async fn conversation_messages(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Query(query): Query<AfterQuery>,
) -> Result<Json<LegacyMessages>> {
    require_member(&state, id, user.id).await?;
    let after = query.after.unwrap_or(0).max(0);
    let limit = query
        .limit
        .unwrap_or(limits::LEGACY_IMPORT_BATCH as i64)
        .clamp(1, limits::LEGACY_IMPORT_BATCH as i64);
    let list = messages::legacy_page(&state, id, after, limit).await?;
    let pinned = if after == 0 {
        let row: Option<(Option<i64>, Option<i64>, Option<i64>)> =
            sqlx::query_as("SELECT pinned_message_id, pinned_by, pinned_at FROM conversations WHERE id = ?")
                .bind(id)
                .fetch_optional(&state.db)
                .await?;
        match row {
            Some((Some(message_id), by, Some(at))) => {
                let alive = sqlx::query(
                    "SELECT 1 FROM messages WHERE id = ? AND conversation_id = ? AND deleted = 0 AND system IS NULL",
                )
                .bind(message_id)
                .bind(id)
                .fetch_optional(&state.db)
                .await?
                .is_some();
                alive.then(|| LegacyPin { message_id, by: by.unwrap_or(user.id), at })
            }
            _ => None,
        }
    } else {
        None
    };
    Ok(Json(LegacyMessages { messages: list, pinned }))
}

/// Wipes non-system plaintext messages of `conversation`, clears its legacy pin, marks it
/// migrated, and returns the plaintext `media_id`s to discard once committed.
async fn finish_conversation_tx(conn: &mut SqliteConnection, conversation: i64) -> Result<Vec<String>> {
    let files: Vec<(String,)> = sqlx::query_as(
        "SELECT media_id FROM messages WHERE conversation_id = ?1 AND system IS NULL AND media_id IS NOT NULL
         UNION
         SELECT l.media_id FROM layer_media l
           JOIN messages m ON m.id = l.message_id
          WHERE m.conversation_id = ?1 AND m.system IS NULL",
    )
    .bind(conversation)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM messages WHERE conversation_id = ? AND system IS NULL")
        .bind(conversation)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE conversations
         SET pinned_message_id = NULL, pinned_by = NULL, pinned_at = NULL,
             legacy_migrated = 1, legacy_claimer = NULL, legacy_claimed_at = NULL
         WHERE id = ?",
    )
    .bind(conversation)
    .execute(&mut *conn)
    .await?;
    Ok(files.into_iter().map(|(id,)| id).collect())
}

fn require_claim(migrated: bool, stored: Option<&str>, claimed_at: Option<i64>, claimer: &str, now: i64) -> Result<()> {
    if migrated {
        return Err(Error(StatusCode::CONFLICT, "Cette conversation a déjà été migrée.".into()));
    }
    let expired = claimed_at.is_none_or(|t| t <= now - limits::LEGACY_CLAIM_TTL_MS);
    if stored != Some(claimer) || expired {
        return Err(Error(StatusCode::CONFLICT, "Migration reprise par un autre appareil.".into()));
    }
    Ok(())
}

/// `POST /api/legacy/conversations/{id}/import`: inserts a batch of re-encrypted legacy
/// events (`counts = 0`), allowed even when a 1:1 conversation is locked, and optionally
/// finishes migration (`done = true`).
pub async fn import(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(id): Path<i64>,
    Json(input): Json<ImportLegacy>,
) -> Result<Json<ImportedBatch>> {
    let members = require_member(&state, id, auth.user.id).await?;
    let claimer = claimer_id(&auth)?;
    if input.events.len() > limits::LEGACY_IMPORT_BATCH {
        return Err(bad("Trop de messages dans ce lot."));
    }
    if !state.allow(auth.user.id.to_string(), "legacy-import", 240, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let (epoch, migrated, stored, claimed_at): (i64, bool, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT e2ee_epoch, legacy_migrated != 0, legacy_claimer, legacy_claimed_at
         FROM conversations WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    require_claim(migrated, stored.as_deref(), claimed_at, &claimer, now)?;
    if epoch <= 0 && !input.events.is_empty() {
        return Err(bad("Créez d'abord la clé de conversation."));
    }

    sqlx::query("UPDATE conversations SET legacy_claimed_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;

    let mut ids = Vec::with_capacity(input.events.len());
    for item in input.events {
        if item.blob.len() > limits::EVENT_BYTES {
            return Err(media::too_large("Message trop long."));
        }
        let blob = STANDARD_NO_PAD
            .decode(item.blob.trim_end_matches('='))
            .map_err(|_| bad("Message chiffré invalide."))?;
        if blob.len() < MIN_BLOB {
            return Err(bad("Message chiffré invalide."));
        }
        if i64::from(u32::from_be_bytes(blob[..4].try_into().unwrap())) != epoch {
            return Err(Error(StatusCode::CONFLICT, "Clé de conversation périmée.".into()));
        }
        let mut refs = item.refs;
        refs.sort_unstable();
        refs.dedup();
        if refs.len() > limits::EVENT_REFS {
            return Err(bad("Trop de fichiers."));
        }
        for blob_id in &refs {
            let found = sqlx::query("SELECT 1 FROM blobs WHERE id = ?").bind(blob_id).fetch_optional(&mut *tx).await?;
            if found.is_none() {
                return Err(bad("Fichier introuvable."));
            }
        }
        let created_at = item.created_at.clamp(0, now);
        let event_id = sqlx::query(
            "INSERT INTO events (conversation_id, created_at, blob, delete_hash, counts) VALUES (?, ?, ?, NULL, 0)",
        )
        .bind(id)
        .bind(created_at)
        .bind(&blob)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        for blob_id in &refs {
            sqlx::query("INSERT INTO blob_refs (blob_id, kind, ref_id) VALUES (?, 'event', ?)")
                .bind(blob_id)
                .bind(event_id)
                .execute(&mut *tx)
                .await?;
        }
        ids.push(event_id);
    }

    let discarded = if input.done {
        finish_conversation_tx(&mut tx, id).await?
    } else {
        vec![]
    };
    tx.commit().await?;

    for media_id in discarded {
        media::discard(&state, &media_id).await?;
    }
    if input.done {
        state.send(&members, &ServerEvent::Conversation { id });
    }
    Ok(Json(ImportedBatch { ids }))
}

/// `POST /api/legacy/conversations/{id}/done`: wipes the conversation's plaintext messages
/// and files once all re-encrypted batches have been uploaded.
pub async fn done(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let members = require_member(&state, id, auth.user.id).await?;
    let claimer = claimer_id(&auth)?;
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let (migrated, stored, claimed_at): (bool, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT legacy_migrated != 0, legacy_claimer, legacy_claimed_at FROM conversations WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if migrated {
        return Ok(StatusCode::NO_CONTENT);
    }
    require_claim(false, stored.as_deref(), claimed_at, &claimer, now)?;
    let discarded = finish_conversation_tx(&mut tx, id).await?;
    tx.commit().await?;
    for media_id in discarded {
        media::discard(&state, &media_id).await?;
    }
    state.send(&members, &ServerEvent::Conversation { id });
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/legacy/note/sealed`: seals the caller's existing plaintext note in place,
/// keeping its `created_at` and `expires_at` and wiping its plaintext columns and files.
pub async fn seal_note(
    State(state): State<AppState>,
    Auth(me): Auth,
    Json(mut input): Json<Sealed>,
) -> Result<Json<NoteEntry>> {
    sealed::check(&mut input)?;
    let mut tx = state.db.begin().await?;
    let old: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT sticker_media, video_media FROM notes WHERE user_id = ?")
            .bind(me.id)
            .fetch_optional(&mut *tx)
            .await?;
    if old.is_none() {
        return Err(not_found());
    }
    sqlx::query(
        "UPDATE notes SET text = '', sealed = ?, track_id = NULL, track_title = NULL,
           track_artist = NULL, track_album = NULL, track_duration = NULL, track_cover = NULL,
           sticker_media = NULL, video_media = NULL
         WHERE user_id = ?",
    )
    .bind(&input.blob)
    .bind(me.id)
    .execute(&mut *tx)
    .await?;
    let unused = sealed::set_refs(&mut tx, "note", me.id, &input.refs).await?;
    tx.commit().await?;
    if let Some((sticker, video)) = old {
        for file in [sticker, video].into_iter().flatten() {
            media::discard(&state, &file).await?;
        }
    }
    sealed::discard_all(&state, unused).await?;
    let entry = notes::live_entry(&state, me.id).await?.ok_or_else(not_found)?;
    state.send(&friends::self_and_friends(&state, me.id).await?, &ServerEvent::Note { entry: entry.clone() });
    Ok(Json(entry))
}

/// `PUT /api/legacy/stories/{id}/sealed`: seals one of the caller's plaintext live or
/// archived stories in place (plus any reshare of it) and discards its plaintext files.
pub async fn seal_story(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(mut input): Json<Sealed>,
) -> Result<StatusCode> {
    sealed::check(&mut input)?;
    if input.refs.is_empty() {
        return Err(bad("Une story a une photo ou une vidéo."));
    }
    let row = stories::load(&state, id)
        .await?
        .filter(|r| r.author_id == me.id && r.source_id.is_none())
        .ok_or_else(not_found)?;
    if !row.sealed.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }

    let mut tx = state.db.begin().await?;
    let layer_files: Vec<(String,)> = sqlx::query_as(
        "SELECT media_id FROM layer_media
         WHERE story_id = ?1 OR story_id IN (SELECT id FROM stories WHERE source_id = ?1)",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let jobs: Vec<(i64,)> = sqlx::query_as("SELECT id FROM story_jobs WHERE story_id = ?")
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    let reshares: Vec<(i64,)> = sqlx::query_as("SELECT id FROM stories WHERE source_id = ?")
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;

    sqlx::query(
        "DELETE FROM layer_media
         WHERE story_id = ?1 OR story_id IN (SELECT id FROM stories WHERE source_id = ?1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM story_jobs WHERE story_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE stories SET sealed = ?, media_id = NULL, poster_id = NULL, is_video = 0,
           width = 0, height = 0, duration_ms = 0, layers = '', track_id = NULL,
           track_title = NULL, track_artist = NULL, track_album = NULL, track_duration = NULL,
           track_cover = NULL
         WHERE id = ? OR source_id = ?",
    )
    .bind(&input.blob)
    .bind(id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let mut unused = sealed::set_refs(&mut tx, "story", id, &input.refs).await?;
    for (reshare_id,) in &reshares {
        unused.extend(sealed::set_refs(&mut tx, "story", *reshare_id, &input.refs).await?);
    }
    tx.commit().await?;

    for (job,) in jobs {
        stories::remove_parts(&state, job).await;
    }
    let plain_files = [row.media_id, row.poster_id]
        .into_iter()
        .flatten()
        .chain(layer_files.into_iter().map(|(m,)| m));
    for file in plain_files {
        media::discard(&state, &file).await?;
    }
    sealed::discard_all(&state, unused).await?;

    if let Some(updated) = stories::load(&state, id).await? {
        stories::announce(&state, &updated, updated.state == "live").await?;
    }
    for (reshare_id,) in reshares {
        if let Some(updated) = stories::load(&state, reshare_id).await? {
            stories::announce(&state, &updated, updated.state == "live").await?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/legacy/guestbook/{id}/sealed`: seals a plaintext guestbook entry on the
/// caller's profile wall in place and discards its plaintext sticker media if unused.
pub async fn seal_guestbook(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(entry_id): Path<i64>,
    Json(mut input): Json<Sealed>,
) -> Result<StatusCode> {
    sealed::check(&mut input)?;
    let row: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT sticker_media, sealed FROM profile_guestbook WHERE id = ? AND profile_user_id = ?",
    )
    .bind(entry_id)
    .bind(me.id)
    .fetch_optional(&state.db)
    .await?;
    let (sticker_media, current_sealed) = row.ok_or_else(not_found)?;
    if !current_sealed.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE profile_guestbook SET sealed = ?, body = '', sticker_media = NULL WHERE id = ?")
        .bind(&input.blob)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    let unused = sealed::set_refs(&mut tx, "guestbook", entry_id, &input.refs).await?;
    tx.commit().await?;
    if let Some(file) = sticker_media {
        media::discard(&state, &file).await?;
    }
    sealed::discard_all(&state, unused).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Wipes every remaining pre-0.7.0 plaintext row and discards its files once `now` reaches
/// the 30-day cutover deadline (`cutoff_at`).
pub async fn wipe_expired(state: &AppState, now: i64) -> Result<()> {
    if now < cutoff_at(state).await? {
        return Ok(());
    }
    let already = sqlx::query("SELECT 1 FROM meta WHERE key = 'e2ee_legacy_wiped'")
        .fetch_optional(&state.db)
        .await?
        .is_some();
    if already {
        return Ok(());
    }

    let mut tx = state.db.begin().await?;
    let mut files = HashSet::<String>::new();
    for query in [
        "SELECT media_id FROM messages WHERE system IS NULL AND media_id IS NOT NULL",
        "SELECT media_id FROM layer_media",
        "SELECT sticker_media FROM notes WHERE sealed = '' AND sticker_media IS NOT NULL",
        "SELECT video_media FROM notes WHERE sealed = '' AND video_media IS NOT NULL",
        "SELECT media_id FROM stories WHERE sealed = '' AND media_id IS NOT NULL",
        "SELECT poster_id FROM stories WHERE sealed = '' AND poster_id IS NOT NULL",
        "SELECT media_id FROM stickers",
        "SELECT sticker_media FROM profile_guestbook WHERE sealed = '' AND sticker_media IS NOT NULL",
        "SELECT banner FROM users WHERE sealed_profile = '' AND banner IS NOT NULL",
        "SELECT name_font_media FROM users WHERE sealed_profile = '' AND name_font_media IS NOT NULL",
        "SELECT profile_font_media FROM users WHERE sealed_profile = '' AND profile_font_media IS NOT NULL",
        "SELECT media_id FROM profile_media",
    ] {
        let rows: Vec<(String,)> = sqlx::query_as(query).fetch_all(&mut *tx).await?;
        files.extend(rows.into_iter().map(|(id,)| id));
    }
    let jobs: Vec<(i64,)> = sqlx::query_as("SELECT id FROM story_jobs").fetch_all(&mut *tx).await?;

    sqlx::query("DELETE FROM messages WHERE system IS NULL").execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE conversations
         SET pinned_message_id = NULL, pinned_by = NULL, pinned_at = NULL,
             legacy_migrated = 1, legacy_claimer = NULL, legacy_claimed_at = NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM notes WHERE sealed = ''").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM stories WHERE sealed = ''").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM story_jobs").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM layer_media").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM stickers").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM profile_guestbook WHERE sealed = ''").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM profile_media").execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE users
         SET bio = '', banner = NULL, name_font = '', name_color = '',
             name_font_media = NULL, profile_font = '', profile_font_media = NULL,
             profile_custom = '{}'
         WHERE sealed_profile = ''",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT OR REPLACE INTO meta (key, value) VALUES ('e2ee_legacy_wiped', ?)")
        .bind(now.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    for (job,) in jobs {
        stories::remove_parts(state, job).await;
    }
    for id in files {
        media::discard(state, &id).await?;
    }
    Ok(())
}

/// Hourly cleanup hook: runs [`wipe_expired`] when `MIN_APP_VERSION` is active.
pub async fn cleanup(state: &AppState) -> Result<()> {
    if state.e2ee_cutover() {
        wipe_expired(state, now_ms()).await?;
    }
    Ok(())
}
