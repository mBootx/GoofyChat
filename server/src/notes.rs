//! Notes (0.5.0): up to 100 characters with at most one song, sticker or short video,
//! shown to friends above the conversations for 24 hours. One note per user; a new one
//! replaces it. Expired notes are deleted by the stories expire loop, without an event.

use crate::{
    auth::{now_ms, Auth, UserRow, USER_COLS},
    error::{bad, Error, Result},
    friends, media, music,
    state::AppState,
    stickers,
};
use axum::{extract::State, http::StatusCode, Json};
use proto::*;
use std::time::Duration;

#[derive(sqlx::FromRow)]
struct NoteRow {
    #[sqlx(flatten)]
    user: UserRow,
    text: String,
    #[sqlx(flatten)]
    track: music::TrackCols,
    sticker_media: Option<String>,
    s_mime: Option<String>,
    s_name: Option<String>,
    s_size: Option<i64>,
    video_media: Option<String>,
    v_mime: Option<String>,
    v_name: Option<String>,
    v_size: Option<i64>,
    created_at: i64,
    expires_at: i64,
    sealed: String,
}

fn select() -> String {
    format!(
        "SELECT {USER_COLS}, n.text,
           n.track_id, n.track_title, n.track_artist, n.track_album, n.track_duration, n.track_cover,
           n.sticker_media, sf.mime AS s_mime, sf.name AS s_name, sf.size AS s_size,
           n.video_media, vf.mime AS v_mime, vf.name AS v_name, vf.size AS v_size,
           n.created_at, n.expires_at, n.sealed
         FROM notes n JOIN users u ON u.id = n.user_id
         LEFT JOIN media sf ON sf.id = n.sticker_media
         LEFT JOIN media vf ON vf.id = n.video_media"
    )
}

fn media_of(id: Option<String>, mime: Option<String>, name: Option<String>, size: Option<i64>) -> Option<Media> {
    match (id, mime, name, size) {
        (Some(id), Some(mime), Some(name), Some(size)) => Some(Media { id, mime, name, size }),
        _ => None,
    }
}

fn entry_of(state: &AppState, r: NoteRow) -> NoteEntry {
    let user: User = r.user.into();
    let note = Note {
        user_id: user.id,
        text: r.text,
        track: r.track.track(state),
        sticker: media_of(r.sticker_media, r.s_mime, r.s_name, r.s_size),
        video: media_of(r.video_media, r.v_mime, r.v_name, r.v_size),
        created_at: r.created_at,
        expires_at: r.expires_at,
        sealed: Some(r.sealed).filter(|s| !s.is_empty()),
    };
    NoteEntry { user, note }
}

/// A user's note, if it has not expired.
async fn live_note(state: &AppState, user: i64) -> Result<Option<NoteRow>> {
    Ok(sqlx::query_as(&format!("{} WHERE n.user_id = ? AND n.expires_at > ?", select()))
        .bind(user)
        .bind(now_ms())
        .fetch_optional(&state.db)
        .await?)
}

pub(crate) async fn live_entry(state: &AppState, user: i64) -> Result<Option<NoteEntry>> {
    Ok(live_note(state, user).await?.map(|r| entry_of(state, r)))
}

/// `GET /api/notes`: the caller's own live note first, then friends' live notes, newest first.
pub async fn list(State(state): State<AppState>, Auth(me): Auth) -> Result<Json<Vec<NoteEntry>>> {
    let rows: Vec<NoteRow> = sqlx::query_as(&format!(
        "{} WHERE n.expires_at > ?2 AND (n.user_id = ?1 OR (
             EXISTS (SELECT 1 FROM friendships WHERE user_a = MIN(?1, n.user_id) AND user_b = MAX(?1, n.user_id))
             AND NOT EXISTS (SELECT 1 FROM blocks
                  WHERE (user_id = ?1 AND blocked_id = n.user_id) OR (user_id = n.user_id AND blocked_id = ?1))))
         ORDER BY n.user_id = ?1 DESC, n.created_at DESC, n.user_id",
        select()
    ))
    .bind(me.id)
    .bind(now_ms())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(|r| entry_of(&state, r)).collect()))
}

/// Trimmed, with Windows line ends folded; at most 100 characters and 3 lines.
pub fn normalize_text(input: &str) -> Option<String> {
    let text = input.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim().to_string();
    let ok = text.chars().count() <= limits::NOTE_CHARS && text.split('\n').count() <= 3;
    ok.then_some(text)
}

/// `PUT /api/notes`: posts or replaces the caller's note.
pub async fn put(State(state): State<AppState>, Auth(me): Auth, Json(input): Json<NewNote>) -> Result<Json<NoteEntry>> {
    if state.e2ee_cutover() {
        return Err(crate::legacy::retired());
    }
    let text = normalize_text(&input.text).ok_or_else(|| bad("Une note fait 100 caractères et 3 lignes au plus."))?;
    let attachments =
        [input.track_id.is_some(), input.sticker_id.is_some(), input.video_media_id.is_some()].iter().filter(|a| **a).count();
    if attachments > 1 {
        return Err(bad("Une note a une seule musique, un seul sticker ou une seule vidéo."));
    }
    if text.is_empty() && attachments == 0 {
        return Err(bad("Note vide."));
    }
    let sticker = match input.sticker_id {
        Some(id) => Some(stickers::own_sticker(&state, me.id, id).await?.ok_or_else(|| bad("Sticker introuvable."))?.id),
        None => None,
    };
    if let Some(video) = &input.video_media_id {
        let found: Option<(String, i64)> = sqlx::query_as("SELECT mime, size FROM media WHERE id = ? AND owner_id = ?")
            .bind(video)
            .bind(me.id)
            .fetch_optional(&state.db)
            .await?;
        let (mime, size) = found.ok_or_else(|| bad("Vidéo introuvable."))?;
        if !mime.starts_with("video/") {
            return Err(bad("Choisissez une vidéo."));
        }
        if size > limits::NOTE_VIDEO_BYTES {
            return Err(media::too_large("Vidéo trop volumineuse (100 Mo au plus)."));
        }
    }
    if !state.allow(me.id.to_string(), "note", 30, Duration::from_secs(86400)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de notes aujourd'hui.".into()));
    }
    // Calls goofysound: last.
    let track = match &input.track_id {
        Some(id) => Some(music::lookup(&state, me.id, id).await?),
        None => None,
    };
    let old: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT sticker_media, video_media FROM notes WHERE user_id = ?")
            .bind(me.id)
            .fetch_optional(&state.db)
            .await?;
    let now = now_ms();
    sqlx::query(
        "INSERT INTO notes (user_id, text, track_id, track_title, track_artist, track_album, track_duration,
           track_cover, sticker_media, video_media, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET text = excluded.text, track_id = excluded.track_id,
           track_title = excluded.track_title, track_artist = excluded.track_artist,
           track_album = excluded.track_album, track_duration = excluded.track_duration,
           track_cover = excluded.track_cover, sticker_media = excluded.sticker_media,
           video_media = excluded.video_media, created_at = excluded.created_at,
           expires_at = excluded.expires_at, sealed = ''",
    )
    .bind(me.id)
    .bind(&text)
    .bind(track.as_ref().map(|t| &t.id))
    .bind(track.as_ref().map(|t| &t.title))
    .bind(track.as_ref().map(|t| &t.artist))
    .bind(track.as_ref().map(|t| &t.album))
    .bind(track.as_ref().map(|t| t.duration))
    .bind(track.as_ref().map(|t| t.has_cover))
    .bind(&sticker)
    .bind(&input.video_media_id)
    .bind(now)
    .bind(now + limits::NOTE_LIFETIME_MS)
    .execute(&state.db)
    .await?;
    if let Some((old_sticker, old_video)) = old {
        for file in [old_sticker, old_video].into_iter().flatten() {
            if Some(&file) != sticker.as_ref() && Some(&file) != input.video_media_id.as_ref() {
                media::discard(&state, &file).await?;
            }
        }
    }
    let row = live_note(&state, me.id).await?.ok_or_else(crate::error::not_found)?;
    let entry = entry_of(&state, row);
    state.send(&friends::self_and_friends(&state, me.id).await?, &ServerEvent::Note { entry: entry.clone() });
    Ok(Json(entry))
}

/// `DELETE /api/notes`: removes the caller's note.
pub async fn delete(State(state): State<AppState>, Auth(me): Auth) -> Result<StatusCode> {
    let removed: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("DELETE FROM notes WHERE user_id = ? RETURNING sticker_media, video_media")
            .bind(me.id)
            .fetch_optional(&state.db)
            .await?;
    if let Some((sticker, video)) = removed {
        for file in [sticker, video].into_iter().flatten() {
            media::discard(&state, &file).await?;
        }
        crate::sealed::drop_refs(&state, "note", me.id).await?;
        state.send(&friends::self_and_friends(&state, me.id).await?, &ServerEvent::NoteGone { user_id: me.id });
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes the notes expired at `now`, and their videos (stickers stay in libraries).
pub async fn expire(state: &AppState, now: i64) -> Result<()> {
    let removed: Vec<(i64, Option<String>, Option<String>)> =
        sqlx::query_as("DELETE FROM notes WHERE expires_at <= ? RETURNING user_id, sticker_media, video_media")
            .bind(now)
            .fetch_all(&state.db)
            .await?;
    for (user, sticker, video) in removed {
        for file in [sticker, video].into_iter().flatten() {
            media::discard(state, &file).await?;
        }
        crate::sealed::drop_refs(state, "note", user).await?;
    }
    Ok(())
}

/// What a message answering `author`'s live note quotes. The message must go to the
/// one-to-one conversation of the two, who must be friends.
pub async fn quote_for_reply(
    state: &AppState,
    me: i64,
    conversation: i64,
    author: i64,
    reaction: bool,
) -> Result<NoteQuote> {
    if friends::direct_id(state, me, author).await? != Some(conversation) {
        return Err(bad("Une note se commente dans la conversation avec son auteur."));
    }
    if !friends::are_friends(state, me, author).await? {
        return Err(Error(StatusCode::FORBIDDEN, "Vous devez être amis pour répondre à cette note.".into()));
    }
    let note = live_note(state, author).await?.ok_or_else(|| bad("Cette note n'est plus disponible."))?;
    let track = note.track.track_id.as_ref().map(|_| {
        let title = note.track.track_title.clone().unwrap_or_default();
        match note.track.track_artist.as_deref() {
            Some(artist) if !artist.is_empty() => format!("{title} — {artist}"),
            _ => title,
        }
    });
    Ok(NoteQuote {
        user_id: author,
        text: note.text,
        track,
        sticker: note.sticker_media.is_some(),
        video: note.video_media.is_some(),
        reaction,
    })
}

/// A reaction to a note is one emoji of `REACTIONS` and nothing else. Checked before any
/// lookup so a malformed request costs nothing.
pub fn check_reaction(input: &NewMessage, body: &str) -> Result<()> {
    if !input.note_reaction {
        return Ok(());
    }
    if input.note_user_id.is_none() {
        return Err(bad("Une réaction se destine à une note."));
    }
    if !proto::REACTIONS.contains(&body) {
        return Err(bad("Réaction inconnue."));
    }
    if input.media_id.is_some()
        || input.track_id.is_some()
        || input.sticker_id.is_some()
        || !input.layers.is_empty()
        || input.temp_file_id.is_some()
        || input.reply_to.is_some()
    {
        return Err(bad("Une réaction à une note s'envoie seule."));
    }
    Ok(())
}
