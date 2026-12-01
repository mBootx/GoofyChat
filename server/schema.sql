-- Tables are created here. Columns added to an existing table also need an entry
-- in `migrate` (state.rs) for databases created before them.

CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    avatar        TEXT,
    -- At most 190 characters and 6 lines.
    bio           TEXT NOT NULL DEFAULT '',
    -- Media id of the banner (JPEG, PNG or WebP).
    banner        TEXT,
    -- Media id of a 256x256 PNG of the first frame when `avatar` is animated.
    avatar_still  TEXT,
    -- "" or a proto::FONTS id.
    name_font     TEXT NOT NULL DEFAULT '',
    -- "" or #rrggbb (lowercase).
    name_color    TEXT NOT NULL DEFAULT '',
    -- 0.6.0: custom uploaded font media id and JSON ProfileCustom.
    name_font_media TEXT,
    profile_custom  TEXT NOT NULL DEFAULT '{}',
    -- Font of the whole profile card: "" or a proto::FONTS id, and an uploaded font
    -- media id that wins over it.
    profile_font       TEXT NOT NULL DEFAULT '',
    profile_font_media TEXT,
    -- Reads and manages feedback, promotes admins (proto::OWNER_USERNAME always is).
    is_admin           INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    -- E2EE: the device this session published (POST /api/keys/devices).
    device_id  TEXT
);

CREATE TABLE IF NOT EXISTS conversations (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL DEFAULT '',
    is_group   INTEGER NOT NULL,
    direct_key TEXT UNIQUE,
    created_at INTEGER NOT NULL,
    -- 0.7.0: the pinned message (not a foreign key: it can vanish with its author).
    pinned_message_id INTEGER,
    pinned_by         INTEGER,
    pinned_at         INTEGER,
    -- E2EE: epoch of the conversation secret and SHA-256 (hex) of its delivery token;
    -- NULL when membership changed and a member must start the next epoch.
    e2ee_epoch        INTEGER NOT NULL DEFAULT 0,
    delivery_hash     TEXT,
    -- E2EE step 7: migration lease and completion flag for pre-0.7.0 plaintext messages.
    legacy_migrated   INTEGER NOT NULL DEFAULT 0,
    legacy_claimer    TEXT,
    legacy_claimed_at INTEGER
);

CREATE TABLE IF NOT EXISTS members (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    last_read       INTEGER NOT NULL DEFAULT 0,
    -- E2EE: read mark on events.
    last_read_event INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (conversation_id, user_id)
);

CREATE TABLE IF NOT EXISTS media (
    id         TEXT PRIMARY KEY,
    owner_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mime       TEXT NOT NULL,
    name       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    sender_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body            TEXT NOT NULL,
    media_id        TEXT REFERENCES media(id),
    created_at      INTEGER NOT NULL,
    -- Not a foreign key: the answer outlives the original.
    reply_to        INTEGER,
    deleted         INTEGER NOT NULL DEFAULT 0,
    -- A shared goofysound song, copied when it was sent.
    track_id        TEXT,
    track_title     TEXT,
    track_artist    TEXT,
    track_album     TEXT,
    track_duration  INTEGER,
    track_cover     INTEGER,
    -- Unix ms of the last edit by the sender.
    edited_at       INTEGER,
    -- 0.5.0: `media_id` is a sticker (sent from the sender's library).
    sticker         INTEGER NOT NULL DEFAULT 0,
    -- 0.5.0: JSON of Vec<proto::Layer> drawn over the media; '' = none.
    layers          TEXT NOT NULL DEFAULT '',
    -- 0.5.0: JSON of proto::NoteQuote, the note this message answers (copied when sent).
    note_quote      TEXT,
    -- 0.6.0: temporary 24h large file (up to 1 GB).
    temp_file_id    TEXT,
    temp_file_name  TEXT,
    temp_file_size  INTEGER,
    -- 0.7.0: JSON of proto::SystemEvent for a line written by the server (body is empty).
    system          TEXT
);

-- goofysound (Navidrome) account of a user: never the password, only a
-- Subsonic salt and token (md5(password + salt)).
CREATE TABLE IF NOT EXISTS navidrome_links (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    username   TEXT NOT NULL,
    -- One Goofy Chat account per Navidrome user.
    username_key TEXT NOT NULL UNIQUE,
    salt       TEXT NOT NULL,
    token      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

-- FileBrowser account of a user. The password is encrypted with the server secret.
CREATE TABLE IF NOT EXISTS photo_links (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    username   TEXT NOT NULL,
    password   TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS reactions (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    emoji      TEXT NOT NULL,
    PRIMARY KEY (message_id, user_id)
);

CREATE TABLE IF NOT EXISTS blocks (
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    blocked_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, blocked_id)
);

-- One-time data migrations already applied.
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- One row per pair, smaller id first.
CREATE TABLE IF NOT EXISTS friendships (
    user_a     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    user_b     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_a, user_b),
    CHECK (user_a < user_b)
);
CREATE INDEX IF NOT EXISTS idx_friendships_b ON friendships(user_b);

CREATE TABLE IF NOT EXISTS friend_requests (
    from_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    to_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id)
);
CREATE INDEX IF NOT EXISTS idx_friend_requests_to ON friend_requests(to_id);

CREATE TABLE IF NOT EXISTS message_mentions (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_mentions_user ON message_mentions(user_id);

CREATE TABLE IF NOT EXISTS stories (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    author_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- Both NULL for a reshare, which serves the current files of source_id.
    media_id    TEXT REFERENCES media(id),
    poster_id   TEXT REFERENCES media(id),
    source_id   INTEGER REFERENCES stories(id) ON DELETE CASCADE,
    is_video    INTEGER NOT NULL,
    state       TEXT NOT NULL,              -- 'processing' | 'live' | 'archived' | 'failed'
    compressed  INTEGER NOT NULL DEFAULT 0, -- archive copy made by the worker
    width       INTEGER NOT NULL DEFAULT 0,
    height      INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,           -- went live + 24 h; 0 while processing
    -- 0.5.0: JSON of Vec<proto::Layer>; '' = none. Copied by a reshare.
    layers      TEXT NOT NULL DEFAULT '',
    -- 0.5.0: the song played with the story, copied when posted (like messages).
    track_id       TEXT,
    track_title    TEXT,
    track_artist   TEXT,
    track_album    TEXT,
    track_duration INTEGER,
    track_cover    INTEGER
);
CREATE INDEX IF NOT EXISTS idx_stories_author ON stories(author_id, id);
CREATE INDEX IF NOT EXISTS idx_stories_state ON stories(state, expires_at);
CREATE INDEX IF NOT EXISTS idx_stories_media ON stories(media_id);
CREATE INDEX IF NOT EXISTS idx_stories_poster ON stories(poster_id);
CREATE INDEX IF NOT EXISTS idx_stories_source ON stories(source_id);

CREATE TABLE IF NOT EXISTS story_views (
    story_id INTEGER NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    user_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    seen_at  INTEGER NOT NULL,
    PRIMARY KEY (story_id, user_id)
);

CREATE TABLE IF NOT EXISTS story_jobs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    story_id   INTEGER NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,                  -- 'prepare' | 'archive'
    state      TEXT NOT NULL DEFAULT 'queued', -- 'queued' | 'running' | 'failed'
    attempts   INTEGER NOT NULL DEFAULT 0,
    claimed_at INTEGER,
    error      TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_story_jobs_state ON story_jobs(state, id);
CREATE INDEX IF NOT EXISTS idx_story_jobs_story ON story_jobs(story_id);

-- 0.5.0: a user's sticker library. The media may belong to someone else (a sticker
-- saved from a message); it goes with its owner's account.
CREATE TABLE IF NOT EXISTS stickers (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    media_id   TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    UNIQUE (owner_id, media_id)
);
CREATE INDEX IF NOT EXISTS idx_stickers_media ON stickers(media_id);

-- 0.5.0: one note per user, replaced by PUT /api/notes, visible to friends until
-- expires_at (expired rows are deleted by the stories expire loop).
CREATE TABLE IF NOT EXISTS notes (
    user_id        INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    text           TEXT NOT NULL,
    track_id       TEXT,
    track_title    TEXT,
    track_artist   TEXT,
    track_album    TEXT,
    track_duration INTEGER,
    track_cover    INTEGER,
    -- Media ids (not foreign keys: a sticker may be someone else's media).
    sticker_media  TEXT,
    video_media    TEXT,
    created_at     INTEGER NOT NULL,
    expires_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_notes_expires ON notes(expires_at);
CREATE INDEX IF NOT EXISTS idx_notes_sticker ON notes(sticker_media);
CREATE INDEX IF NOT EXISTS idx_notes_video ON notes(video_media);

-- 0.5.0: media used by sticker layers of a message or a story, so that media cleanup
-- and the sticker-save check find them. One of message_id / story_id is set.
CREATE TABLE IF NOT EXISTS layer_media (
    media_id   TEXT NOT NULL,
    message_id INTEGER REFERENCES messages(id) ON DELETE CASCADE,
    story_id   INTEGER REFERENCES stories(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_layer_media_media ON layer_media(media_id);
CREATE INDEX IF NOT EXISTS idx_layer_media_message ON layer_media(message_id);
CREATE INDEX IF NOT EXISTS idx_layer_media_story ON layer_media(story_id);

CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conversation_id, id);
CREATE INDEX IF NOT EXISTS idx_messages_media ON messages(media_id);
CREATE INDEX IF NOT EXISTS idx_members_user ON members(user_id);
CREATE INDEX IF NOT EXISTS idx_media_owner ON media(owner_id);
CREATE INDEX IF NOT EXISTS idx_blocks_blocked ON blocks(blocked_id);

-- 0.6.0: media referenced inside a user's profile_custom (anthem audio, scrapbook stickers).
CREATE TABLE IF NOT EXISTS profile_media (
    user_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    media_id TEXT NOT NULL REFERENCES media(id),
    kind     TEXT NOT NULL,
    PRIMARY KEY (user_id, media_id, kind)
);
CREATE INDEX IF NOT EXISTS idx_profile_media_media ON profile_media(media_id);

-- 0.6.0: profile guestbook wall.
CREATE TABLE IF NOT EXISTS profile_guestbook (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    profile_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    author_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body            TEXT NOT NULL DEFAULT '',
    sticker_media   TEXT REFERENCES media(id),
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_guestbook_profile ON profile_guestbook(profile_user_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_guestbook_sticker ON profile_guestbook(sticker_media);

-- 0.6.0: temporary large files (up to 1 GB, 24h TTL, excluded from user media quota).
CREATE TABLE IF NOT EXISTS temp_files (
    id         TEXT PRIMARY KEY,
    owner_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    uploaded   INTEGER NOT NULL DEFAULT 0,
    complete   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_temp_files_expires ON temp_files(expires_at);

-- Feedback sent from the app's settings, read by admins. Kept when the author deletes
-- their account (user_id becomes NULL, author_username stays).
CREATE TABLE IF NOT EXISTS feedback (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id         INTEGER REFERENCES users(id) ON DELETE SET NULL,
    author_username TEXT NOT NULL,
    kind            TEXT NOT NULL,                -- 'bug' | 'idea' | 'other'
    body            TEXT NOT NULL,
    app_version     TEXT NOT NULL DEFAULT '',
    platform        TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL DEFAULT 'open', -- 'open' | 'in_progress' | 'done'
    note            TEXT NOT NULL DEFAULT '',
    handled_by      INTEGER REFERENCES users(id) ON DELETE SET NULL,
    handled_at      INTEGER,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_feedback_user ON feedback(user_id);

-- 0.8.1 posts (docs/contract-0.8.1.md). `sealed`: caption and files, sealed with the
-- author's audience key; the files are blobs kept by blob_refs kind 'post'.
-- 0.8.2: pinned_at (one pinned post per author), edited_at (caption edits); both are
-- also added to older databases by state::migrate.
CREATE TABLE IF NOT EXISTS posts (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    author_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sealed     TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    pinned_at  INTEGER,
    edited_at  INTEGER
);
CREATE INDEX IF NOT EXISTS idx_posts_author ON posts(author_id, id DESC);

CREATE TABLE IF NOT EXISTS post_likes (
    post_id    INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (post_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_post_likes_user ON post_likes(user_id);

-- Sealed with the post author's audience key. 0.8.2: reply_to, the comment answered
-- (plaintext so its author can be notified; also added by state::migrate).
CREATE TABLE IF NOT EXISTS post_comments (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    post_id    INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    author_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sealed     TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    reply_to   INTEGER
);
CREATE INDEX IF NOT EXISTS idx_post_comments_post ON post_comments(post_id, id);
CREATE INDEX IF NOT EXISTS idx_post_comments_author ON post_comments(author_id);

-- 0.8.2: notifications about the recipient's posts and comments (Activité tab). No text:
-- comments are sealed. Removed with their post or comment, and when a like is taken back.
CREATE TABLE IF NOT EXISTS notices (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL, -- 'like' | 'comment' | 'reply' | 'mention'
    actor_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    post_id    INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    comment_id INTEGER REFERENCES post_comments(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    read       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_notices_user ON notices(user_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_notices_post ON notices(post_id);

-- ---- E2EE (docs/plan-e2ee.md): the server stores and routes, never reads. ----

-- Public part of each user's master signing key.
CREATE TABLE IF NOT EXISTS master_keys (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    public_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id    TEXT NOT NULL,
    -- JSON of proto::e2ee::DeviceKeys (never changes).
    keys         TEXT NOT NULL,
    name         TEXT NOT NULL DEFAULT '',
    -- JSON of proto::e2ee::OneTimeKey, handed out when no one-time key is left.
    fallback_key TEXT,
    created_at   INTEGER NOT NULL,
    last_seen    INTEGER NOT NULL,
    PRIMARY KEY (user_id, device_id)
);

CREATE TABLE IF NOT EXISTS one_time_keys (
    user_id   INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    key_id    TEXT NOT NULL,
    -- JSON of proto::e2ee::OneTimeKey.
    key       TEXT NOT NULL,
    PRIMARY KEY (user_id, device_id, key_id),
    FOREIGN KEY (user_id, device_id) REFERENCES devices(user_id, device_id) ON DELETE CASCADE
);

-- Olm messages waiting for one device. The sender is known (sessions are authenticated).
CREATE TABLE IF NOT EXISTS to_device (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id       INTEGER NOT NULL,
    device_id     TEXT NOT NULL,
    sender_user   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sender_device TEXT NOT NULL,
    -- JSON of proto::e2ee::Envelope.
    envelope      TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    FOREIGN KEY (user_id, device_id) REFERENCES devices(user_id, device_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_to_device_target ON to_device(user_id, device_id, id);
CREATE INDEX IF NOT EXISTS idx_to_device_created ON to_device(created_at);

-- Key backup sealed by the app, and its backup key wrapped by the recovery passphrase.
CREATE TABLE IF NOT EXISTS key_backups (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    wrapped    TEXT NOT NULL,
    backup     TEXT NOT NULL,
    version    INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Sticker library and synced settings, sealed by the app.
CREATE TABLE IF NOT EXISTS account_data (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    data       TEXT NOT NULL,
    version    INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Encrypted files, stored in DATA_DIR/media/<id> next to the legacy media (same backups).
CREATE TABLE IF NOT EXISTS blobs (
    id         TEXT PRIMARY KEY,
    owner_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    size       INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_blobs_owner ON blobs(owner_id);

-- Each user's audience key epoch (E2EE step 4). needs_rotation: a friendship ended since.
CREATE TABLE IF NOT EXISTS audience_epochs (
    user_id        INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    epoch          INTEGER NOT NULL,
    needs_rotation INTEGER NOT NULL DEFAULT 0
);

-- What keeps a blob: kind 'event' (ref_id = events.id), 'account', 'profile' or 'note'
-- (ref_id = user id), 'story' (stories.id) or 'guestbook' (profile_guestbook.id).
-- Blobs without a live reference are deleted a day after upload.
CREATE TABLE IF NOT EXISTS blob_refs (
    blob_id TEXT NOT NULL,
    kind    TEXT NOT NULL,
    ref_id  INTEGER NOT NULL,
    PRIMARY KEY (blob_id, kind, ref_id)
);
CREATE INDEX IF NOT EXISTS idx_blob_refs_ref ON blob_refs(kind, ref_id);

-- Encrypted conversation log. No sender: it is inside the blob.
CREATE TABLE IF NOT EXISTS events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    created_at      INTEGER NOT NULL,
    blob            BLOB NOT NULL,
    -- SHA-256 (hex) of the sender's delete secret.
    delete_hash     TEXT,
    counts          INTEGER NOT NULL DEFAULT 1,
    deleted         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_events_conv ON events(conversation_id, id);

-- Short-lived QR / 6-word device-linking rendezvous (E2EE step 6, 5-minute TTL).
CREATE TABLE IF NOT EXISTS device_links (
    code_hash  TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    request    TEXT NOT NULL,
    answer     TEXT,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_device_links_user ON device_links(user_id);
