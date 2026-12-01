//! Routes, user search, conversations and call relay credentials.

use crate::{
    account,
    auth::{self, now_ms, Auth, UserRow, USER_COLS},
    blobs, downtify,
    error::{bad, not_found, Error, Result},
    events, feedback, friends, internal, keys, legacy, links, media, messages, music, notes, notices, photos, posts, profiles,
    state::AppState,
    sealed, stickers, stories, temp_files, ui, version, ws,
};
use tower_http::services::ServeDir;
use proto::e2ee::limits as e2ee_limits;
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{delete, get, post, put},
    Json, Router,
};
use base64::Engine;
use hmac::{Hmac, Mac};
use proto::*;
use serde::Deserialize;
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};

pub fn router(state: AppState) -> Router {
    let upload_limit = state.config.max_upload as usize + 1024 * 1024;
    // Live UI updates: /api/ui/files/<build>/<path> (ServeDir refuses `..`).
    let ui_files = ServeDir::new(state.config.ui_dir.join("builds"));
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/ui/latest", get(ui::latest))
        .nest_service("/api/ui/files", ui_files)
        .route("/api/register", post(auth::register))
        .route("/api/login", post(auth::login))
        .route("/api/logout", post(auth::logout))
        .route("/api/me", get(me).put(profiles::update_profile))
        .route(
            "/api/me/font",
            post(profiles::upload_font).layer(DefaultBodyLimit::max(limits::FONT_BYTES as usize + 65_536)),
        )
        .route(
            "/api/me/anthem-audio",
            post(profiles::upload_anthem_audio).layer(DefaultBodyLimit::max(limits::ANTHEM_BYTES as usize + 65_536)),
        )
        .route("/api/account/delete", post(account::delete_account))
        .route("/api/users", get(profiles::search_users))
        .route("/api/users/{id}", get(profiles::profile))
        .route("/api/users/{id}/media", get(profiles::shared_media))
        .route("/api/users/{id}/guestbook", get(profiles::guestbook_list).post(profiles::guestbook_post))
        .route("/api/users/{id}/guestbook/{entry_id}", delete(profiles::guestbook_delete))
        .route("/api/friends", get(friends::list))
        .route("/api/friends/{id}", delete(friends::remove))
        .route("/api/friends/requests", get(friends::requests).post(friends::send_request))
        .route("/api/friends/requests/{id}", delete(friends::cancel))
        .route("/api/friends/requests/{id}/accept", post(friends::accept))
        .route("/api/friends/requests/{id}/decline", post(friends::decline))
        .route("/api/stories", get(stories::reels).post(stories::create))
        .route("/api/stories/archive", get(stories::archive))
        .route("/api/stories/{id}", delete(stories::delete))
        .route("/api/stories/{id}/seen", post(stories::seen))
        .route("/api/stories/{id}/reshare", post(stories::reshare))
        .route("/api/stories/{id}/media", get(stories::media))
        .route("/api/stories/{id}/poster", get(stories::poster))
        .route("/api/stickers", get(stickers::list).post(stickers::add))
        .route("/api/stickers/{id}", delete(stickers::remove))
        .route("/api/notes", get(notes::list).put(notes::put).delete(notes::delete))
        .route("/api/notes/sealed", put(sealed::put_note))
        .route("/api/stories/sealed", post(sealed::post_story))
        .route("/api/me/sealed", put(sealed::put_profile))
        .route("/api/users/{id}/guestbook/sealed", post(sealed::post_guestbook))
        .route("/api/keys/audience", get(sealed::get_audience).put(sealed::put_audience))
        .route("/api/posts", get(posts::feed).post(posts::create))
        .route("/api/posts/{id}", get(posts::get).put(posts::edit).delete(posts::delete))
        .route("/api/posts/{id}/pin", put(posts::pin))
        .route("/api/posts/{id}/like", put(posts::like).delete(posts::unlike))
        .route("/api/posts/{id}/likes", get(posts::likers))
        .route("/api/posts/{id}/comments", get(posts::comments).post(posts::comment))
        .route("/api/posts/{id}/comments/{comment}", delete(posts::delete_comment))
        .route("/api/users/{id}/posts", get(posts::of_user))
        .route("/api/notices", get(notices::list))
        .route("/api/notices/read", post(notices::read_all))
        .route("/api/feedback", get(feedback::list).post(feedback::submit))
        .route("/api/feedback/{id}", put(feedback::update).delete(feedback::delete))
        .route("/api/admins/{id}", put(feedback::set_admin))
        .route("/api/blocks", get(account::blocked))
        .route("/api/blocks/{id}", put(account::block).delete(account::unblock))
        .route("/api/conversations", get(list_conversations).post(create_conversation))
        .route("/api/conversations/{id}/messages", get(messages::history).post(messages::send))
        .route("/api/conversations/{id}/read", post(messages::mark_read))
        .route("/api/conversations/{id}/leave", post(leave))
        .route("/api/conversations/{id}/members", post(add_members))
        .route("/api/conversations/{id}/pin", put(messages::pin))
        .route("/api/messages/{id}", put(messages::edit).delete(messages::delete))
        .route("/api/messages/{id}/reaction", put(messages::react))
        .route("/api/media", post(media::upload).layer(DefaultBodyLimit::max(upload_limit)))
        .route("/api/media/{id}", get(media::download))
        .route("/api/temp-files/init", post(temp_files::init))
        .route(
            "/api/temp-files/{id}/chunk",
            post(temp_files::chunk).layer(DefaultBodyLimit::max(limits::TEMP_CHUNK_BYTES + 262_144)),
        )
        .route("/api/temp-files/{id}/finish", post(temp_files::finish))
        .route("/api/temp-files/{id}", get(temp_files::download).delete(temp_files::cancel))
        .route("/api/links", get(links::get_links))
        .route("/api/links/navidrome", post(links::link_navidrome).delete(links::unlink_navidrome))
        .route("/api/links/photos", post(links::link_photos).delete(links::unlink_photos))
        .route("/api/music/search", get(music::search))
        .route("/api/downtify/search", get(downtify::search))
        .route("/api/downtify/download", post(downtify::download))
        .route("/api/downtify/jobs/{id}", get(downtify::job))
        .route("/api/music/random", get(music::random))
        .route("/api/music/{id}/stream", get(music::stream))
        .route("/api/music/{id}/cover", get(music::cover))
        .route("/api/activity", get(music::activity))
        .route("/api/photos", get(photos::list_photos))
        .route("/api/photos/on-this-day", get(photos::on_this_day))
        .route("/api/photos/thumb", get(photos::thumb))
        .route("/api/photos/import", post(photos::import))
        .route("/api/ice", get(ice))
        .route("/api/ws", get(ws::handler))
        // ---- E2EE (docs/plan-e2ee.md) ----
        .route("/api/keys/master", put(keys::put_master))
        .route("/api/keys/devices", get(keys::list_devices).post(keys::add_device))
        .route("/api/keys/devices/{device_id}", put(keys::rename_device).delete(keys::delete_device))
        .route("/api/keys/link", post(keys::create_link))
        .route(
            "/api/keys/link/{code_hash}",
            get(keys::get_link)
                .put(keys::approve_link)
                .delete(keys::delete_link)
                .layer(DefaultBodyLimit::max(e2ee_limits::BACKUP_BYTES + 65_536)),
        )
        .route("/api/keys/one-time", get(keys::one_time_count).post(keys::upload_keys))
        .route("/api/keys/claim", post(keys::claim))
        .route(
            "/api/keys/backup",
            get(keys::get_backup)
                .put(keys::put_backup)
                .layer(DefaultBodyLimit::max(e2ee_limits::BACKUP_BYTES + 65_536)),
        )
        .route(
            "/api/keys/account-data",
            get(keys::get_account_data)
                .put(keys::put_account_data)
                .layer(DefaultBodyLimit::max(e2ee_limits::ACCOUNT_DATA_BYTES + 262_144)),
        )
        .route("/api/users/{id}/keys", get(keys::user_keys))
        .route(
            "/api/to-device",
            get(keys::fetch_to_device).post(keys::send_to_device).layer(DefaultBodyLimit::max(
                e2ee_limits::TO_DEVICE_BATCH * e2ee_limits::TO_DEVICE_BYTES + 65_536,
            )),
        )
        .route("/api/blobs", post(blobs::upload).layer(DefaultBodyLimit::max(upload_limit)))
        .route("/api/blobs/{id}", get(blobs::download).delete(blobs::delete))
        .route("/api/conversations/{id}/delivery", put(events::set_delivery))
        .route(
            "/api/conversations/{id}/events",
            get(events::history)
                .post(events::post_event)
                .layer(DefaultBodyLimit::max(e2ee_limits::EVENT_BYTES + 65_536)),
        )
        .route("/api/conversations/{id}/events/read", post(events::mark_read))
        .route("/api/conversations/{id}/events/{event_id}", delete(events::delete_event))
        .route("/api/legacy/status", get(legacy::status))
        .route("/api/legacy/conversations/{id}/claim", post(legacy::claim))
        .route("/api/legacy/conversations/{id}/messages", get(legacy::conversation_messages))
        .route(
            "/api/legacy/conversations/{id}/import",
            post(legacy::import).layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/api/legacy/conversations/{id}/done", post(legacy::done))
        .route("/api/legacy/note/sealed", put(legacy::seal_note))
        .route("/api/legacy/stories/{id}/sealed", put(legacy::seal_story))
        .route("/api/legacy/guestbook/{id}/sealed", put(legacy::seal_guestbook))
        // Refuses apps older than MIN_APP_VERSION (inside CORS, so the 426 is readable).
        .layer(axum::middleware::from_fn_with_state(state.clone(), version::check))
        // Authentication is a bearer header, never a cookie, so any origin is safe.
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any))
        .with_state(state)
}

/// The stories worker's API (`WORKER_BIND`, bearer `WORKER_TOKEN`). Never public.
pub fn internal_router(state: AppState) -> Router {
    Router::new()
        .route("/internal/jobs/claim", post(internal::claim))
        .route("/internal/jobs/{id}/input", get(internal::input))
        .route(
            "/internal/jobs/{id}/output/{slot}",
            put(internal::output).layer(DefaultBodyLimit::max(internal::MAIN_BYTES as usize + 1024)),
        )
        .route("/internal/jobs/{id}/done", post(internal::done))
        .route("/internal/jobs/{id}/fail", post(internal::fail))
        .with_state(state)
}

async fn me(Auth(user): Auth) -> Json<User> {
    Json(user)
}

/// Whether either user blocked the other.
pub async fn is_blocked(state: &AppState, a: i64, b: i64) -> Result<bool> {
    let found = sqlx::query(
        "SELECT 1 FROM blocks WHERE (user_id = ?1 AND blocked_id = ?2) OR (user_id = ?2 AND blocked_id = ?1)",
    )
    .bind(a)
    .bind(b)
    .fetch_optional(&state.db)
    .await?;
    Ok(found.is_some())
}

pub async fn member_ids(state: &AppState, conversation: i64) -> Result<Vec<i64>> {
    let rows: Vec<(i64,)> = sqlx::query_as("SELECT user_id FROM members WHERE conversation_id = ?")
        .bind(conversation)
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

/// Returns the member ids, or 404 when the user is not part of the conversation.
pub async fn require_member(state: &AppState, conversation: i64, user: i64) -> Result<Vec<i64>> {
    let ids = member_ids(state, conversation).await?;
    if ids.contains(&user) {
        Ok(ids)
    } else {
        Err(not_found())
    }
}

async fn list_conversations(
    State(state): State<AppState>,
    Auth(user): Auth,
) -> Result<Json<Vec<Conversation>>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, bool, i64, i64, i64, bool, i64)> = sqlx::query_as(
        "SELECT c.id, c.name, c.is_group, c.created_at,
           (SELECT COUNT(*) FROM messages x WHERE x.conversation_id = c.id
              AND x.id > me.last_read AND x.sender_id != me.user_id AND x.deleted = 0
              AND x.system IS NULL),
           c.e2ee_epoch, c.delivery_hash IS NULL,
           (SELECT COUNT(*) FROM events e WHERE e.conversation_id = c.id
              AND e.id > me.last_read_event AND e.counts = 1 AND e.deleted = 0)
         FROM conversations c JOIN members me ON me.conversation_id = c.id
         WHERE me.user_id = ?",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let mut list = Vec::with_capacity(rows.len());
    for (id, name, is_group, created_at, unread, epoch, needs_rotation, event_unread) in rows {
        let members: Vec<UserRow> = sqlx::query_as(&format!(
            "SELECT {USER_COLS} FROM members m
             JOIN users u ON u.id = m.user_id WHERE m.conversation_id = ? ORDER BY u.display_name"
        ))
        .bind(id)
        .fetch_all(&state.db)
        .await?;
        let members: Vec<User> = members.into_iter().map(Into::into).collect();
        // One-to-one: locked unless the two are friends (and not blocked).
        let locked = !is_group
            && match members.iter().find(|m| m.id != user.id) {
                Some(other) => friends::locked_pair(&state, user.id, other.id).await?,
                None => true,
            };
        let reads: Vec<(i64, i64, i64)> =
            sqlx::query_as("SELECT user_id, last_read, last_read_event FROM members WHERE conversation_id = ?")
                .bind(id)
                .fetch_all(&state.db)
                .await?;
        let last_message = messages::last(&state, id).await?;
        let last_event = events::latest(&state, id).await?;
        let activity = last_message
            .as_ref()
            .map_or(created_at, |m| m.created_at)
            .max(last_event.as_ref().map_or(0, |e| e.created_at));
        let pinned = messages::pinned_of(&state, id).await?;
        list.push((
            activity,
            Conversation {
                id,
                name,
                is_group,
                members,
                last_message,
                unread,
                reads: reads
                    .iter()
                    .map(|&(user_id, message_id, _)| ReadMark { user_id, message_id })
                    .collect(),
                locked,
                pinned,
                epoch: epoch as u32,
                needs_rotation,
                last_event,
                event_unread,
                event_reads: reads
                    .iter()
                    .map(|&(user_id, _, message_id)| ReadMark { user_id, message_id })
                    .collect(),
            },
        ));
    }
    list.sort_by_key(|(activity, c)| (std::cmp::Reverse(*activity), std::cmp::Reverse(c.id)));
    Ok(Json(list.into_iter().map(|(_, c)| c).collect()))
}

#[derive(serde::Serialize, Deserialize)]
pub struct Created {
    pub id: i64,
}

async fn create_conversation(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<NewConversation>,
) -> Result<Json<Created>> {
    let mut others = input.member_ids;
    others.retain(|&id| id != user.id);
    others.sort_unstable();
    others.dedup();
    if others.is_empty() || others.len() > 49 {
        return Err(bad("Choisissez entre 1 et 49 personnes."));
    }
    for &id in &others {
        sqlx::query("SELECT 1 FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| bad("Utilisateur introuvable."))?;
        if is_blocked(&state, user.id, id).await? {
            return Err(Error(StatusCode::FORBIDDEN, "Impossible d'ajouter cette personne.".into()));
        }
    }
    let name = input.name.map(|n| n.trim().chars().take(60).collect::<String>()).unwrap_or_default();
    let is_group = !name.is_empty() || others.len() > 1;
    if is_group && name.is_empty() {
        return Err(bad("Donnez un nom au groupe."));
    }
    for &id in &others {
        if !friends::are_friends(&state, user.id, id).await? {
            let message = if is_group {
                "Vous ne pouvez ajouter que vos amis."
            } else {
                "Vous devez être amis pour discuter."
            };
            return Err(Error(StatusCode::FORBIDDEN, message.into()));
        }
    }
    let direct_key = (!is_group).then(|| {
        let (a, b) = (user.id.min(others[0]), user.id.max(others[0]));
        format!("{a}:{b}")
    });
    if !state.allow(user.id.to_string(), "conversation", 30, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de conversations créées.".into()));
    }

    let mut tx = state.db.begin().await?;
    // NULL direct keys never conflict, so groups are always inserted.
    let inserted = sqlx::query(
        "INSERT INTO conversations (name, is_group, direct_key, created_at) VALUES (?, ?, ?, ?)
         ON CONFLICT(direct_key) DO NOTHING",
    )
    .bind(&name)
    .bind(is_group)
    .bind(&direct_key)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        let (id,): (i64,) = sqlx::query_as("SELECT id FROM conversations WHERE direct_key = ?")
            .bind(&direct_key)
            .fetch_one(&mut *tx)
            .await?;
        return Ok(Json(Created { id }));
    }
    let id = inserted.last_insert_rowid();
    others.push(user.id);
    for member in &others {
        sqlx::query("INSERT INTO members (conversation_id, user_id) VALUES (?, ?)")
            .bind(id)
            .bind(member)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    state.send(&others, &ServerEvent::Conversation { id });
    Ok(Json(Created { id }))
}

/// Leaves a group. The last member to leave deletes it.
async fn leave(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let members = require_member(&state, id, user.id).await?;
    let (is_group,): (bool,) = sqlx::query_as("SELECT is_group FROM conversations WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    if !is_group {
        return Err(bad("Seuls les groupes peuvent être quittés."));
    }
    let files: Vec<(String,)> = sqlx::query_as(
        "SELECT media_id FROM messages WHERE conversation_id = ? AND media_id IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM members WHERE conversation_id = ? AND user_id = ?")
        .bind(id)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    let emptied = sqlx::query(
        "DELETE FROM conversations WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM members WHERE conversation_id = ?1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    // Those who stay see who left, and need a conversation key the leaver does not have.
    let line = if emptied {
        None
    } else {
        events::revoke(&mut tx, id).await?;
        Some(messages::insert_system(&mut tx, id, user.id, &SystemEvent::Left).await?)
    };
    tx.commit().await?;
    if !emptied {
        let remaining: Vec<i64> = members.iter().copied().filter(|&m| m != user.id).collect();
        events::announce_rotation(&state, &remaining, id);
    }
    if emptied {
        for (file,) in files {
            media::discard(&state, &file).await?;
        }
    }
    if let Some(line) = line {
        let remaining: Vec<i64> = members.iter().copied().filter(|&m| m != user.id).collect();
        messages::announce(&state, &remaining, line).await?;
    }
    state.send(&members, &ServerEvent::Conversation { id });
    Ok(StatusCode::NO_CONTENT)
}

/// Adds friends of the caller to a group. Already-members are skipped silently.
async fn add_members(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<AddMembers>,
) -> Result<Json<Message>> {
    let members = require_member(&state, id, user.id).await?;
    let (is_group,): (bool,) = sqlx::query_as("SELECT is_group FROM conversations WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    if !is_group {
        return Err(bad("On n'ajoute des membres qu'à un groupe."));
    }
    let mut added = input.user_ids;
    added.sort_unstable();
    added.dedup();
    added.retain(|candidate| !members.contains(candidate));
    if added.is_empty() {
        return Err(bad("Choisissez au moins une personne à ajouter."));
    }
    if members.len() + added.len() > limits::GROUP_MEMBERS {
        return Err(bad(&format!("Un groupe compte au plus {} membres.", limits::GROUP_MEMBERS)));
    }
    let mut users = Vec::with_capacity(added.len());
    for &other in &added {
        let row: UserRow = sqlx::query_as(&format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?"))
            .bind(other)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| bad("Utilisateur introuvable."))?;
        if is_blocked(&state, user.id, other).await? {
            return Err(Error(StatusCode::FORBIDDEN, "Impossible d'ajouter cette personne.".into()));
        }
        if !friends::are_friends(&state, user.id, other).await? {
            return Err(Error(StatusCode::FORBIDDEN, "Vous ne pouvez ajouter que vos amis.".into()));
        }
        users.push(User::from(row));
    }
    if !state.allow(user.id.to_string(), "add-members", 30, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop d'ajouts, patientez.".into()));
    }
    let mut tx = state.db.begin().await?;
    // Newcomers start with nothing unread: they can scroll the history if they want.
    for &other in &added {
        sqlx::query(
            "INSERT INTO members (conversation_id, user_id, last_read)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(id), 0) FROM messages WHERE conversation_id = ?1))",
        )
        .bind(id)
        .bind(other)
        .execute(&mut *tx)
        .await?;
    }
    let line = messages::insert_system(&mut tx, id, user.id, &SystemEvent::Added { users }).await?;
    // The newcomers need a conversation key: the next epoch starts with them.
    events::revoke(&mut tx, id).await?;
    tx.commit().await?;
    let everyone: Vec<i64> = members.iter().chain(&added).copied().collect();
    state.send(&everyone, &ServerEvent::Conversation { id });
    events::announce_rotation(&state, &everyone, id);
    let message = messages::announce(&state, &everyone, line).await?;
    Ok(Json(message))
}

/// Time-limited TURN credentials (coturn "use-auth-secret" scheme).
async fn ice(State(state): State<AppState>, Auth(user): Auth) -> Result<Json<Vec<IceServer>>> {
    if !state.allow(user.id.to_string(), "ice", 30, Duration::from_secs(600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop d'appels, patientez.".into()));
    }
    let host = &state.config.turn_host;
    if host.is_empty() || state.config.turn_secret.is_empty() {
        return Ok(Json(vec![]));
    }
    let username = format!("{}:{}", now_ms() / 1000 + 3 * 3600, user.id);
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(state.config.turn_secret.as_bytes())
        .map_err(crate::error::internal)?;
    mac.update(username.as_bytes());
    let credential = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    Ok(Json(vec![
        IceServer { urls: vec![format!("stun:{host}:7880")], username: None, credential: None },
        IceServer {
            urls: vec![
                format!("turn:{host}:7880?transport=udp"),
                format!("turn:{host}:7880?transport=tcp"),
            ],
            username: Some(username),
            credential: Some(credential),
        },
    ]))
}
