//! Temporary large files (up to 1 GB, stored for 24 hours then automatically deleted,
//! excluded from per-user media storage quotas).

use crate::{
    auth::{now_ms, random_hex, Auth},
    error::{bad, not_found, Error, Result},
    media::too_large,
    state::AppState,
};
use axum::{
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use proto::{limits, ChunkResponse, InitTempResponse, InitTempUpload, TempFile};
use serde::Deserialize;
use std::time::Duration;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tower::ServiceExt;
use tower_http::services::ServeFile;

fn sanitize_name(raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect::<String>()
        .trim()
        .chars()
        .take(200)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn sanitize_mime(raw: &str) -> String {
    let base = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if base.is_empty() || base.contains("html") || base.contains("svg") || base.contains("javascript") {
        "application/octet-stream".into()
    } else {
        base.chars().take(120).collect()
    }
}

pub async fn init(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<InitTempUpload>,
) -> Result<Json<InitTempResponse>> {
    if input.size == 0 || input.size > limits::TEMP_FILE_BYTES {
        return Err(too_large("Taille autorisée : entre 1 octet et 1 Go."));
    }
    let name = sanitize_name(&input.name).ok_or_else(|| bad("Nom de fichier invalide."))?;
    let mime = sanitize_mime(&input.mime);
    if !state.allow(user.id.to_string(), "temp-init", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de gros envois, patientez.".into()));
    }

    let (used,): (i64,) = sqlx::query_as("SELECT COALESCE(SUM(size), 0) FROM temp_files")
        .fetch_one(&state.db)
        .await?;
    if (used as u64).saturating_add(input.size) > state.config.temp_quota {
        return Err(too_large("Espace temporaire du serveur plein, réessayez plus tard."));
    }

    let id = random_hex(24);
    let path = state.config.data_dir.join("temp_files").join(&id);
    tokio::fs::File::create(&path).await?;
    let now = now_ms();
    let expires_at = now + limits::TEMP_FILE_TTL_MS;
    sqlx::query(
        "INSERT INTO temp_files (id, owner_id, name, mime, size, uploaded, complete, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, 0, 0, ?, ?)",
    )
    .bind(&id)
    .bind(user.id)
    .bind(&name)
    .bind(&mime)
    .bind(input.size as i64)
    .bind(now)
    .bind(expires_at)
    .execute(&state.db)
    .await?;

    Ok(Json(InitTempResponse {
        id,
        chunk_size: limits::TEMP_CHUNK_BYTES,
        expires_at,
    }))
}

#[derive(Deserialize)]
pub struct ChunkQuery {
    pub offset: u64,
}

pub async fn chunk(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<String>,
    Query(q): Query<ChunkQuery>,
    body: Bytes,
) -> Result<Json<ChunkResponse>> {
    if body.is_empty() || body.len() > limits::TEMP_CHUNK_BYTES + 256 * 1024 {
        return Err(bad("Taille de fragment invalide."));
    }
    let row: Option<(i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT owner_id, size, uploaded, complete FROM temp_files WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.db)
    .await?;
    let (owner_id, size, uploaded, complete) = row.ok_or_else(not_found)?;
    if owner_id != user.id {
        return Err(not_found());
    }
    if complete {
        return Err(bad("Envoi déjà terminé."));
    }
    if q.offset != uploaded as u64 {
        return Err(bad("Décalage de fragment inattendu."));
    }
    let next_uploaded = q.offset.saturating_add(body.len() as u64);
    if next_uploaded > size as u64 {
        return Err(too_large("Le fichier dépasse la taille annoncée."));
    }

    let path = state.config.data_dir.join("temp_files").join(&id);
    let mut file = tokio::fs::OpenOptions::new().write(true).open(&path).await?;
    file.seek(std::io::SeekFrom::Start(q.offset)).await?;
    file.write_all(&body).await?;
    file.flush().await?;

    sqlx::query("UPDATE temp_files SET uploaded = ? WHERE id = ? AND owner_id = ?")
        .bind(next_uploaded as i64)
        .bind(&id)
        .bind(user.id)
        .execute(&state.db)
        .await?;

    Ok(Json(ChunkResponse {
        uploaded: next_uploaded,
        size: size as u64,
    }))
}

pub async fn finish(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<String>,
) -> Result<Json<TempFile>> {
    let row: Option<(i64, String, String, i64, i64, bool)> = sqlx::query_as(
        "SELECT owner_id, name, mime, size, uploaded, complete FROM temp_files WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.db)
    .await?;
    let (owner_id, name, mime, size, uploaded, complete) = row.ok_or_else(not_found)?;
    if owner_id != user.id {
        return Err(not_found());
    }
    if complete {
        return Err(bad("Envoi déjà finalisé."));
    }
    if uploaded != size {
        return Err(bad("Tous les fragments n'ont pas été reçus."));
    }
    let expires_at = now_ms() + limits::TEMP_FILE_TTL_MS;
    sqlx::query("UPDATE temp_files SET complete = 1, expires_at = ? WHERE id = ?")
        .bind(expires_at)
        .bind(&id)
        .execute(&state.db)
        .await?;
    Ok(Json(TempFile {
        id,
        name,
        mime,
        size,
        expires_at,
        expired: false,
    }))
}

pub async fn cancel(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let deleted = sqlx::query("DELETE FROM temp_files WHERE id = ? AND owner_id = ? AND complete = 0")
        .bind(&id)
        .bind(user.id)
        .execute(&state.db)
        .await?
        .rows_affected();
    if deleted > 0 {
        let _ = tokio::fs::remove_file(state.config.data_dir.join("temp_files").join(&id)).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response> {
    let row: Option<(String, String, bool, i64)> = sqlx::query_as(
        "SELECT name, mime, complete, expires_at FROM temp_files WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.db)
    .await?;
    let (name, mime, complete, expires_at) = row.ok_or_else(not_found)?;
    if !complete {
        return Err(not_found());
    }
    if expires_at <= now_ms() {
        return Err(Error(StatusCode::GONE, "Ce fichier temporaire a expiré (24 h).".into()));
    }
    let path = state.config.data_dir.join("temp_files").join(&id);
    let mut response = ServeFile::new(path)
        .oneshot(request)
        .await
        .map_err(crate::error::internal)?
        .into_response();
    let headers = response.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&mime) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    let safe_name = name.replace('"', "_");
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    Ok(response)
}

/// Removes expired (24 h) temporary files and abandoned incomplete uploads.
pub async fn cleanup(state: &AppState) -> Result<()> {
    let now = now_ms();
    let abandoned_cutoff = now - 2 * 3600 * 1000;
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM temp_files WHERE expires_at <= ? OR (complete = 0 AND created_at <= ?)",
    )
    .bind(now)
    .bind(abandoned_cutoff)
    .fetch_all(&state.db)
    .await?;
    for (id,) in &rows {
        sqlx::query("DELETE FROM temp_files WHERE id = ?").bind(id).execute(&state.db).await?;
        let _ = tokio::fs::remove_file(state.config.data_dir.join("temp_files").join(id)).await;
    }

    let dir = state.config.data_dir.join("temp_files");
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let age = entry
                .metadata()
                .await
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .unwrap_or_default();
            if age < Duration::from_secs(7200) {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            let known = sqlx::query("SELECT 1 FROM temp_files WHERE id = ?")
                .bind(&id)
                .fetch_optional(&state.db)
                .await?;
            if known.is_none() {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
    Ok(())
}
