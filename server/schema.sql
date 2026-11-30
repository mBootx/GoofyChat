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
    profile_font_media TEXT
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL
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
    pinned_at         INTEGER
);

CREATE TABLE IF NOT EXISTS members (
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    last_read       INTEGER NOT NULL DEFAULT 0,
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
