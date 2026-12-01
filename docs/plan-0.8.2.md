# 0.8.2 plan (paused 2026-12-01, resume after 0.8.1 is live)

## Progress (2026-12-01): code complete except Android, checked, NOT deployed/committed

- proto, server (`notices.rs`, `posts.rs`, schema/migrate, group call `ended`) with tests
  (`post_edits_pins_replies_and_notices`, `group_calls_are_a_mesh`): server 56/56 pass.
- app: `notices.rs` (Activité section + badges on TabBar and the desktop pane toggle),
  posts (share sheet + `SharedPostCard`, edit caption, pin, replies/mentions, drafts,
  muted autoplay via `postAutoplay`), call lines (`bubble::CallLine`, 1:1 from bridge.js
  `log`, group from `GroupCall.ended`), remote mute (Olm `mute` signal), polls
  (`chat/polls.rs`, `bubble::PollCard`, votes as `Reaction.vote`). APP_VERSION 0.8.2.
- App unit tests (not in check.sh) run by hand: `cd app && cargo test content` (4 pass).
- Not done: Android `ChatService.kt` system notifications for notices (needs an APK, ask
  the user). Until then Android gets them in-app only (badge + toast while open).
- Untested on devices: everything above, plus 0.8.1's group screen share.

Scope agreed with the user (see memory `next-update-posts-group-calls`):

1. Likes / comments / replies / mentions in the Activité tab (+ unread badge) and system
   notifications. Desktop: `js::notify_desktop`. Android: needs `ChatService.kt` to handle
   a `notice` event, i.e. a new APK (ask the user before releasing with -Apps).
2. Remote mute indicator in calls: new Olm call signal `mute` `{muted}` (no server change,
   signals are opaque strings), sent on toggle and when a peer connects; `muted` in the
   participants JSON; 1:1 too.
3. Call history line in the chat: an encrypted `Content::Message` whose `Body.call` is set
   (old apps show the fallback `body` text). 1:1: the caller's app posts it at the end
   (duration or "manqué"). Group: the server sends `GroupCall { call: None, ended }` and
   the app of `ended.last` posts it. `counts()` false unless missed.
4. Feed videos autoplay muted in view (IntersectionObserver in `js/posts.js`).
5. Share a post into a chat: `Body.post = SharedPost { post_id, author_id }` + fallback
   text; new `GET /api/posts/{id}`; card opens `Overlay::Post`, "non disponible" if not
   visible (not a friend of the author).
6. Comment replies + @mentions: `post_comments.reply_to` column; `NewPostComment` body.
7. Edit caption (`PUT /api/posts/{id}`, `edited_at`) and pin one post per author
   (`posts.pinned_at`, `PostPage.pinned` on a profile's first page).
8. Composer drafts (caption + picked files kept in memory until published or discarded).
9. Polls in group chats: `Body.poll` (question, options ≤ 10, multi); votes as
   `Content::Reaction { target, emoji: None, vote: Some(choices) }` so old apps ignore
   them (they only drop the voter's reaction on the poll in their own view).

Compatibility rule found while planning: old apps turn an unknown `Content` variant into
"🔒 Message illisible" but ignore unknown fields inside `Body`, so new things go in `Body`
fields with `skip_serializing_if` (keeps `content_json_is_stable`).

## Proto drafted (removed again so 0.8.1 could ship)

```rust
// Post: + pinned: bool, edited_at: Option<i64>      (#[serde(default)])
// PostPage: + pinned: Option<Post>                  (profiles, first page only)
// PostComment: + reply_to: Option<i64>

pub struct NewPostComment { pub blob: String, pub reply_to: Option<i64>, pub mentions: Vec<i64> }

#[serde(rename_all = "snake_case")]
pub enum NoticeKind { Like, Comment, Reply, Mention }

pub struct Notice {
    pub id: i64, pub kind: NoticeKind, pub actor: User, pub post_id: i64,
    pub comment_id: Option<i64>, pub created_at: i64, pub read: bool,
}
pub struct Notices { pub notices: Vec<Notice>, pub unread: i64 }   // GET /api/notices

pub struct GroupCallEnded {
    pub call_id: String, pub video: bool, pub since: i64, pub ended_at: i64,
    pub people: i64, pub answered: bool, pub last: i64,
}

// ServerEvent::GroupCall { conversation_id, call, #[serde(default)] ended: Option<GroupCallEnded> }
// ServerEvent::Notice { notice: Notice, unread: i64 }
// ServerEvent::Notices { unread: i64 }
// Message (app-only fields, skip_serializing_if none): post: Option<SharedPost>,
//   poll: Option<Poll>, call: Option<CallLog>
```

Server: `notices` table (user_id, kind, actor_id, post_id, comment_id, created_at, read),
cascades from posts/comments; unlike and comment deletion remove their notice. Group
calls: track everyone who joined (`people`) for `GroupCallEnded`.
