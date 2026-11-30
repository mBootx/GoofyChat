# Goofy Chat 0.7.0 contract

Scope agreed with the user on 2026-11-30: add members to groups, pinned messages, react to
notes, "Ce jour-là", automatic encrypted backups, plus the manual update check already in the
tree (unreleased 0.6.2 work). End-to-end encryption is a mandatory future requirement: don't
add new server-side reading of message contents. Write as much as possible in Rust; JS only as
thin browser-API glue.

## 1. Rules

- French UI text. English code comments. Motion tokens from `app/motion.css`; respect reduced
  motion. Phone width first (≥ 320 px, 44 px touch targets), desktop wide layout too.
- No builds, deploys, commits or pushes. Verify with
  `powershell -ExecutionPolicy Bypass -File build\check.ps1 all` (runs on the home server),
  which must end with `=== CHECK OK` and zero `^warning`/`^error` lines. Several packages run in
  parallel: if the check fails in a file you don't own, wait a minute and run it again;
  never "fix" another package's code. Don't bump versions.
- Old clients must keep working: new fields are `#[serde(default)]`; new columns go in
  `schema.sql` (fresh databases) and in the `COLUMNS` list in `server/src/state.rs`
  (migration); extend the `old_databases_are_migrated` test for new columns.
- Every server change has tests in `server/src/tests.rs` (helpers: `app()`, `call`, `account`,
  `befriend`, `direct`, `say`, `history`, `upload`).

## 2. Ownership

| Package | Who | Owns |
|---|---|---|
| A: groups + pins | Sonnet | `server/src/api.rs` conversation handlers (create/leave + new members/pin), `server/src/messages.rs` system-message and pin parts, `app/src/chat.rs`, `app/src/chat/bubble.rs`, `app/src/activity.rs` `MembersPane`, `app/android/ChatService.kt` (skip system messages), chat CSS |
| B: note reactions + Ce jour-là | Sonnet | `server/src/notes.rs`, `server/src/photos.rs`, the note part of `messages.rs::send`, `app/src/notes.rs`, `app/src/home.rs` (card), `app/src/photos.rs`, notes/nav/home CSS; in `bubble.rs` only `NoteQuoteLine` |
| C: backups | main session | new `server/src/backup.rs`, `server/src/main.rs`, `Config` in `server/src/state.rs`, `server/Cargo.toml`, `deploy/docker-compose.yml`, README backup section |

Shared files (`proto/src/lib.rs`, `server/src/api.rs` route list, `server/src/tests.rs`,
`server/schema.sql`, `state.rs` `COLUMNS`, `app/src/main.rs` event arms): edit only your own
lines, re-read before editing. The proto additions below are already written; don't change
them, ask in your report if one is wrong.

## 3. Proto (already in `proto/src/lib.rs`)

- `limits::GROUP_MEMBERS = 50`, `limits::ON_THIS_DAY_PER_YEAR = 12`, `limits::ON_THIS_DAY_YEARS = 15`.
- `Message.system: Option<SystemEvent>`; `enum SystemEvent { Added { users: Vec<User> }, Left,
  Pinned { message_id }, Unpinned }` (`#[serde(tag = "kind")]`).
- `Conversation.pinned: Option<Pinned>`; `Pinned { message: Message, by: User, at: i64 }`.
- `AddMembers { user_ids }` for `POST /api/conversations/{id}/members`.
- `PinMessage { message_id: Option<i64> }` for `PUT /api/conversations/{id}/pin`.
- `NewMessage.note_reaction: bool`, `NoteQuote.reaction: bool`.
- `YearPhotos { year, years_ago, photos }`, `OnThisDay { date, years }` for
  `GET /api/photos/on-this-day?date=YYYY-MM-DD&tz=<minutes east of UTC>`.

## 4. Package A: groups and pins

Server:
- `POST /api/conversations/{id}/members` (`AddMembers`): caller must be a member of a group
  (`is_group`), else 403/400. Every id must be a friend of the caller, not blocked either way
  with the caller, not already a member (silently skip duplicates; 400 if nothing left to
  add). Total members ≤ `GROUP_MEMBERS` (400 "Un groupe compte au plus 50 membres."). New
  members' `last_read` = the latest message id (no unread backlog; they can scroll the
  history). Inserts one system message `Added { users }` from the caller. Sends
  `ServerEvent::Conversation { id }` to all members (new ones included) and the usual message
  event for the system line.
- Leaving a group inserts a `Left` system message (when members remain) before the
  `Conversation` event.
- System messages: stored in `messages` with a new nullable `system` TEXT column (JSON of
  `SystemEvent`), empty body, sender = actor. `history`, `last_message`, unread counts and
  search/summary paths must handle them: they count as the last message (so the list shows
  "Léa a ajouté Max"), but don't increase anyone's unread count and don't trigger mention
  logic. Refuse reply_to / edit / react / delete / pin on a system message (400). Users in
  `Added` are serialized as `User` snapshots at send time.
- Pins: nullable columns `conversations.pinned_message_id`, `pinned_by`, `pinned_at`.
  `PUT /api/conversations/{id}/pin` (`PinMessage`): any member of a not-locked conversation
  (one-to-one or group). The message must be in that conversation, not deleted, not system.
  Pinning replaces the previous pin. Inserts a `Pinned { message_id }` / `Unpinned` system
  line; unpinning when nothing is pinned is a no-op 204 without a line. Deleting the pinned
  message clears the pin (no system line). `Conversation.pinned` is filled in the conversation
  list/detail responses. Event: `ServerEvent::Conversation { id }` to members (+ the system line).
- Android `ChatService.kt`: never notify for a message whose `system` is non-null.

App:
- Group info (`ConversationMenu` in `chat.rs` and `MembersPane` in `activity.rs`): "Ajouter
  des membres" opens a picker of the caller's friends not already in the group (avatar,
  name, checkbox, search field), "Ajouter (N)" posts. Hidden in one-to-one conversations.
- System lines render as a centred small grey line in the conversation (no bubble, no
  long-press menu): "Léa a ajouté Max et Zoé", "Léa a quitté le groupe", "Léa a épinglé un
  message" (tap jumps to it), "Léa a retiré le message épinglé". Use "Vous" for the caller.
  The conversation list preview uses the same text (`ui::message_summary`).
- Message long-press menu: "Épingler" / "Désépingler" (for the pinned one), hidden for system,
  deleted and locked.
- Pinned bar under the chat header when `pinned` is set: pin icon, sender name + one-line
  summary; tap jumps to the message; an "×" unpins. Jump: if the bubble (`[data-msg="id"]`)
  is loaded, scroll it into view (centred, smooth unless reduced motion) and flash a
  highlight; otherwise load older pages (existing history pagination) until found, up to 10
  pages, else toast "Message trop ancien.". Write the jump in Rust (`web_sys`
  `scroll_into_view_with_scroll_into_view_options`), adding web-sys features in
  `app/Cargo.toml` if needed.

## 5. Package B: note reactions and Ce jour-là

Note reactions:
- `NoteViewer` (friend's note): a row of the `REACTIONS` emojis above the reply field. Tap
  sends `NewMessage { body: emoji, note_user_id, note_reaction: true }` through the same
  direct-conversation path as replies, then a short confirmation (emoji pop animation + toast
  "Réaction envoyée").
- Server (`messages.rs` note branch + `notes::quote_for_reply`): with `note_reaction`, `body`
  must be one of `REACTIONS`, and media/track/sticker/layers/temp file/reply must be absent
  (400 otherwise); the stored `NoteQuote.reaction = true`. `note_reaction` without
  `note_user_id` is 400.
- `NoteQuoteLine` in `bubble.rs`: when `note.reaction`, label "A réagi à ta note" /
  "Réaction à la note de {name}" and show the emoji large instead of a text bubble.

Ce jour-là:
- Server `GET /api/photos/on-this-day?date=YYYY-MM-DD&tz=<minutes>` (both optional; default
  today UTC): needs a linked Photos account (same "not linked" handling as `GET /api/photos`).
  For each of the last `ON_THIS_DAY_YEARS` years, list that year's month folders
  (`[Album/]YYYY/MM`, the same discovery as `list_photos`) and keep items whose `taken`,
  shifted by `tz`, falls on the same month and day. At most `ON_THIS_DAY_PER_YEAR` per year,
  newest first; skip empty years. Cache the result per user and date for 1 hour in memory.
  Same rate limiting style as `list_photos`. Tests with the fake FileBrowser router in
  tests.rs.
- `GET /api/photos/thumb` accepts an optional `size=large` (FileBrowser preview size `large`)
  for the full-screen view; default stays small.
- App: a "Ce jour-là" card on the home screen under the friends row, only when the result is
  non-empty: title "Ce jour-là", per year a label ("Il y a 1 an" / "Il y a N ans") and a
  horizontal strip of thumbnails (videos with a play badge). Tap opens a full-screen viewer
  (large preview, swipe/arrows between that day's photos, Escape/back closes). A "×" hides the
  card until tomorrow (per-device `localStorage`, wrapped in try/catch). Loaded once per app
  start and when the date changes; nothing shown while loading or on error.

## 6. Package C: backups

See `server/src/backup.rs` and the README "Backups" section.
