//! Messages: history, sending, deletion, reactions and read marks.

use crate::{
    api::{is_blocked, require_member},
    auth::{now_ms, Auth, UserRow, USER_COLS},
    error::{bad, not_found, Error, Result},
    friends, media, mentions, music, notes,
    state::AppState,
    stickers,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use proto::*;
use serde::Deserialize;
use std::{collections::HashMap, time::Duration};

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: i64,
    conversation_id: i64,
    body: String,
    created_at: i64,
    deleted: bool,
    sender_id: i64,
    username: String,
    display_name: String,
    avatar: Option<String>,
    avatar_still: Option<String>,
    name_font: String,
    name_color: String,
    name_font_media: Option<String>,
    profile_custom: String,
    profile_font: String,
    profile_font_media: Option<String>,
    edited_at: Option<i64>,
    media_id: Option<String>,
    mime: Option<String>,
    name: Option<String>,
    size: Option<i64>,
    reply_to: Option<i64>,
    reply_sender: Option<String>,
    reply_body: Option<String>,
    reply_mime: Option<String>,
    reply_deleted: Option<bool>,
    reply_sticker: Option<bool>,
    track_id: Option<String>,
    track_title: Option<String>,
    track_artist: Option<String>,
    track_album: Option<String>,
    track_duration: Option<i64>,
    track_cover: Option<bool>,
    sticker: bool,
    layers: String,
    note_quote: Option<String>,
    temp_file_id: Option<String>,
    temp_file_name: Option<String>,
    temp_file_size: Option<i64>,
    tf_mime: Option<String>,
    tf_expires_at: Option<i64>,
    system: Option<String>,
}

/// Builds the message; the state signs the track key.
fn message_of(state: &AppState, r: MessageRow) -> Message {
    let track = r.track_id.clone().map(|id| Track {
        key: music::track_key(state, &id),
        title: r.track_title.clone().unwrap_or_default(),
        artist: r.track_artist.clone().unwrap_or_default(),
        album: r.track_album.clone().unwrap_or_default(),
        duration: r.track_duration.unwrap_or(0),
        has_cover: r.track_cover.unwrap_or(false),
        id,
    });
    let mut message: Message = r.into();
    message.track = track;
    message
}

impl From<MessageRow> for Message {
    fn from(r: MessageRow) -> Self {
        let media = match (r.media_id, r.mime, r.name, r.size) {
            (Some(id), Some(mime), Some(name), Some(size)) => Some(Media { id, mime, name, size }),
            _ => None,
        };
        let reply = r.reply_to.map(|id| Quote {
            id,
            // No sender means the original is gone with its author's account.
            deleted: r.reply_deleted.unwrap_or(true),
            sender_name: r.reply_sender.unwrap_or_default(),
            body: r.reply_body.unwrap_or_default().chars().take(120).collect(),
            mime: r.reply_mime,
            sticker: r.reply_sticker.unwrap_or(false),
        });
        let temp_file = r.temp_file_id.map(|id| {
            let expired = r.tf_expires_at.map(|e| e <= now_ms()).unwrap_or(true);
            TempFile {
                id,
                name: r.temp_file_name.unwrap_or_else(|| "fichier".into()),
                mime: r.tf_mime.unwrap_or_else(|| "application/octet-stream".into()),
                size: r.temp_file_size.unwrap_or(0),
                expires_at: r.tf_expires_at.unwrap_or(0),
                expired,
            }
        });
        let mut sender = User {
            id: r.sender_id,
            username: r.username,
            display_name: r.display_name,
            avatar: r.avatar,
            avatar_still: r.avatar_still,
            name_font: r.name_font,
            name_color: r.name_color,
            name_font_media: r.name_font_media,
            profile_font: r.profile_font,
            profile_font_media: r.profile_font_media,
            ..Default::default()
        };
        crate::profiles::hydrate_user_cosmetics(&mut sender, &r.profile_custom);
        Message {
            id: r.id,
            conversation_id: r.conversation_id,
            sender,
            body: r.body,
            media,
            created_at: r.created_at,
            reply,
            reactions: vec![],
            deleted: r.deleted,
            track: None,
            edited_at: r.edited_at,
            mentions: vec![],
            sticker: r.sticker,
            layers: stickers::parse_layers(&r.layers),
            note: r.note_quote.and_then(|json| serde_json::from_str(&json).ok()),
            temp_file,
            system: r.system.and_then(|json| serde_json::from_str(&json).ok()),
            imported: false,
            post: None,
            poll: None,
            call: None,
        }
    }
}

const SELECT: &str = "SELECT m.id, m.conversation_id, m.body, m.created_at, m.deleted, m.edited_at,
    u.id AS sender_id, u.username, u.display_name, u.avatar, u.avatar_still, u.name_font, u.name_color, u.name_font_media, u.profile_custom,
    u.profile_font, u.profile_font_media,
    f.id AS media_id, f.mime, f.name, f.size,
    m.reply_to, ru.display_name AS reply_sender, r.body AS reply_body,
    rf.mime AS reply_mime, r.deleted AS reply_deleted,
    r.sticker AS reply_sticker,
    m.track_id, m.track_title, m.track_artist, m.track_album, m.track_duration, m.track_cover,
    m.sticker, m.layers, m.note_quote,
    m.temp_file_id, m.temp_file_name, m.temp_file_size, tf.mime AS tf_mime, tf.expires_at AS tf_expires_at,
    m.system
    FROM messages m JOIN users u ON u.id = m.sender_id
    LEFT JOIN media f ON f.id = m.media_id
    LEFT JOIN temp_files tf ON tf.id = m.temp_file_id
    LEFT JOIN messages r ON r.id = m.reply_to
    LEFT JOIN users ru ON ru.id = r.sender_id
    LEFT JOIN media rf ON rf.id = r.media_id";

async fn with_reactions(state: &AppState, rows: Vec<MessageRow>) -> Result<Vec<Message>> {
    let mut messages: Vec<Message> = rows.into_iter().map(|r| message_of(state, r)).collect();
    if messages.is_empty() {
        return Ok(messages);
    }
    let marks = vec!["?"; messages.len()].join(",");
    let sql = format!(
        "SELECT message_id, user_id, emoji FROM reactions WHERE message_id IN ({marks}) ORDER BY user_id"
    );
    let mut query = sqlx::query_as::<_, (i64, i64, String)>(&sql);
    for message in &messages {
        query = query.bind(message.id);
    }
    let mut found: HashMap<i64, Vec<Reaction>> = HashMap::new();
    for (message, user_id, emoji) in query.fetch_all(&state.db).await? {
        found.entry(message).or_default().push(Reaction { user_id, emoji });
    }
    // Mentions, in the order they were stored (order of appearance).
    let sql = format!(
        "SELECT message_id, user_id FROM message_mentions WHERE message_id IN ({marks}) ORDER BY rowid"
    );
    let mut query = sqlx::query_as::<_, (i64, i64)>(&sql);
    for message in &messages {
        query = query.bind(message.id);
    }
    let mut mentions: HashMap<i64, Vec<i64>> = HashMap::new();
    for (message, user_id) in query.fetch_all(&state.db).await? {
        mentions.entry(message).or_default().push(user_id);
    }
    for message in &mut messages {
        message.reactions = found.remove(&message.id).unwrap_or_default();
        message.mentions = mentions.remove(&message.id).unwrap_or_default();
    }
    Ok(messages)
}

async fn by_id(state: &AppState, id: i64) -> Result<Message> {
    let sql = format!("{SELECT} WHERE m.id = ?");
    let rows: Vec<MessageRow> = sqlx::query_as(&sql).bind(id).fetch_all(&state.db).await?;
    with_reactions(state, rows).await?.pop().ok_or_else(not_found)
}

pub async fn last(state: &AppState, conversation: i64) -> Result<Option<Message>> {
    let sql = format!("{SELECT} WHERE m.conversation_id = ? ORDER BY m.id DESC LIMIT 1");
    let rows: Vec<MessageRow> = sqlx::query_as(&sql).bind(conversation).fetch_all(&state.db).await?;
    Ok(with_reactions(state, rows).await?.pop())
}

/// Writes a system line (empty body, `actor` as sender) and returns its id. System lines
/// are never unread and never mention anyone; the caller commits, then calls [`announce`].
pub async fn insert_system(
    conn: &mut sqlx::SqliteConnection,
    conversation: i64,
    actor: i64,
    event: &SystemEvent,
) -> Result<i64> {
    let json = serde_json::to_string(event).map_err(crate::error::internal)?;
    let id = sqlx::query(
        "INSERT INTO messages (conversation_id, sender_id, body, created_at, system) VALUES (?, ?, '', ?, ?)",
    )
    .bind(conversation)
    .bind(actor)
    .bind(now_ms())
    .bind(json)
    .execute(conn)
    .await?
    .last_insert_rowid();
    Ok(id)
}

/// Sends a stored system line to the members as a regular message event.
pub async fn announce(state: &AppState, members: &[i64], message: i64) -> Result<Message> {
    let message = by_id(state, message).await?;
    state.send(members, &ServerEvent::Message { message: message.clone() });
    Ok(message)
}

/// The pinned message of a conversation; none when unset or when it no longer exists
/// (its author's account was deleted).
pub async fn pinned_of(state: &AppState, conversation: i64) -> Result<Option<Pinned>> {
    let row: Option<(Option<i64>, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT pinned_message_id, pinned_by, pinned_at FROM conversations WHERE id = ?",
    )
    .bind(conversation)
    .fetch_optional(&state.db)
    .await?;
    let Some((Some(message_id), by, Some(at))) = row else {
        return Ok(None);
    };
    let sql = format!("{SELECT} WHERE m.id = ? AND m.conversation_id = ? AND m.deleted = 0 AND m.system IS NULL");
    let rows: Vec<MessageRow> =
        sqlx::query_as(&sql).bind(message_id).bind(conversation).fetch_all(&state.db).await?;
    let Some(message) = with_reactions(state, rows).await?.pop() else {
        return Ok(None);
    };
    let by_row: Option<UserRow> = match by {
        Some(by) => {
            sqlx::query_as(&format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?"))
                .bind(by)
                .fetch_optional(&state.db)
                .await?
        }
        None => None,
    };
    let by = by_row.map(User::from).unwrap_or_else(|| message.sender.clone());
    Ok(Some(Pinned { message, by, at }))
}

/// `PUT /api/conversations/{id}/pin`: pins a message (replacing the previous pin) or
/// unpins with none. Writes a system line, except for a no-op.
pub async fn pin(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<PinMessage>,
) -> Result<StatusCode> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let members = require_member(&state, id, user.id).await?;
    require_open(&state, id, &members, user.id).await?;
    if !state.allow(user.id.to_string(), "pin", 30, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    let (current,): (Option<i64>,) = sqlx::query_as("SELECT pinned_message_id FROM conversations WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let mut tx = state.db.begin().await?;
    let event = match input.message_id {
        Some(message_id) => {
            let row: Option<(bool, bool)> = sqlx::query_as(
                "SELECT deleted, system IS NOT NULL FROM messages WHERE id = ? AND conversation_id = ?",
            )
            .bind(message_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            match row {
                None => return Err(bad("Message introuvable.")),
                Some((true, _)) => return Err(bad("Ce message a été supprimé.")),
                Some((_, true)) => return Err(bad("Ce message ne peut pas être épinglé.")),
                Some(_) => {}
            }
            if current == Some(message_id) {
                return Ok(StatusCode::NO_CONTENT);
            }
            sqlx::query(
                "UPDATE conversations SET pinned_message_id = ?, pinned_by = ?, pinned_at = ? WHERE id = ?",
            )
            .bind(message_id)
            .bind(user.id)
            .bind(now_ms())
            .bind(id)
            .execute(&mut *tx)
            .await?;
            SystemEvent::Pinned { message_id }
        }
        None => {
            if current.is_none() {
                return Ok(StatusCode::NO_CONTENT);
            }
            sqlx::query(
                "UPDATE conversations SET pinned_message_id = NULL, pinned_by = NULL, pinned_at = NULL WHERE id = ?",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            SystemEvent::Unpinned
        }
    };
    let line = insert_system(&mut tx, id, user.id, &event).await?;
    tx.commit().await?;
    announce(&state, &members, line).await?;
    state.send(&members, &ServerEvent::Conversation { id });
    Ok(StatusCode::NO_CONTENT)
}

/// Replaces the stored mentions of a message by those found in its body.
async fn store_mentions(state: &AppState, message: i64, conversation: i64, sender: i64, body: &str) -> Result<()> {
    let members: Vec<(i64, String)> = sqlx::query_as(
        "SELECT u.id, u.username FROM members m JOIN users u ON u.id = m.user_id WHERE m.conversation_id = ?",
    )
    .bind(conversation)
    .fetch_all(&state.db)
    .await?;
    let ids = mentions::resolve(body, &members, sender);
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM message_mentions WHERE message_id = ?").bind(message).execute(&mut *tx).await?;
    for id in ids {
        sqlx::query("INSERT OR IGNORE INTO message_mentions (message_id, user_id) VALUES (?, ?)")
            .bind(message)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Page {
    before: Option<i64>,
}

pub async fn history(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Message>>> {
    require_member(&state, id, user.id).await?;
    let sql = format!("{SELECT} WHERE m.conversation_id = ? AND m.id < ? ORDER BY m.id DESC LIMIT 50");
    let mut rows: Vec<MessageRow> = sqlx::query_as(&sql)
        .bind(id)
        .bind(page.before.unwrap_or(i64::MAX))
        .fetch_all(&state.db)
        .await?;
    rows.reverse();
    Ok(Json(with_reactions(&state, rows).await?))
}

/// Chronological batch of pre-E2EE plaintext messages (excluding deleted and system rows)
/// for `GET /api/legacy/conversations/{id}/messages`.
pub async fn legacy_page(state: &AppState, conversation: i64, after: i64, limit: i64) -> Result<Vec<Message>> {
    let sql = format!(
        "{SELECT} WHERE m.conversation_id = ? AND m.system IS NULL AND m.deleted = 0 AND m.id > ?
         ORDER BY m.id ASC LIMIT ?"
    );
    let rows: Vec<MessageRow> = sqlx::query_as(&sql)
        .bind(conversation)
        .bind(after)
        .bind(limit)
        .fetch_all(&state.db)
        .await?;
    with_reactions(state, rows).await
}

fn slow_down() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "Doucement ! Patientez un instant.".into())
}

/// Refuses to write in a locked one-to-one conversation: blocked either way (block
/// message), or no longer friends.
async fn require_open(state: &AppState, conversation: i64, members: &[i64], user: i64) -> Result<()> {
    let (is_group,): (bool,) = sqlx::query_as("SELECT is_group FROM conversations WHERE id = ?")
        .bind(conversation)
        .fetch_one(&state.db)
        .await?;
    if !is_group {
        for &other in members.iter().filter(|&&m| m != user) {
            if is_blocked(state, user, other).await? {
                return Err(Error(StatusCode::FORBIDDEN, "Vous ne pouvez pas écrire à cette personne.".into()));
            }
            if !friends::are_friends(state, user, other).await? {
                return Err(Error(
                    StatusCode::FORBIDDEN,
                    "Vous n'êtes plus amis. Envoyez une demande d'ami pour reprendre la discussion.".into(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn send(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<NewMessage>,
) -> Result<Json<Message>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let members = require_member(&state, id, user.id).await?;
    require_open(&state, id, &members, user.id).await?;
    let body = input.body.trim().to_string();
    notes::check_reaction(&input, &body)?;
    // A sticker comes alone, from the sender's library.
    let sticker = input.sticker_id.is_some();
    if sticker
        && (!body.is_empty()
            || input.media_id.is_some()
            || input.track_id.is_some()
            || input.temp_file_id.is_some()
            || !input.layers.is_empty())
    {
        return Err(bad("Un sticker s'envoie seul."));
    }
    if body.is_empty()
        && input.media_id.is_none()
        && input.track_id.is_none()
        && input.temp_file_id.is_none()
        && !sticker
    {
        return Err(bad("Message vide."));
    }
    if body.chars().count() > 4000 {
        return Err(bad("Message trop long."));
    }
    if !state.allow(user.id.to_string(), "message", 60, Duration::from_secs(60))
        || !state.allow(user.id.to_string(), "message-day", 3000, Duration::from_secs(86400))
    {
        return Err(slow_down());
    }
    let mut media_id = input.media_id.clone();
    if let Some(sticker_id) = input.sticker_id {
        let media = stickers::own_sticker(&state, user.id, sticker_id)
            .await?
            .ok_or_else(|| bad("Sticker introuvable."))?;
        media_id = Some(media.id);
    } else if let Some(media_id) = &input.media_id {
        // Only the uploader may attach a file.
        let (mime,): (String,) = sqlx::query_as("SELECT mime FROM media WHERE id = ? AND owner_id = ?")
            .bind(media_id)
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| bad("Fichier introuvable."))?;
        if !input.layers.is_empty() && !(mime.starts_with("image/") || mime.starts_with("video/")) {
            return Err(bad("Le texte et les stickers vont sur une photo ou une vidéo."));
        }
    } else if !input.layers.is_empty() {
        return Err(bad("Le texte et les stickers vont sur une photo ou une vidéo."));
    }
    let layer_media = stickers::check_layers(&state, &input.layers).await?;
    let temp_file = match &input.temp_file_id {
        Some(tf_id) => {
            let row: Option<(String, i64, bool, i64)> = sqlx::query_as(
                "SELECT name, size, complete, expires_at FROM temp_files WHERE id = ? AND owner_id = ?",
            )
            .bind(tf_id)
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
            let (tf_name, tf_size, complete, expires_at) =
                row.ok_or_else(|| bad("Fichier temporaire introuvable."))?;
            if !complete || expires_at <= now_ms() {
                return Err(bad("Fichier temporaire incomplet ou expiré."));
            }
            Some((tf_id.clone(), tf_name, tf_size))
        }
        None => None,
    };
    let note = match input.note_user_id {
        Some(author) => Some(notes::quote_for_reply(&state, user.id, id, author, input.note_reaction).await?),
        None => None,
    };
    if let Some(reply_to) = input.reply_to {
        // Quoting across conversations would leak the quoted text.
        sqlx::query("SELECT 1 FROM messages WHERE id = ? AND conversation_id = ? AND deleted = 0 AND system IS NULL")
            .bind(reply_to)
            .bind(id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| bad("Message d'origine introuvable."))?;
    }
    // Looked up last: it calls goofysound, so the cheap checks come first.
    let track = match &input.track_id {
        Some(track_id) => Some(music::lookup(&state, user.id, track_id).await?),
        None => None,
    };
    let note_json = note.as_ref().and_then(|n| serde_json::to_string(n).ok());
    let mut tx = state.db.begin().await?;
    let message_id = sqlx::query(
        "INSERT INTO messages (conversation_id, sender_id, body, media_id, reply_to, created_at,
           track_id, track_title, track_artist, track_album, track_duration, track_cover,
           sticker, layers, note_quote, temp_file_id, temp_file_name, temp_file_size)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(user.id)
    .bind(&body)
    .bind(&media_id)
    .bind(input.reply_to)
    .bind(now_ms())
    .bind(track.as_ref().map(|t| &t.id))
    .bind(track.as_ref().map(|t| &t.title))
    .bind(track.as_ref().map(|t| &t.artist))
    .bind(track.as_ref().map(|t| &t.album))
    .bind(track.as_ref().map(|t| t.duration))
    .bind(track.as_ref().map(|t| t.has_cover))
    .bind(sticker)
    .bind(stickers::layers_json(&input.layers))
    .bind(note_json)
    .bind(temp_file.as_ref().map(|(i, _, _)| i))
    .bind(temp_file.as_ref().map(|(_, n, _)| n))
    .bind(temp_file.as_ref().map(|(_, _, s)| *s))
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();
    stickers::link_layers(&mut tx, &layer_media, Some(message_id), None).await?;
    tx.commit().await?;
    if body.contains('@') {
        store_mentions(&state, message_id, id, user.id, &body).await?;
    }
    let message = by_id(&state, message_id).await?;
    state.send(&members, &ServerEvent::Message { message: message.clone() });
    Ok(Json(message))
}

/// Changes the text of one of the caller's messages. Edits never notify.
pub async fn edit(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<EditMessage>,
) -> Result<Json<Message>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let (conversation, sender, members) = visible(&state, id, user.id).await?;
    if sender != user.id {
        return Err(Error(StatusCode::FORBIDDEN, "Vous ne pouvez modifier que vos messages.".into()));
    }
    require_open(&state, conversation, &members, user.id).await?;
    let (old, media_id, track_id, sticker, temp_file_id): (String, Option<String>, Option<String>, bool, Option<String>) =
        sqlx::query_as("SELECT body, media_id, track_id, sticker, temp_file_id FROM messages WHERE id = ?")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    // A song alone or a sticker has no text to edit; a photo with a song keeps its
    // caption editable. Media, song, layers and note quote are kept.
    if sticker || (track_id.is_some() && media_id.is_none() && temp_file_id.is_none()) {
        return Err(bad("Ce message ne peut pas être modifié."));
    }
    // A reaction to a note is one emoji, not text.
    let (reaction,): (i64,) =
        sqlx::query_as("SELECT CAST(COALESCE(json_extract(note_quote, '$.reaction'), 0) AS INTEGER) FROM messages WHERE id = ?")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if reaction != 0 {
        return Err(bad("Ce message ne peut pas être modifié."));
    }
    let body = input.body.trim().to_string();
    if body.chars().count() > 4000 {
        return Err(bad("Message trop long."));
    }
    if body.is_empty() && media_id.is_none() && temp_file_id.is_none() {
        return Err(bad("Message vide."));
    }
    if body == old {
        return Ok(Json(by_id(&state, id).await?));
    }
    if !state.allow(user.id.to_string(), "edit", 30, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    sqlx::query("UPDATE messages SET body = ?, edited_at = ? WHERE id = ?")
        .bind(&body)
        .bind(now_ms())
        .bind(id)
        .execute(&state.db)
        .await?;
    store_mentions(&state, id, conversation, user.id, &body).await?;
    let message = by_id(&state, id).await?;
    state.send(&members, &ServerEvent::Update { message: message.clone() });
    Ok(Json(message))
}

/// The conversation, sender and members of a message the user can see.
async fn visible(state: &AppState, message: i64, user: i64) -> Result<(i64, i64, Vec<i64>)> {
    let found: Option<(i64, i64, bool)> = sqlx::query_as(
        "SELECT conversation_id, sender_id, system IS NOT NULL FROM messages WHERE id = ? AND deleted = 0",
    )
    .bind(message)
    .fetch_optional(&state.db)
    .await?;
    let (conversation, sender, system) = found.ok_or_else(not_found)?;
    let members = require_member(state, conversation, user).await?;
    // Checked after membership so strangers still see a plain 404.
    if system {
        return Err(bad("Ce message ne peut pas être modifié."));
    }
    Ok((conversation, sender, members))
}

pub async fn delete(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let (conversation, sender, members) = visible(&state, id, user.id).await?;
    if sender != user.id {
        return Err(Error(StatusCode::FORBIDDEN, "Vous ne pouvez supprimer que vos messages.".into()));
    }
    let (media_id,): (Option<String>,) = sqlx::query_as("SELECT media_id FROM messages WHERE id = ?")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE messages SET deleted = 1, body = '', media_id = NULL, track_id = NULL, track_title = NULL,
           track_artist = NULL, track_album = NULL, track_duration = NULL, track_cover = NULL,
           sticker = 0, layers = '', note_quote = NULL,
           temp_file_id = NULL, temp_file_name = NULL, temp_file_size = NULL WHERE id = ?",
    )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    // Layer stickers may be other people's images: left to the hourly cleanup.
    sqlx::query("DELETE FROM layer_media WHERE message_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM reactions WHERE message_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM message_mentions WHERE message_id = ?").bind(id).execute(&mut *tx).await?;
    // Deleting the pinned message clears the pin, without a system line.
    let unpinned = sqlx::query(
        "UPDATE conversations SET pinned_message_id = NULL, pinned_by = NULL, pinned_at = NULL
         WHERE id = ? AND pinned_message_id = ?",
    )
    .bind(conversation)
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    tx.commit().await?;
    if let Some(media_id) = media_id {
        media::discard(&state, &media_id).await?;
    }
    let message = by_id(&state, id).await?;
    state.send(&members, &ServerEvent::Update { message });
    if unpinned {
        state.send(&members, &ServerEvent::Conversation { id: conversation });
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn react(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
    Json(input): Json<React>,
) -> Result<StatusCode> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let (conversation, _, members) = visible(&state, id, user.id).await?;
    require_open(&state, conversation, &members, user.id).await?;
    if !state.allow(user.id.to_string(), "reaction", 60, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    match input.emoji {
        Some(emoji) => {
            if !REACTIONS.contains(&emoji.as_str()) {
                return Err(bad("Réaction inconnue."));
            }
            sqlx::query(
                "INSERT INTO reactions (message_id, user_id, emoji) VALUES (?, ?, ?)
                 ON CONFLICT(message_id, user_id) DO UPDATE SET emoji = excluded.emoji",
            )
            .bind(id)
            .bind(user.id)
            .bind(emoji)
            .execute(&state.db)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM reactions WHERE message_id = ? AND user_id = ?")
                .bind(id)
                .bind(user.id)
                .execute(&state.db)
                .await?;
        }
    }
    let message = by_id(&state, id).await?;
    state.send(&members, &ServerEvent::Update { message });
    Ok(StatusCode::NO_CONTENT)
}

pub async fn mark_read(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let members = require_member(&state, id, user.id).await?;
    let moved: Option<(i64,)> = sqlx::query_as(
        "UPDATE members SET last_read = (SELECT MAX(id) FROM messages WHERE conversation_id = ?1)
         WHERE conversation_id = ?1 AND user_id = ?2
           AND last_read < (SELECT COALESCE(MAX(id), 0) FROM messages WHERE conversation_id = ?1)
         RETURNING last_read",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    // Only announce progress: clients mark as read often.
    if let Some((message_id,)) = moved {
        let mark = ReadMark { user_id: user.id, message_id };
        state.send(&members, &ServerEvent::Read { conversation_id: id, mark });
    }
    Ok(StatusCode::NO_CONTENT)
}
