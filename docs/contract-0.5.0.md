# Goofy Chat 0.5.0: implementation contract

Status: written 2026-11-29 from the user's request (below). Authoritative for packages A–E.
Shared types are already in `proto/src/lib.rs` (search "0.5.0"); the app scaffold (modules,
`Ctx` fields, overlays, screen, event routing, icons, CSS files) is already in place.
Do not change a proto type or a scaffolded signature: if one is really wrong, say so in
your final report instead.

User request (2026-11-29): when posting a story or sending a chat photo/video, options to
add text, music (from the goofysound server) and stickers over the picture; stickers:
import images and create stickers (whole image or cut out), stored on the server, sendable
in chats; swipe left on a message to reply; the home screen shows all friends with online
status even without a story; on top of the Messages tab, Instagram-style notes: up to 100
characters, with a song, a sticker or a short video.

## 1. Rules for every package

- UI text is French, like the rest of the app. Code comments in English.
- Motion: only `motion.css` tokens (`--dur-*`, `--ease-*`, `calc(... * var(--move))`), and
  honour `@media (prefers-reduced-motion: reduce)` and `:root[data-motion="reduced"]`.
- Colours from the theme variables (`--accent`, `--bg`, `--surface`, `--line`, `--text`,
  `--muted`, `--danger`, `--on-accent`); no gradients on buttons.
- Touch and desktop: every gesture has a mouse/keyboard equivalent.
- **No builds**: never run `build/build-*.sh`, never build Docker images, never deploy, never
  commit or push. Only package A runs `powershell -ExecutionPolicy Bypass -File build\check.ps1 server`
  (server tests on the home server). App packages do NOT run `check.ps1` (parallel edits
  would break each other's compile); the integrator compiles the app at the end, so write
  careful, compile-ready Dioxus 0.7 code and follow the existing files' patterns.
- Only edit the files your package owns (§2). If you need something from another
  package, use the scaffolded signature and leave the body to its owner.
- Media URLs: `api::media_url(id)`. Uploads from JS: `window.GoofyBridge.uploadBlob(blob, name, onProgress)`
  resolves to the media id (see `app/js/camera.js` `cameraSend`). Rust API helpers: `api::get/post/put/delete`
  (see `app/src/api.rs`). Signals that outlive a component: `spawn_forever`.
- Dioxus web needs the `mounted` feature for `onmounted` (enabled since 0.4.1); prefer it
  over `getElementById` races.

## 2. Packages and file ownership

| Pkg | Model | Owns (may edit) |
|---|---|---|
| A server | Opus | `server/**` only |
| B decor | Opus | `app/src/decor.rs`, `app/js/decor.js` (new), `app/decor.css`, `app/src/stories.rs` (composer, viewer; NOT `StoriesRow`/`ReelBubble`), `app/js/stories.js`, `app/stories.css`, `app/src/camera.rs`, `app/js/camera.js`, `app/chat.css` camera section only, `app/src/music.rs` (`TrackPicker`), `app/music.css`, `app/src/profile.rs` `MediaViewer` only |
| C stickers | Opus | `app/src/stickers.rs`, `app/js/stickers.js` (new), `app/stickers.css`, `app/src/chat/bubble.rs`, `app/src/chat/composer.rs`, `app/src/photos.rs` (`Panel`), `app/src/ui.rs` (`summary`/`message_summary` only), `app/src/profile.rs` menu entry "Mes stickers" only |
| D notes | Opus | `app/src/notes.rs`, `app/js/notes.js` (new), `app/notes.css`, `app/src/screens.rs` (`Conversations`: insert `NotesRow`), `app/src/nav.rs` (desktop: insert `NotesRow`) |
| E light | Sonnet | `app/js/gestures.js`, `app/src/chat.rs` (gesture handling only), `app/chat.css` (append swipe styles at the end), `app/src/home.rs` (`FriendsRow`), a new section at the end of `app/nav.css` |

Already done by the integrator (do not redo): proto types, `main.rs` (mods, `Ctx.notes`,
`Ctx.stickers`, `Overlay::{NoteEditor, Note{user_id}, StickerMaker}`, `Screen::Stickers`,
`ServerEvent::{Note, NoteGone, Stickers}` routing, `notes::load` + `stickers::load` on
`Ready`), icons in `ui.rs` (`sticker`, `text`, `scissors`, `note`, `reply`, `undo`, `crop`),
CSS links in `index.html`, stub files `decor.rs`, `stickers.rs`, `notes.rs`, `music::TrackPicker`.

## 3. Proto summary (see `proto/src/lib.rs` for the exact types)

- `limits`: `STICKER_SIDE` 512, `STICKER_BYTES` 1 MB, `STICKERS` 200, `NOTE_CHARS` 100,
  `NOTE_LIFETIME_MS` 24 h, `NOTE_VIDEO_MS` 10 s, `NOTE_VIDEO_BYTES` 20 MB, `LAYERS` 20,
  `LAYER_TEXT_CHARS` 200.
- `Layer { x, y, scale, rotation, content: LayerContent }` (content flattened, tag `kind`):
  `Text { text, color, font, style: TextStyle(Plain|Boxed|Outline) }` or `Sticker { media_id }`.
  `valid_layers(&[Layer])`.
- `Sticker { id, media, created_at }`, `NewSticker { media_id }`.
- `Note { user_id, text, track, sticker: Option<Media>, video: Option<Media>, created_at, expires_at }`,
  `NoteEntry { user, note }`, `NewNote { text, track_id, sticker_id, video_media_id }`,
  `NoteQuote { user_id, text, track, sticker, video }`.
- `Message` + `sticker: bool`, `layers: Vec<Layer>`, `note: Option<NoteQuote>`.
- `NewMessage` (now `Default`) + `sticker_id`, `layers`, `note_user_id`; `track_id` may now
  come with `media_id`.
- `Story` + `layers`, `track: Option<Track>`; `NewStory` (now `Default`) + `layers`, `track_id`.
- `ServerEvent::Note { entry }`, `NoteGone { user_id }`, `Stickers`.

## 4. Package A: server

Schema (new tables in `schema.sql`; new columns via `state.rs` `COLUMNS`):
- `stickers (id INTEGER PRIMARY KEY AUTOINCREMENT, owner_id → users ON DELETE CASCADE,
  media_id TEXT NOT NULL REFERENCES media(id), created_at, UNIQUE(owner_id, media_id))`.
- `notes (user_id INTEGER PRIMARY KEY → users ON DELETE CASCADE, text TEXT NOT NULL,
  track_id/title/artist/album/duration/cover (like messages), sticker_media TEXT, video_media TEXT,
  created_at, expires_at)`; one note per user, replaced by `PUT`.
- `messages`: `sticker INTEGER NOT NULL DEFAULT 0`, `layers TEXT NOT NULL DEFAULT ''` (JSON
  of `Vec<Layer>`, '' = none), `note_quote TEXT` (JSON of `NoteQuote`).
- `stories`: `layers TEXT NOT NULL DEFAULT ''`, `track_id/title/artist/album/duration/cover`.
- Media referenced only from layers must be found by cleanup and by the sticker-save check:
  keep a table `layer_media (media_id TEXT NOT NULL, message_id INTEGER REFERENCES messages(id)
  ON DELETE CASCADE, story_id INTEGER REFERENCES stories(id) ON DELETE CASCADE)` filled on insert.

Routes:
- `GET /api/stickers` → `Vec<Sticker>` (oldest first). `POST /api/stickers` (`NewSticker`) →
  `Sticker`: media must be PNG or WebP (by `imaging::probe`, not only the mime), ≤ `STICKER_BYTES`,
  both sides ≤ `STICKER_SIDE` (animated WebP allowed), library ≤ `STICKERS`; allowed when the
  caller owns the media, or the media is visible to the caller as: a sticker message or a
  sticker layer of a message in a conversation the caller is a member of, a sticker layer of a
  live story of a friend, the sticker of a friend's live note. Same media twice → return the
  existing row (200). `DELETE /api/stickers/{id}` (own only, 204). After a change, send
  `ServerEvent::Stickers` to the caller's devices.
- Messages (`messages::send`): `sticker_id` → one of the caller's stickers; then `body`,
  `media_id`, `track_id`, `layers` must be empty; stored as `media_id` = sticker media,
  `sticker = 1`. `layers` need a `media_id` that is an image or video, must pass
  `proto::valid_layers`, and every sticker layer's media must exist and be PNG/WebP ≤
  `STICKER_BYTES`. `track_id` together with `media_id` is now allowed. `note_user_id` → the
  conversation must be the one-to-one conversation with that user, who must be a friend with a
  live note; store a `NoteQuote` snapshot (track as "Titre — Artiste"). Map the new columns
  into `Message` (bad JSON → empty / none). Edits keep these fields.
- Stories (`stories::create`, `reshare`): accept `layers` (same checks, any media) and
  `track_id` (`music::lookup`, copy columns); reshare copies both; map into `Story` (track
  with `key` like messages).
- Notes: `GET /api/notes` → `Vec<NoteEntry>`: the caller's own live note first, then live
  notes of friends (not blocked either way), newest first. `PUT /api/notes` (`NewNote`) →
  `NoteEntry`: text trimmed, ≤ `NOTE_CHARS` characters, ≤ 3 lines; empty only with an
  attachment; at most one of `track_id` (`music::lookup`), `sticker_id` (own sticker),
  `video_media_id` (own media, `video/*`, ≤ `NOTE_VIDEO_BYTES`); expires_at = now + 24 h; rate
  limit 30 per day; send `ServerEvent::Note { entry }` to the author and friends.
  `DELETE /api/notes` (204) → `NoteGone` to the author and friends. Expired notes are never
  returned; the stories expire loop also deletes expired note rows (no event).
- Media cleanup (`media::unused`) and `in_use` checks must count stickers, notes
  (sticker/video) and `layer_media`.
- Tests in `server/src/tests.rs` for every route and rule above (use a tiny generated PNG
  via the `image` crate, like existing imaging tests do, if any; otherwise build one).
  `check.ps1 server` must end with `=== CHECK OK` and zero warnings.

## 5. Package B: decor (text, stickers, music over media) and layer rendering

### 5.1 Editor
`decor::DecorEditor { decor: Signal<Decor> }` is shown over the preview in
`stories::StoryComposer` (after capture or gallery pick) and in `camera::Camera` (Preview
phase). A vertical tool column on the right: **Aa** (texte), **sticker**, **musique**.
- Text: a full-screen text entry over a dimmed preview: multi-line textarea (≤ 200 chars),
  colour swatches (white, black, then `proto::NAME_COLORS`), a style button cycling
  Plain → Boxed → Outline, and font chips (system + `proto::FONTS`). "OK" adds the layer at
  the centre; tapping an existing text layer edits it.
- Sticker: `stickers::StickerPicker` in a sheet; the picked sticker becomes a sticker layer
  at the centre.
- Music: `music::TrackPicker` in a sheet; sets `decor.track`; a chip (cover + "Titre · Artiste")
  shows on the preview, tap = change/remove. The song previews while editing (`music::play`
  slot `"decor:"`, stopped when the editor goes away).
- Layers: drag to move; two fingers pinch to scale and twist to rotate; desktop: wheel =
  scale, Shift+wheel = rotate, Delete key removes the selected layer; while dragging a bin
  appears at the bottom, dropping on it deletes. Clamp to the ranges of `valid_layers`.
- Pointer maths may live in `app/js/decor.js` (report changes to Rust through
  `crate::channel()` strings) or in Rust pointer events; your choice.

### 5.2 Box rule (positions must match everywhere)
Layer positions are fractions of the **displayed media rectangle** (the media's own aspect
ratio, never cropped). Text height per line = `6% of box width × scale`; sticker width =
`30% of box width × scale` (use container query units, `container-type: size` on the
`.layers` box, `cqw`). The editor and every viewer show the media uncropped ("contain") inside
that box, so a composition looks the same in the composer, the story viewer, chat bubbles and
the media viewer. If the story viewer currently crops (cover), switch photos/videos with layers
to contain on a black background (or contain always: your call, keep it pretty).

### 5.3 Rendering
`decor::Layers { layers }` absolutely fills its nearest positioned ancestor. Place it:
- story viewer (over `StoryMedia`, same box), and play `story.track` while the story shows
  (slot `"story:{id}"`; stop on next story / close; when a story has a track, its video is
  muted); show a small music chip at the top.
- `profile::MediaViewer` over the shown media (message layers).
- Chat bubbles are package C's (it calls `decor::Layers`).
Text styles: Plain = colour + soft shadow; Boxed = rounded box of the colour with black or
white text (contrast); Outline = white text with a colour stroke (`-webkit-text-stroke` or
paint-order). Fonts via existing `font-<id>` classes.

### 5.4 Sending
Story: `NewStory { media_id, layers, track_id }`. Chat camera: `NewMessage { media_id, layers,
track_id, .. }`. Write `music::TrackPicker { on_pick: EventHandler<Track>, on_close: EventHandler<()> }`
by sharing the search/result rows of `MusicSheet` (MusicSheet keeps working); when the account
is not linked, show the same hint MusicSheet shows.

## 6. Package C: stickers

- `stickers::load(ctx)`: `GET /api/stickers` → `ctx.stickers`.
- Maker (used by `StickerMaker` overlay, `StickerLibrary` and inside `StickerPicker`): pick an
  image (`input type=file accept=image/*`), then two modes:
  - **Image entière**: the whole image, scaled so its long side ≤ 512.
  - **Découper**: freehand lasso with finger or mouse over the image (path drawn live,
    "Recommencer"), closed automatically on release; result = pixels inside the path, trimmed
    to the path's bounding box, transparent outside; optional "Contour blanc" toggle (white
    sticker border, a few px). Pinch/wheel zoom is a nice-to-have, not required.
  Output: WebP with alpha when `canvas.toBlob("image/webp")` really returns WebP, else PNG;
  long side ≤ 512; if > 1 MB, shrink until it fits. Upload with `GoofyBridge.uploadBlob`, then
  `POST /api/stickers {media_id}`, add to `ctx.stickers`, toast "Sticker créé". Canvas work in
  `app/js/stickers.js`.
- `StickerPicker { on_pick, on_close }`: a sheet (mobile) / popover-sized panel (desktop) with
  the grid of `ctx.stickers` (lazy `img`), and "Créer un sticker" opening the maker inside the
  picker (never an overlay). Empty state: short explanation + create button.
- `StickerLibrary` (`Screen::Stickers`): header "Mes stickers", grid, create, delete (select
  mode or long-press → "Supprimer", confirm). Entry: a "Mes stickers" `menu-item` in
  `profile.rs` next to "Archives des stories" (icon `sticker`).
- Chat: a sticker button in the composer (`Panel::Stickers` in `photos.rs`) opening the picker;
  picking sends `NewMessage { sticker_id: Some(id), .. }` (honours `reply_to`).
- Bubbles (`bubble.rs`): `message.sticker` → the image large (max 160 px, no bubble
  background, reactions still work, long-press menu adds **"Ajouter à mes stickers"** when the
  media is not already in `ctx.stickers` → `POST /api/stickers`); photos/videos with
  `message.layers` → wrap the media in a positioned box and draw `decor::Layers`; a message
  with `track` and `media` shows both; `message.note` → a small quote above the text: "A
  répondu à ta note" (when the note was mine) or "Réponse à la note de {name}" with the note
  text / "♪ titre" / "Sticker" / "Vidéo".
- `ui::summary`/`message_summary`: sticker → "Sticker", note reply → its text.

## 7. Package D: notes

- `notes::load` (`GET /api/notes` → `ctx.notes`), `on_note` (replace by `user.id`, keep own
  first then newest first), `on_note_gone`. Everywhere, ignore notes with `expires_at <= now`.
- `NotesRow`: horizontal scroller, inserted in `screens::Conversations` between the header and
  `ConversationList`, and in the desktop side nav above `ConversationList` (compact).
  First item: me — my avatar with my note's bubble above it, or a "+" bubble "Ta note" →
  `Overlay::NoteEditor`. Then each friend with a live note: avatar (online dot from
  `ctx.is_online`), a speech bubble above (text clamped to 2 lines; song → "♪ Titre" line;
  sticker → small sticker image; video → small round looping muted video), first name below.
  Tap → `Overlay::Note { user_id }`. No notes from friends → only my item.
- `NoteEditor`: text area (100 chars, counter), live preview bubble, attachment chips
  **Musique** (`music::TrackPicker`), **Sticker** (`stickers::StickerPicker`), **Vidéo**
  (record ≤ 10 s with the front camera in `app/js/notes.js`: getUserMedia + MediaRecorder,
  hold-to-record or tap start/stop, preview loop; also "Galerie" for a short video file ≤ 20 MB,
  checked for duration ≤ 10.5 s in JS); at most one attachment (choosing one replaces the
  other); "Partager" (uploads the video if any, then `PUT /api/notes`); when a note exists:
  "Supprimer la note" (`DELETE /api/notes`). Caption "Visible par tes amis pendant 24 h".
- `NoteViewer { user_id }`: the note large (author, time ago), plays its song (`music::play`
  slot `"note:{user_id}"`, stopped on close) or its video with sound; a reply field
  "Répondre à {prénom}…" → find the one-to-one conversation (`Friend.direct_id`) or create it
  (`POST /api/conversations { member_ids: [id], name: None }`), then
  `chat::post_message(ctx, conv, NewMessage { body, note_user_id: Some(id), .. })`, toast
  "Réponse envoyée", close. For my own note: "Modifier" (→ editor) and "Supprimer".

## 8. Package E: swipe to reply, friends on the home row

- Swipe left on a message bubble to reply (touch and pen; mouse drag too): in
  `gestures.js`, when a pointer that started on a `[data-msg]` bubble moves left more than
  10 px with |dx| > |dy|, enter swipe mode (cancel the long press), translate that bubble left
  with the finger (max 80 px, resistance after 56 px), show a reply icon beside it, vibrate
  (`GoofyBridge.vibrate(10)`) once when passing 56 px; on release past 56 px emit
  `reply:<id>`; always animate back (motion tokens). Vertical scrolling must keep working.
  `chat.rs` handles `reply:<id>` like `MenuAction::Reply` (not for deleted messages or locked
  conversations) and focuses the composer input.
- Home: write `home::FriendsRow` and use it instead of `stories::StoriesRow` in both places of
  `home.rs`. Items: my "Ta story" bubble (same behaviour as today's StoriesRow own bubble), then
  ALL friends (`ctx.friends`): friends with a live reel first (unseen before seen), then the
  others online first, then by name. Each: avatar with the story ring when they have a reel,
  online dot (`ctx.is_online`), first name. Tap: reel → `Overlay::Stories { user_id }`, else
  `ctx.open(Screen::Profile(id))`. No friends → the existing hint. Do not edit `stories.rs`
  (package B owns it): read `StoriesRow`/`ReelBubble` there and reuse their CSS classes; the
  integrator deletes the old row afterwards.

## 9. Integration (integrator)
Compile and fix with `check.ps1 all` until zero warnings; remove `stories::StoriesRow`/
`ReelBubble` if unused; bump `tauri.conf.json` to 0.5.0; README; manual test checklist.
No build, no deploy, no release until the user asks.
