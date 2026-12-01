# Contract 0.8.1: posts and group calls

Agreed with the user on 2026-12-01 (after 0.8.0). Scope: friend **posts** with likes and
comments on the Accueil feed, and **group calls**: screen sharing, a "Rejoindre l'appel" bar
while a call runs, and ringing a member again. No shell change: ships as a server deploy
plus a live interface update (`build\release-ui.ps1`), no APK/setup.exe/Flatpak.

## 1. Posts

### 1.1 What a post is
- Permanent (until its author deletes it). Up to `POST_ITEMS` = 10 photos/videos, swipeable,
  plus a caption (`POST_CAPTION_CHARS` = 2200). A text-only post is allowed.
- Seen by the author and the author's friends (checked by the server on every read).
- **E2EE:** caption, files' keys, sizes and video posters are sealed with the author's
  audience key, purpose `post` (`crypto::audience::Purpose::Post`). Files are encrypted
  blobs kept alive by `blob_refs` kind `post`.
- **Likes** are plaintext metadata (who liked what), like story views. Anyone who can see the
  post sees the count and the list of likers.
- **Comments** (`COMMENT_CHARS` = 500, text only) are sealed with the *post author's*
  audience key, purpose `post_comment`, like guestbook entries: every reader of the post can
  read them. The server knows who commented and when.

### 1.2 API (all need a session)
| Route | |
|---|---|
| `POST /api/posts` | body `Sealed` (`refs` = blob ids, may be empty) → `Post` |
| `GET /api/posts?before=` | feed: own + friends' posts, newest first, `PostPage` (20) |
| `GET /api/users/{id}/posts?before=` | one user's posts (self or friend; else `[]`) |
| `DELETE /api/posts/{id}` | author only; comments, likes and files go too |
| `PUT` / `DELETE /api/posts/{id}/like` | → `PostLikes { likes, liked }` |
| `GET /api/posts/{id}/likes` | `Vec<User>`, newest first |
| `GET /api/posts/{id}/comments` | `Vec<PostComment>`, oldest first (last 500) |
| `POST /api/posts/{id}/comments` | body `Sealed` with empty `refs` → `PostComment` |
| `DELETE /api/posts/{id}/comments/{comment}` | comment author or post author |

A post the caller cannot see is `404`. Rate limits: 30 posts/day, 120 comments/hour,
600 likes/hour.

### 1.3 Events (to the author and the author's friends)
`Post { post }`, `PostGone { id }`, `PostLiked { id, likes, user, liked }`,
`PostCommented { comment, comments }`, `PostCommentGone { post_id, id, comments }`.
The app shows a toast to the author when someone else likes or comments.

### 1.4 App
- `app/src/posts.rs`: feed state, `PostsFeed` (replaces the placeholder on Accueil, mobile
  and desktop), `PostCard` (author, date, menu, swipeable media with dots, caption, heart,
  comment count; double-tap a photo to like), `PostComposer` overlay (pick up to 10 files,
  reorder by removing, caption, publish with progress), `PostComments` overlay (list, input,
  delete), likers list, and the posts grid on profiles (self and friends).
- `app/js/posts.js`: thin glue: pick several files, normalise photos (JPEG, long side 1920),
  video facts + poster, encrypt-upload via `GoofyCrypto.upload`.
- Sealing in `app/src/e2ee/audience.rs`: `SealedPost { caption, items: [PostItem] }`,
  `SealedComment { body }`.

## 2. Group calls

### 2.1 Call state for members
- Server event `GroupCall { conversation_id, call: Option<GroupCallInfo> }`
  (`GroupCallInfo { call_id, video, participants, since }`) to every reachable member
  whenever a group call starts, someone joins or leaves, or it ends (`call: None`). A socket
  that connects gets the current state of its conversations' calls after `Ready`.
- App: a "Appel en cours · N" bar with **Rejoindre** at the top of the group chat, and a call
  icon on the conversation's row. Rejoindre = `startGroupCall` (the server answers with the
  ongoing call, which the app joins).

### 2.2 Ring again
- A participant sends `Invite` with `to: Some(member)` for the ongoing call: the server rings
  only that member (reachable, not already in the call; 10 per minute). In the call screen,
  "Faire sonner" lists the group's members who are not in the call.

### 2.3 Screen sharing
- `canShareScreen()` (desktop) now also in group calls. The shared screen is a second video
  track sent to every peer (and to peers who join later), announced to each with the
  Olm-encrypted `screen` signal `{ on, stream }` as in one-to-one calls.
- Group stage: when someone shares, their screen fills the focus area with the tiles in a
  strip; clicking another sharer's tile focuses their screen. Double-click = full screen.
