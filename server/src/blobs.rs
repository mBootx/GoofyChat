//! E2EE blobs: encrypted files (`crypto::media`), stored in `DATA_DIR/media` next to the
//! legacy media so the nightly backups cover them. The server checks the shape and the
//! quota; it never sees a name, a type or a byte of content.

use crate::{
    auth::{now_ms, random_hex, Auth},
    error::{bad, not_found, Error, Result},
    media,
    state::AppState,
};
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::StatusCode,
    response::Response,
    Json,
};
use futures_util::StreamExt;
use proto::e2ee::{blob, Blob};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// `POST /api/blobs`: the raw request body is the encrypted file.
pub async fn upload(State(state): State<AppState>, Auth(user): Auth, body: Body) -> Result<Json<Blob>> {
    if !state.allow(user.id.to_string(), "blob-upload", 120, Duration::from_secs(600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop d'envois, patientez.".into()));
    }
    let _busy = media::Busy::claim(&state, user.id)?;
    let remaining = media::remaining(&state, user.id).await?;
    let id = random_hex(24);
    let path = state.config.data_dir.join("media").join(&id);
    // Removes the file on any failure, including a dropped connection.
    let mut guard = media::Unfinished(Some(path.clone()));
    let mut file = tokio::fs::File::create(&path).await?;
    let mut size = 0u64;
    let mut head = Vec::with_capacity(4);
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| bad("Envoi interrompu."))?;
        if head.len() < 4 {
            let take = (4 - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
        }
        size += chunk.len() as u64;
        if size > state.config.max_upload {
            return Err(media::too_large("Fichier trop volumineux."));
        }
        if size > remaining {
            return Err(media::too_large("Espace de stockage épuisé."));
        }
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    if !blob::valid_len(size) || head != blob::MAGIC {
        return Err(bad("Fichier chiffré invalide."));
    }
    sqlx::query("INSERT INTO blobs (id, owner_id, size, created_at) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(user.id)
        .bind(size as i64)
        .bind(now_ms())
        .execute(&state.db)
        .await?;
    guard.0 = None;
    Ok(Json(Blob { id, size: size as i64 }))
}

/// `GET /api/blobs/{id}`: anyone holding the id (it is useless without the key, which
/// only travels encrypted). Range requests let videos seek and files stream.
pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response> {
    let found = sqlx::query("SELECT 1 FROM blobs WHERE id = ?").bind(&id).fetch_optional(&state.db).await?;
    if found.is_none() {
        return Err(not_found());
    }
    // The id was found in the database, so it is a hex string we generated.
    let path = state.config.data_dir.join("media").join(&id);
    media::serve_file(path, "application/octet-stream", request, "private, max-age=31536000, immutable").await
}

/// `DELETE /api/blobs/{id}`: the uploader drops a blob nothing uses (a cancelled send).
pub async fn delete(State(state): State<AppState>, Auth(user): Auth, Path(id): Path<String>) -> Result<StatusCode> {
    let owned = sqlx::query("SELECT 1 FROM blobs WHERE id = ? AND owner_id = ?")
        .bind(&id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?;
    if owned.is_none() {
        return Err(not_found());
    }
    if referenced(&state, &id).await? {
        return Err(Error(StatusCode::CONFLICT, "Ce fichier est encore utilisé.".into()));
    }
    discard(&state, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether a live event or an account data blob uses this blob.
async fn referenced(state: &AppState, id: &str) -> Result<bool> {
    let found = sqlx::query(
        "SELECT 1 FROM blob_refs r WHERE r.blob_id = ?
           AND (r.kind != 'event' OR EXISTS (SELECT 1 FROM events e WHERE e.id = r.ref_id AND e.deleted = 0))",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    Ok(found.is_some())
}

/// Deletes a blob (row and file) unless something still uses it.
pub async fn discard(state: &AppState, id: &str) -> Result<()> {
    if referenced(state, id).await? {
        return Ok(());
    }
    let removed = sqlx::query("DELETE FROM blobs WHERE id = ?").bind(id).execute(&state.db).await?;
    if removed.rows_affected() > 0 {
        media::remove_file(state, id).await;
    }
    Ok(())
}

/// Hourly: forgets references of deleted events, then deletes blobs nothing has used for a
/// day (uploads never sent, files of deleted conversations).
pub async fn cleanup(state: &AppState) -> Result<()> {
    sqlx::query(
        "DELETE FROM blob_refs WHERE kind = 'event'
           AND NOT EXISTS (SELECT 1 FROM events e WHERE e.id = blob_refs.ref_id AND e.deleted = 0)",
    )
    .execute(&state.db)
    .await?;
    sqlx::query("DELETE FROM blob_refs WHERE kind = 'account' AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = blob_refs.ref_id)")
        .execute(&state.db)
        .await?;
    let stale: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM blobs WHERE created_at < ? AND NOT EXISTS (SELECT 1 FROM blob_refs r WHERE r.blob_id = blobs.id)",
    )
    .bind(now_ms() - 24 * 3600 * 1000)
    .fetch_all(&state.db)
    .await?;
    for (id,) in stale {
        discard(state, &id).await?;
    }
    Ok(())
}
