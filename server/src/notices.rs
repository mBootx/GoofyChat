//! 0.8.2 notifications (docs/plan-0.8.2.md): likes, comments, replies and mentions around
//! the recipient's posts and comments, listed in the Activité tab. They carry who did what
//! on which post, never text: comments are sealed.

use crate::{
    auth::{now_ms, Auth, UserRow, USER_COLS},
    error::Result,
    state::AppState,
};
use axum::{extract::State, http::StatusCode, Json};
use proto::{limits, Notice, NoticeKind, Notices, ServerEvent, User};

fn kind_name(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Like => "like",
        NoticeKind::Comment => "comment",
        NoticeKind::Reply => "reply",
        NoticeKind::Mention => "mention",
    }
}

fn kind_of(name: &str) -> Option<NoticeKind> {
    Some(match name {
        "like" => NoticeKind::Like,
        "comment" => NoticeKind::Comment,
        "reply" => NoticeKind::Reply,
        "mention" => NoticeKind::Mention,
        _ => return None,
    })
}

#[derive(sqlx::FromRow)]
struct NoticeRow {
    #[sqlx(rename = "notice_id")]
    id: i64,
    kind: String,
    post_id: i64,
    comment_id: Option<i64>,
    created_at: i64,
    read: bool,
    #[sqlx(flatten)]
    actor: UserRow,
}

pub async fn unread(state: &AppState, user: i64) -> Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM notices WHERE user_id = ? AND read = 0").bind(user).fetch_one(&state.db).await?;
    Ok(count)
}

/// Records a notification for `user` (never about their own action) and tells their devices.
pub async fn add(state: &AppState, user: i64, kind: NoticeKind, actor: &User, post: i64, comment: Option<i64>) -> Result<()> {
    if user == actor.id {
        return Ok(());
    }
    let now = now_ms();
    let id = sqlx::query(
        "INSERT INTO notices (user_id, kind, actor_id, post_id, comment_id, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(user)
    .bind(kind_name(kind))
    .bind(actor.id)
    .bind(post)
    .bind(comment)
    .bind(now)
    .execute(&state.db)
    .await?
    .last_insert_rowid();
    // Only the newest ones are kept.
    sqlx::query(
        "DELETE FROM notices WHERE user_id = ?1 AND id NOT IN
           (SELECT id FROM notices WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2)",
    )
    .bind(user)
    .bind(limits::NOTICES as i64)
    .execute(&state.db)
    .await?;
    let notice = Notice { id, kind, actor: actor.clone(), post_id: post, comment_id: comment, created_at: now, read: false };
    let unread = unread(state, user).await?;
    state.send(&[user], &ServerEvent::Notice { notice, unread });
    Ok(())
}

/// Takes back a like's notification.
pub async fn remove_like(state: &AppState, post: i64, actor: i64) -> Result<()> {
    let gone: Vec<(i64,)> = sqlx::query_as(
        "DELETE FROM notices WHERE post_id = ? AND actor_id = ? AND kind = 'like' RETURNING user_id",
    )
    .bind(post)
    .bind(actor)
    .fetch_all(&state.db)
    .await?;
    refresh(state, gone.into_iter().map(|(u,)| u).collect()).await
}

/// Who has notifications about `post` (or only its comment `comment`): call before
/// deleting it, then [`refresh`] them once the cascade removed the rows.
pub async fn holders(state: &AppState, post: i64, comment: Option<i64>) -> Result<Vec<i64>> {
    let rows: Vec<(i64,)> = match comment {
        Some(c) => sqlx::query_as("SELECT DISTINCT user_id FROM notices WHERE comment_id = ?").bind(c).fetch_all(&state.db).await?,
        None => sqlx::query_as("SELECT DISTINCT user_id FROM notices WHERE post_id = ?").bind(post).fetch_all(&state.db).await?,
    };
    Ok(rows.into_iter().map(|(u,)| u).collect())
}

/// Sends each user their unread count (notifications removed or read).
pub async fn refresh(state: &AppState, mut users: Vec<i64>) -> Result<()> {
    users.sort_unstable();
    users.dedup();
    for user in users {
        let unread = unread(state, user).await?;
        state.send(&[user], &ServerEvent::Notices { unread });
    }
    Ok(())
}

/// `GET /api/notices`: the newest notifications, newest first.
pub async fn list(State(state): State<AppState>, Auth(me): Auth) -> Result<Json<Notices>> {
    let rows: Vec<NoticeRow> = sqlx::query_as(&format!(
        "SELECT n.id AS notice_id, n.kind, n.post_id, n.comment_id, n.created_at, n.read, {USER_COLS}
         FROM notices n JOIN users u ON u.id = n.actor_id
         WHERE n.user_id = ? ORDER BY n.id DESC LIMIT ?"
    ))
    .bind(me.id)
    .bind(limits::NOTICES as i64)
    .fetch_all(&state.db)
    .await?;
    let notices = rows
        .into_iter()
        .filter_map(|r| {
            Some(Notice {
                id: r.id,
                kind: kind_of(&r.kind)?,
                actor: r.actor.into(),
                post_id: r.post_id,
                comment_id: r.comment_id,
                created_at: r.created_at,
                read: r.read,
            })
        })
        .collect();
    Ok(Json(Notices { notices, unread: unread(&state, me.id).await? }))
}

/// `POST /api/notices/read`: everything is read (the user's other devices follow).
pub async fn read_all(State(state): State<AppState>, Auth(me): Auth) -> Result<StatusCode> {
    sqlx::query("UPDATE notices SET read = 1 WHERE user_id = ? AND read = 0").bind(me.id).execute(&state.db).await?;
    state.send(&[me.id], &ServerEvent::Notices { unread: 0 });
    Ok(StatusCode::NO_CONTENT)
}
