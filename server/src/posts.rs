//! 0.8.1 posts (docs/contract-0.8.1.md): permanent photos, videos and text shown to the
//! author's friends, with likes and comments. The caption and the files' keys are sealed
//! with the author's audience key, comments with the post author's key: the server stores
//! them and checks who may read them, it reads none of it. Likes are plaintext metadata.
//! 0.8.2 (docs/plan-0.8.2.md): one post fetched alone (shared in a chat), caption edits,
//! a pinned post per author, comment replies and mentions, and notifications.

use crate::{
    auth::{now_ms, Auth, UserRow, USER_COLS},
    error::{bad, not_found, Error, Result},
    friends, notices,
    sealed::{check, discard_all, drop_refs, set_refs},
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use proto::{
    e2ee::Sealed, limits, NewPostComment, NoticeKind, PinPost, Post, PostComment, PostLikes, PostPage, ServerEvent, User,
};
use serde::Deserialize;
use std::time::Duration;

#[derive(sqlx::FromRow)]
struct PostRow {
    /// Aliased: the author's columns have an `id` too.
    #[sqlx(rename = "post_id")]
    id: i64,
    created_at: i64,
    sealed: String,
    likes: i64,
    liked: bool,
    comments: i64,
    pinned: bool,
    edited_at: Option<i64>,
    #[sqlx(flatten)]
    author: UserRow,
}

/// Posts with their author (`u`), counts and whether `?1` (the caller) likes them.
const SELECT: &str = "SELECT p.id AS post_id, p.created_at, p.sealed,
    (SELECT COUNT(*) FROM post_likes l WHERE l.post_id = p.id) AS likes,
    EXISTS (SELECT 1 FROM post_likes l WHERE l.post_id = p.id AND l.user_id = ?1) AS liked,
    (SELECT COUNT(*) FROM post_comments c WHERE c.post_id = p.id) AS comments,
    p.pinned_at IS NOT NULL AS pinned, p.edited_at";

fn post_of(row: PostRow) -> Post {
    Post {
        id: row.id,
        author: row.author.into(),
        created_at: row.created_at,
        sealed: row.sealed,
        likes: row.likes,
        liked: row.liked,
        comments: row.comments,
        pinned: row.pinned,
        edited_at: row.edited_at,
    }
}

fn slow_down(message: &str) -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, message.into())
}

async fn post_by_id(state: &AppState, me: i64, id: i64) -> Result<Option<Post>> {
    let row: Option<PostRow> =
        sqlx::query_as(&format!("{SELECT}, {USER_COLS} FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = ?2"))
            .bind(me)
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    Ok(row.map(post_of))
}

/// Whether `user` may see `author`'s posts.
async fn can_see(state: &AppState, user: i64, author: i64) -> Result<bool> {
    Ok(user == author || friends::are_friends(state, user, author).await?)
}

/// The post as `me` sees it, when `me` is its author or a friend of its author.
async fn visible_post(state: &AppState, me: i64, id: i64) -> Result<Post> {
    let post = post_by_id(state, me, id).await?.ok_or_else(not_found)?;
    if !can_see(state, me, post.author.id).await? {
        return Err(not_found());
    }
    Ok(post)
}

/// Who receives the events of `author`'s posts.
async fn audience(state: &AppState, author: i64) -> Result<Vec<i64>> {
    friends::self_and_friends(state, author).await
}

/// Sends a changed post to its audience. `liked` is the sender's: recipients keep theirs.
async fn announce(state: &AppState, id: i64) -> Result<()> {
    if let Some(post) = post_by_id(state, 0, id).await? {
        state.send(&audience(state, post.author.id).await?, &ServerEvent::Post { post });
    }
    Ok(())
}

/// `POST /api/posts`.
pub async fn create(State(state): State<AppState>, Auth(me): Auth, Json(mut input): Json<Sealed>) -> Result<Json<Post>> {
    check(&mut input)?;
    if !state.allow(me.id.to_string(), "post", 30, Duration::from_secs(86400)) {
        return Err(slow_down("Trop de publications aujourd'hui."));
    }
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let id = sqlx::query("INSERT INTO posts (author_id, sealed, created_at) VALUES (?, ?, ?)")
        .bind(me.id)
        .bind(&input.blob)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
    set_refs(&mut tx, "post", id, &input.refs).await?;
    tx.commit().await?;
    let post = Post { id, author: me.clone(), created_at: now, sealed: input.blob, ..Default::default() };
    state.send(&audience(&state, me.id).await?, &ServerEvent::Post { post: post.clone() });
    Ok(Json(post))
}

/// 0.8.2 `GET /api/posts/{id}`: one post (shared in a conversation), for its author and
/// their friends.
pub async fn get(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<Json<Post>> {
    Ok(Json(visible_post(&state, me.id, id).await?))
}

/// 0.8.2 `PUT /api/posts/{id}`: the author replaces the sealed caption and files (the app
/// re-seals the same files with the new caption). Files no longer used are deleted.
pub async fn edit(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(mut input): Json<Sealed>,
) -> Result<Json<Post>> {
    check(&mut input)?;
    if !state.allow(me.id.to_string(), "post-edit", 60, Duration::from_secs(3600)) {
        return Err(slow_down("Trop de modifications, patientez."));
    }
    let mut tx = state.db.begin().await?;
    let changed = sqlx::query("UPDATE posts SET sealed = ?, edited_at = ? WHERE id = ? AND author_id = ?")
        .bind(&input.blob)
        .bind(now_ms())
        .bind(id)
        .bind(me.id)
        .execute(&mut *tx)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(not_found());
    }
    let unused = set_refs(&mut tx, "post", id, &input.refs).await?;
    tx.commit().await?;
    discard_all(&state, unused).await?;
    announce(&state, id).await?;
    Ok(Json(visible_post(&state, me.id, id).await?))
}

/// 0.8.2 `PUT /api/posts/{id}/pin`: pins the author's post on their profile (the one
/// pinned before is unpinned), or unpins it.
pub async fn pin(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(input): Json<PinPost>,
) -> Result<Json<Post>> {
    let mut tx = state.db.begin().await?;
    let owned = sqlx::query("SELECT 1 FROM posts WHERE id = ? AND author_id = ?")
        .bind(id)
        .bind(me.id)
        .fetch_optional(&mut *tx)
        .await?;
    if owned.is_none() {
        return Err(not_found());
    }
    let before: Vec<(i64,)> =
        sqlx::query_as("UPDATE posts SET pinned_at = NULL WHERE author_id = ? AND pinned_at IS NOT NULL RETURNING id")
            .bind(me.id)
            .fetch_all(&mut *tx)
            .await?;
    if input.pinned {
        sqlx::query("UPDATE posts SET pinned_at = ? WHERE id = ?").bind(now_ms()).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let mut changed: Vec<i64> = before.into_iter().map(|(p,)| p).collect();
    changed.push(id);
    changed.sort_unstable();
    changed.dedup();
    for post in changed {
        announce(&state, post).await?;
    }
    Ok(Json(visible_post(&state, me.id, id).await?))
}

#[derive(Deserialize)]
pub struct Before {
    before: Option<i64>,
}

fn page(posts: Vec<Post>) -> PostPage {
    let next = (posts.len() == limits::POSTS_PAGE).then(|| posts.last().map(|p| p.id)).flatten();
    PostPage { posts, next, pinned: None }
}

/// `GET /api/posts?before=`: the caller's and their friends' posts, newest first.
pub async fn feed(State(state): State<AppState>, Auth(me): Auth, Query(q): Query<Before>) -> Result<Json<PostPage>> {
    let rows: Vec<PostRow> = sqlx::query_as(&format!(
        "{SELECT}, {USER_COLS} FROM posts p JOIN users u ON u.id = p.author_id
         WHERE p.id < ?2 AND (p.author_id = ?1 OR p.author_id IN
           (SELECT CASE WHEN user_a = ?1 THEN user_b ELSE user_a END FROM friendships
            WHERE user_a = ?1 OR user_b = ?1))
         ORDER BY p.id DESC LIMIT ?3"
    ))
    .bind(me.id)
    .bind(q.before.unwrap_or(i64::MAX))
    .bind(limits::POSTS_PAGE as i64)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(page(rows.into_iter().map(post_of).collect())))
}

/// `GET /api/users/{id}/posts?before=`: one user's posts, for themselves and their friends.
/// The first page also names the pinned post.
pub async fn of_user(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(user): Path<i64>,
    Query(q): Query<Before>,
) -> Result<Json<PostPage>> {
    if !can_see(&state, me.id, user).await? {
        return Ok(Json(PostPage::default()));
    }
    let rows: Vec<PostRow> = sqlx::query_as(&format!(
        "{SELECT}, {USER_COLS} FROM posts p JOIN users u ON u.id = p.author_id
         WHERE p.author_id = ?3 AND p.id < ?2 ORDER BY p.id DESC LIMIT ?4"
    ))
    .bind(me.id)
    .bind(q.before.unwrap_or(i64::MAX))
    .bind(user)
    .bind(limits::POSTS_PAGE as i64)
    .fetch_all(&state.db)
    .await?;
    let mut out = page(rows.into_iter().map(post_of).collect());
    if q.before.is_none() {
        let pinned: Option<PostRow> = sqlx::query_as(&format!(
            "{SELECT}, {USER_COLS} FROM posts p JOIN users u ON u.id = p.author_id
             WHERE p.author_id = ?2 AND p.pinned_at IS NOT NULL LIMIT 1"
        ))
        .bind(me.id)
        .bind(user)
        .fetch_optional(&state.db)
        .await?;
        out.pinned = pinned.map(post_of);
    }
    Ok(Json(out))
}

/// `DELETE /api/posts/{id}`: the author removes a post with its comments, likes, files
/// and notifications.
pub async fn delete(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<StatusCode> {
    let notified = notices::holders(&state, id, None).await?;
    let removed = sqlx::query("DELETE FROM posts WHERE id = ? AND author_id = ?")
        .bind(id)
        .bind(me.id)
        .execute(&state.db)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(not_found());
    }
    drop_refs(&state, "post", id).await?;
    state.send(&audience(&state, me.id).await?, &ServerEvent::PostGone { id });
    notices::refresh(&state, notified).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_like(state: &AppState, me: User, id: i64, like: bool) -> Result<Json<PostLikes>> {
    let post = visible_post(state, me.id, id).await?;
    if !state.allow(me.id.to_string(), "post-like", 600, Duration::from_secs(3600)) {
        return Err(slow_down("Trop de j'aime, patientez."));
    }
    let done = if like {
        sqlx::query("INSERT OR IGNORE INTO post_likes (post_id, user_id, created_at) VALUES (?, ?, ?)")
            .bind(id)
            .bind(me.id)
            .bind(now_ms())
            .execute(&state.db)
            .await?
    } else {
        sqlx::query("DELETE FROM post_likes WHERE post_id = ? AND user_id = ?").bind(id).bind(me.id).execute(&state.db).await?
    };
    let changed = done.rows_affected() > 0;
    let (likes,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM post_likes WHERE post_id = ?").bind(id).fetch_one(&state.db).await?;
    if changed {
        let event = ServerEvent::PostLiked { id, likes, user: me.clone(), liked: like };
        state.send(&audience(state, post.author.id).await?, &event);
        if like {
            notices::add(state, post.author.id, NoticeKind::Like, &me, id, None).await?;
        } else {
            notices::remove_like(state, id, me.id).await?;
        }
    }
    Ok(Json(PostLikes { likes, liked: like }))
}

/// `PUT /api/posts/{id}/like`.
pub async fn like(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<Json<PostLikes>> {
    set_like(&state, me, id, true).await
}

/// `DELETE /api/posts/{id}/like`.
pub async fn unlike(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<Json<PostLikes>> {
    set_like(&state, me, id, false).await
}

/// `GET /api/posts/{id}/likes`: who likes it, newest first.
pub async fn likers(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<Json<Vec<User>>> {
    visible_post(&state, me.id, id).await?;
    let rows: Vec<UserRow> = sqlx::query_as(&format!(
        "SELECT {USER_COLS} FROM post_likes l JOIN users u ON u.id = l.user_id
         WHERE l.post_id = ? ORDER BY l.created_at DESC LIMIT 500"
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

#[derive(sqlx::FromRow)]
struct CommentRow {
    #[sqlx(rename = "comment_id")]
    id: i64,
    post_id: i64,
    created_at: i64,
    sealed: String,
    reply_to: Option<i64>,
    #[sqlx(flatten)]
    author: UserRow,
}

fn comment_of(row: CommentRow) -> PostComment {
    PostComment {
        id: row.id,
        post_id: row.post_id,
        author: row.author.into(),
        created_at: row.created_at,
        sealed: row.sealed,
        reply_to: row.reply_to,
    }
}

async fn comment_count(state: &AppState, post: i64) -> Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM post_comments WHERE post_id = ?").bind(post).fetch_one(&state.db).await?;
    Ok(count)
}

/// `GET /api/posts/{id}/comments`: the newest comments, oldest first.
pub async fn comments(State(state): State<AppState>, Auth(me): Auth, Path(id): Path<i64>) -> Result<Json<Vec<PostComment>>> {
    visible_post(&state, me.id, id).await?;
    let rows: Vec<CommentRow> = sqlx::query_as(&format!(
        "SELECT * FROM (SELECT c.id AS comment_id, c.post_id, c.created_at, c.sealed, c.reply_to, {USER_COLS}
           FROM post_comments c JOIN users u ON u.id = c.author_id
           WHERE c.post_id = ? ORDER BY c.id DESC LIMIT ?) ORDER BY comment_id"
    ))
    .bind(id)
    .bind(limits::POST_COMMENTS as i64)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(comment_of).collect()))
}

/// `POST /api/posts/{id}/comments`: text only, sealed with the post author's key. Notifies
/// the post's author, the author of the comment answered and the people mentioned (once
/// each, those who can see the post only).
pub async fn comment(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path(id): Path<i64>,
    Json(input): Json<NewPostComment>,
) -> Result<Json<PostComment>> {
    let mut sealed = Sealed { blob: input.blob, refs: vec![], guestbook_open: false };
    check(&mut sealed)?;
    if sealed.blob.len() > limits::POST_COMMENT_SEALED {
        return Err(bad("Commentaire invalide."));
    }
    let post = visible_post(&state, me.id, id).await?;
    if !state.allow(me.id.to_string(), "post-comment", 120, Duration::from_secs(3600)) {
        return Err(slow_down("Trop de commentaires, patientez."));
    }
    let answered = match input.reply_to {
        Some(parent) => {
            let row: Option<(i64,)> = sqlx::query_as("SELECT author_id FROM post_comments WHERE id = ? AND post_id = ?")
                .bind(parent)
                .bind(id)
                .fetch_optional(&state.db)
                .await?;
            Some(row.ok_or_else(|| bad("Ce commentaire n'existe plus."))?.0)
        }
        None => None,
    };
    let now = now_ms();
    let comment_id =
        sqlx::query("INSERT INTO post_comments (post_id, author_id, sealed, created_at, reply_to) VALUES (?, ?, ?, ?, ?)")
            .bind(id)
            .bind(me.id)
            .bind(&sealed.blob)
            .bind(now)
            .bind(input.reply_to)
            .execute(&state.db)
            .await?
            .last_insert_rowid();
    let comment = PostComment {
        id: comment_id,
        post_id: id,
        author: me.clone(),
        created_at: now,
        sealed: sealed.blob,
        reply_to: input.reply_to,
    };
    let comments = comment_count(&state, id).await?;
    let event = ServerEvent::PostCommented { comment: comment.clone(), comments };
    state.send(&audience(&state, post.author.id).await?, &event);

    // One notification per person: a reply beats a comment, which beats a mention.
    let mut told = vec![me.id];
    if let Some(parent_author) = answered {
        if !told.contains(&parent_author) {
            notices::add(&state, parent_author, NoticeKind::Reply, &me, id, Some(comment_id)).await?;
            told.push(parent_author);
        }
    }
    if !told.contains(&post.author.id) {
        notices::add(&state, post.author.id, NoticeKind::Comment, &me, id, Some(comment_id)).await?;
        told.push(post.author.id);
    }
    for user in input.mentions.into_iter().take(limits::POST_COMMENT_MENTIONS) {
        if told.contains(&user) || !can_see(&state, user, post.author.id).await? {
            continue;
        }
        notices::add(&state, user, NoticeKind::Mention, &me, id, Some(comment_id)).await?;
        told.push(user);
    }
    Ok(Json(comment))
}

/// `DELETE /api/posts/{id}/comments/{comment}`: by its author or the post's author.
pub async fn delete_comment(
    State(state): State<AppState>,
    Auth(me): Auth,
    Path((id, comment)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let post = visible_post(&state, me.id, id).await?;
    let notified = notices::holders(&state, id, Some(comment)).await?;
    let removed = sqlx::query("DELETE FROM post_comments WHERE id = ? AND post_id = ? AND (author_id = ? OR ? = ?)")
        .bind(comment)
        .bind(id)
        .bind(me.id)
        .bind(post.author.id)
        .bind(me.id)
        .execute(&state.db)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(not_found());
    }
    let comments = comment_count(&state, id).await?;
    state.send(&audience(&state, post.author.id).await?, &ServerEvent::PostCommentGone { post_id: id, id: comment, comments });
    notices::refresh(&state, notified).await?;
    Ok(StatusCode::NO_CONTENT)
}
