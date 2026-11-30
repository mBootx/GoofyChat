//! E2EE conversation log (docs/plan-e2ee.md, "Sealed sender").
//!
//! Events are posted with the conversation's delivery token instead of a session, so the
//! server never learns or stores who wrote them. It only checks the token's hash, that the
//! conversation is still open (friends for a one-to-one, nobody blocked), the epoch in the
//! blob, sizes and rate limits. Deleting needs the secret whose hash came with the event.

use crate::{
    api::{member_ids, require_member},
    auth::{client_ip, now_ms, token_hash, Auth},
    blobs,
    error::{bad, not_found, Error, Result},
    friends,
    media::too_large,
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use proto::{
    e2ee::{limits, Event, NewEvent, PostedEvent, ReadEvents, SetDelivery, DELETE_HEADER, DELIVERY_HEADER},
    ReadMark, ServerEvent,
};
use serde::Deserialize;
use sqlx::SqliteConnection;
use std::time::Duration;

/// Smallest possible blob: epoch, nonce, tag.
const MIN_BLOB: usize = 4 + 24 + 16;

fn slow_down() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "Doucement ! Patientez un instant.".into())
}

/// Never 401: that would sign the app out.
fn stale_token() -> Error {
    Error(StatusCode::FORBIDDEN, "Clé de conversation périmée : rechargez la conversation.".into())
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty() && v.len() <= 256)
}

#[derive(sqlx::FromRow)]
struct EventRow {
    id: i64,
    conversation_id: i64,
    created_at: i64,
    blob: Vec<u8>,
    counts: bool,
    deleted: bool,
}

impl From<EventRow> for Event {
    fn from(r: EventRow) -> Self {
        Event {
            id: r.id,
            conversation_id: r.conversation_id,
            created_at: r.created_at,
            blob: STANDARD_NO_PAD.encode(&r.blob),
            counts: r.counts,
            deleted: r.deleted,
        }
    }
}

const COLS: &str = "id, conversation_id, created_at, blob, counts, deleted";

/// The newest event that is not deleted.
pub async fn latest(state: &AppState, conversation: i64) -> Result<Option<Event>> {
    let row: Option<EventRow> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM events WHERE conversation_id = ? AND deleted = 0 ORDER BY id DESC LIMIT 1"
    ))
    .bind(conversation)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(Into::into))
}

/// Revokes the delivery token (membership changed). The caller commits, then calls
/// [`announce_rotation`].
pub async fn revoke(conn: &mut SqliteConnection, conversation: i64) -> Result<()> {
    sqlx::query("UPDATE conversations SET delivery_hash = NULL WHERE id = ?")
        .bind(conversation)
        .execute(conn)
        .await?;
    Ok(())
}

pub fn announce_rotation(state: &AppState, members: &[i64], conversation: i64) {
    state.send(members, &ServerEvent::Rotate { conversation_id: conversation });
}

/// `PUT /api/conversations/{id}/delivery`.
pub async fn set_delivery(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<SetDelivery>,
) -> Result<StatusCode> {
    let members = require_member(&state, id, user.id).await?;
    if !is_hex64(&input.delivery_hash) {
        return Err(bad("Clé de conversation invalide."));
    }
    if !state.allow(user.id.to_string(), "delivery", 60, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let (epoch,): (i64,) = sqlx::query_as("SELECT e2ee_epoch FROM conversations WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let wanted = i64::from(input.epoch);
    let raced = || Error(StatusCode::CONFLICT, "Une autre clé de conversation vient d'être créée.".into());
    if wanted <= epoch {
        return Err(raced());
    }
    if wanted != epoch + 1 {
        return Err(bad("Époque de conversation invalide."));
    }
    let updated = sqlx::query(
        "UPDATE conversations SET e2ee_epoch = ?, delivery_hash = ? WHERE id = ? AND e2ee_epoch = ?",
    )
    .bind(wanted)
    .bind(&input.delivery_hash)
    .bind(id)
    .bind(epoch)
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(raced());
    }
    state.send(&members, &ServerEvent::Conversation { id });
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/conversations/{id}/events`: no session, the delivery token instead.
pub async fn post_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(input): Json<NewEvent>,
) -> Result<Json<PostedEvent>> {
    let token = header(&headers, DELIVERY_HEADER).ok_or_else(stale_token)?;
    let hash = token_hash(token);
    if !state.allow(client_ip(&headers), "event-ip", 300, Duration::from_secs(60))
        || !state.allow(hash.clone(), "event", 60, Duration::from_secs(60))
        || !state.allow(hash.clone(), "event-day", 3000, Duration::from_secs(86400))
    {
        return Err(slow_down());
    }
    let row: Option<(i64, Option<String>, bool)> =
        sqlx::query_as("SELECT e2ee_epoch, delivery_hash, is_group FROM conversations WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    // An unknown conversation looks like a wrong token: nothing to probe.
    let (epoch, stored, is_group) = row.ok_or_else(stale_token)?;
    if stored.as_deref() != Some(hash.as_str()) {
        return Err(stale_token());
    }
    let members = member_ids(&state, id).await?;
    if !is_group {
        let locked = match members.as_slice() {
            [a, b] => friends::locked_pair(&state, *a, *b).await?,
            _ => true,
        };
        if locked {
            return Err(Error(StatusCode::FORBIDDEN, "Vous ne pouvez pas écrire dans cette conversation.".into()));
        }
    }
    if input.blob.len() > limits::EVENT_BYTES {
        return Err(too_large("Message trop long."));
    }
    let blob = STANDARD_NO_PAD
        .decode(input.blob.trim_end_matches('='))
        .map_err(|_| bad("Message chiffré invalide."))?;
    if blob.len() < MIN_BLOB {
        return Err(bad("Message chiffré invalide."));
    }
    if i64::from(u32::from_be_bytes(blob[..4].try_into().unwrap())) != epoch {
        return Err(Error(StatusCode::CONFLICT, "Clé de conversation périmée : rechargez la conversation.".into()));
    }
    if input.delete_hash.as_deref().is_some_and(|h| !is_hex64(h)) {
        return Err(bad("Secret de suppression invalide."));
    }
    let mut refs = input.refs;
    refs.sort_unstable();
    refs.dedup();
    if refs.len() > limits::EVENT_REFS {
        return Err(bad("Trop de fichiers."));
    }
    let created_at = now_ms();
    let mut tx = state.db.begin().await?;
    for blob_id in &refs {
        let found = sqlx::query("SELECT 1 FROM blobs WHERE id = ?").bind(blob_id).fetch_optional(&mut *tx).await?;
        if found.is_none() {
            return Err(bad("Fichier introuvable."));
        }
    }
    let event_id = sqlx::query(
        "INSERT INTO events (conversation_id, created_at, blob, delete_hash, counts) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(created_at)
    .bind(&blob)
    .bind(&input.delete_hash)
    .bind(input.counts)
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
    tx.commit().await?;
    let event = Event {
        id: event_id,
        conversation_id: id,
        created_at,
        blob: STANDARD_NO_PAD.encode(&blob),
        counts: input.counts,
        deleted: false,
    };
    state.send(&members, &ServerEvent::Event { event });
    Ok(Json(PostedEvent { id: event_id, created_at }))
}

#[derive(Deserialize)]
pub struct EventPage {
    before: Option<i64>,
    after: Option<i64>,
    limit: Option<i64>,
}

/// `GET /api/conversations/{id}/events?before=|after=&limit=`, oldest first: the newest
/// page below `before`, or the next page above `after`.
pub async fn history(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Query(page): Query<EventPage>,
) -> Result<Json<Vec<Event>>> {
    require_member(&state, id, user.id).await?;
    let limit = page.limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<EventRow> = match page.after {
        Some(after) => {
            sqlx::query_as(&format!(
                "SELECT {COLS} FROM events WHERE conversation_id = ? AND id > ? ORDER BY id LIMIT ?"
            ))
            .bind(id)
            .bind(after)
            .bind(limit)
            .fetch_all(&state.db)
            .await?
        }
        None => {
            let mut rows: Vec<EventRow> = sqlx::query_as(&format!(
                "SELECT {COLS} FROM events WHERE conversation_id = ? AND id < ? ORDER BY id DESC LIMIT ?"
            ))
            .bind(id)
            .bind(page.before.unwrap_or(i64::MAX))
            .bind(limit)
            .fetch_all(&state.db)
            .await?;
            rows.reverse();
            rows
        }
    };
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

/// `DELETE /api/conversations/{id}/events/{event_id}` with the delete secret: the content
/// and its files are erased, the row stays as "deleted".
pub async fn delete_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, event_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let forbidden = || Error(StatusCode::FORBIDDEN, "Vous ne pouvez supprimer que vos messages.".into());
    let secret = header(&headers, DELETE_HEADER).ok_or_else(forbidden)?;
    if !state.allow(client_ip(&headers), "event-delete", 60, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    let row: Option<(Option<String>, bool)> =
        sqlx::query_as("SELECT delete_hash, deleted FROM events WHERE id = ? AND conversation_id = ?")
            .bind(event_id)
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let (stored, deleted) = row.ok_or_else(not_found)?;
    if deleted {
        return Ok(StatusCode::NO_CONTENT);
    }
    if stored.as_deref() != Some(token_hash(secret).as_str()) {
        return Err(forbidden());
    }
    let files: Vec<(String,)> = sqlx::query_as("SELECT blob_id FROM blob_refs WHERE kind = 'event' AND ref_id = ?")
        .bind(event_id)
        .fetch_all(&state.db)
        .await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE events SET deleted = 1, blob = ?, delete_hash = NULL WHERE id = ?")
        .bind(Vec::<u8>::new())
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM blob_refs WHERE kind = 'event' AND ref_id = ?")
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    for (file,) in files {
        blobs::discard(&state, &file).await?;
    }
    let members = member_ids(&state, id).await?;
    state.send(&members, &ServerEvent::EventDeleted { conversation_id: id, id: event_id });
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/conversations/{id}/events/read`.
pub async fn mark_read(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<ReadEvents>,
) -> Result<StatusCode> {
    let members = require_member(&state, id, user.id).await?;
    let moved = sqlx::query(
        "UPDATE members SET last_read_event = ?3
         WHERE conversation_id = ?1 AND user_id = ?2 AND last_read_event < ?3
           AND EXISTS (SELECT 1 FROM events WHERE id = ?3 AND conversation_id = ?1)",
    )
    .bind(id)
    .bind(user.id)
    .bind(input.up_to)
    .execute(&state.db)
    .await?
    .rows_affected();
    // Only announce progress: apps mark as read often.
    if moved > 0 {
        let mark = ReadMark { user_id: user.id, message_id: input.up_to };
        state.send(&members, &ServerEvent::EventsRead { conversation_id: id, mark });
    }
    Ok(StatusCode::NO_CONTENT)
}
