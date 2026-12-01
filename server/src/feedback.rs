//! Feedback sent from the app's settings, and the admins who read and manage it.
//!
//! Any signed-in user can send feedback. Only admins (`users.is_admin`) can list, update
//! or delete it, and grant the role to their friends. [`proto::OWNER_USERNAME`] is always
//! an admin and cannot lose the role.

use crate::{
    auth::{now_ms, user_by_id, Auth},
    error::{bad, not_found, Error, Result},
    friends, music,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use proto::*;
use std::{collections::HashMap, time::Duration};

/// Feedback entries returned at most, newest first.
const LIST_LIMIT: i64 = 500;

fn forbidden() -> Error {
    Error(StatusCode::FORBIDDEN, "Réservé aux administrateurs.".into())
}

fn require_admin(user: &User) -> Result<()> {
    if user.is_admin {
        Ok(())
    } else {
        Err(forbidden())
    }
}

async fn admin_ids(state: &AppState) -> Result<Vec<i64>> {
    let rows: Vec<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE is_admin = 1")
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

/// Tells every admin except `except` that the list changed.
async fn announce(state: &AppState, except: i64, from: Option<User>) -> Result<()> {
    let mut admins = admin_ids(state).await?;
    admins.retain(|&id| id != except);
    state.send(&admins, &ServerEvent::Feedback { from });
    Ok(())
}

fn kind_str(kind: FeedbackKind) -> &'static str {
    match kind {
        FeedbackKind::Bug => "bug",
        FeedbackKind::Idea => "idea",
        FeedbackKind::Other => "other",
    }
}

fn parse_kind(kind: &str) -> FeedbackKind {
    match kind {
        "bug" => FeedbackKind::Bug,
        "idea" => FeedbackKind::Idea,
        _ => FeedbackKind::Other,
    }
}

fn status_str(status: FeedbackStatus) -> &'static str {
    match status {
        FeedbackStatus::Open => "open",
        FeedbackStatus::InProgress => "in_progress",
        FeedbackStatus::Done => "done",
    }
}

fn parse_status(status: &str) -> FeedbackStatus {
    match status {
        "in_progress" => FeedbackStatus::InProgress,
        "done" => FeedbackStatus::Done,
        _ => FeedbackStatus::Open,
    }
}

/// A short label from the app (version, platform): trimmed, at most 32 characters.
fn label(text: &str) -> String {
    text.trim().chars().take(32).collect()
}

/// `POST /api/feedback`.
pub async fn submit(
    State(state): State<AppState>,
    Auth(me): Auth,
    Json(input): Json<NewFeedback>,
) -> Result<StatusCode> {
    let body = input.body.trim();
    if body.is_empty() {
        return Err(bad("Écrivez votre message."));
    }
    if body.chars().count() > limits::FEEDBACK_CHARS {
        return Err(bad(&format!("Message : {} caractères au plus.", limits::FEEDBACK_CHARS)));
    }
    if !state.allow(me.id.to_string(), "feedback", 10, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de messages envoyés, réessayez plus tard.".into()));
    }
    sqlx::query(
        "INSERT INTO feedback (user_id, author_username, kind, body, app_version, platform, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(me.id)
    .bind(&me.username)
    .bind(kind_str(input.kind))
    .bind(body)
    .bind(label(&input.app_version))
    .bind(label(&input.platform))
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    let id = me.id;
    announce(&state, id, Some(me)).await?;
    Ok(StatusCode::NO_CONTENT)
}

type Row = (i64, Option<i64>, String, String, String, String, String, String, String, Option<i64>, Option<i64>, i64);

const COLUMNS: &str = "id, user_id, author_username, kind, body, app_version, platform, status, note,
    handled_by, handled_at, created_at";

/// The user with this id, from `cache` when already looked up.
async fn cached_user(state: &AppState, cache: &mut HashMap<i64, Option<User>>, id: Option<i64>) -> Result<Option<User>> {
    let Some(id) = id else { return Ok(None) };
    if let Some(user) = cache.get(&id) {
        return Ok(user.clone());
    }
    let user = user_by_id(state, id).await?;
    cache.insert(id, user.clone());
    Ok(user)
}

/// Builds the entries, looking each user up once.
async fn entries(state: &AppState, rows: Vec<Row>) -> Result<Vec<FeedbackEntry>> {
    let mut users: HashMap<i64, Option<User>> = HashMap::new();
    let mut list = Vec::with_capacity(rows.len());
    for (id, user_id, author_username, kind, body, app_version, platform, status, note, handled_by, handled_at, created_at) in
        rows
    {
        let author = cached_user(state, &mut users, user_id).await?;
        let handled_by = cached_user(state, &mut users, handled_by).await?;
        list.push(FeedbackEntry {
            id,
            kind: parse_kind(&kind),
            body,
            app_version,
            platform,
            created_at,
            status: parse_status(&status),
            note,
            author,
            author_username,
            handled_by,
            handled_at,
        });
    }
    Ok(list)
}

async fn entry(state: &AppState, id: i64) -> Result<FeedbackEntry> {
    let row: Option<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM feedback WHERE id = ?"))
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
    let row = row.ok_or_else(not_found)?;
    Ok(entries(state, vec![row]).await?.remove(0))
}

/// `GET /api/feedback` (admins).
pub async fn list(State(state): State<AppState>, Auth(me): Auth) -> Result<Json<Vec<FeedbackEntry>>> {
    require_admin(&me)?;
    let rows: Vec<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM feedback ORDER BY id DESC LIMIT ?"))
        .bind(LIST_LIMIT)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(entries(&state, rows).await?))
}

/// `PUT /api/feedback/{id}` (admins): status and note.
pub async fn update(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(input): Json<FeedbackUpdate>,
) -> Result<Json<FeedbackEntry>> {
    require_admin(&me)?;
    let mut tx = state.db.begin().await?;
    let found = sqlx::query("SELECT 1 FROM feedback WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    if found.is_none() {
        return Err(not_found());
    }
    if let Some(status) = input.status {
        sqlx::query("UPDATE feedback SET status = ?, handled_by = ?, handled_at = ? WHERE id = ?")
            .bind(status_str(status))
            .bind(me.id)
            .bind(now_ms())
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(note) = input.note {
        let note = note.trim();
        if note.chars().count() > limits::FEEDBACK_NOTE_CHARS {
            return Err(bad(&format!("Note : {} caractères au plus.", limits::FEEDBACK_NOTE_CHARS)));
        }
        sqlx::query("UPDATE feedback SET note = ? WHERE id = ?")
            .bind(note)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    announce(&state, me.id, None).await?;
    Ok(Json(entry(&state, id).await?))
}

/// `DELETE /api/feedback/{id}` (admins).
pub async fn delete(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<StatusCode> {
    require_admin(&me)?;
    let removed = sqlx::query("DELETE FROM feedback WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(not_found());
    }
    announce(&state, me.id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/admins/{user_id}` (admins): grants the role to a friend, or revokes it.
pub async fn set_admin(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(target): Path<i64>,
    Json(input): Json<AdminChange>,
) -> Result<Json<User>> {
    require_admin(&me)?;
    if target == me.id {
        return Err(bad("Vous ne pouvez pas changer votre propre rôle."));
    }
    let user = user_by_id(&state, target)
        .await?
        .ok_or_else(|| Error(StatusCode::NOT_FOUND, "Utilisateur introuvable.".into()))?;
    if input.admin && !friends::are_friends(&state, me.id, target).await? {
        return Err(Error(StatusCode::FORBIDDEN, "Seuls vos amis peuvent devenir administrateurs.".into()));
    }
    if !input.admin && user.username == OWNER_USERNAME {
        return Err(Error(StatusCode::FORBIDDEN, "Le propriétaire reste administrateur.".into()));
    }
    if user.is_admin == input.admin {
        return Ok(Json(user));
    }
    sqlx::query("UPDATE users SET is_admin = ? WHERE id = ?")
        .bind(input.admin)
        .bind(target)
        .execute(&state.db)
        .await?;
    let user = user_by_id(&state, target).await?.ok_or_else(not_found)?;
    let mut audience = music::audience(&state, target).await?;
    if !audience.contains(&me.id) {
        audience.push(me.id);
    }
    state.send(&audience, &ServerEvent::UserChanged { user: user.clone() });
    Ok(Json(user))
}
