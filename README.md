# Goofy Chat

Self-hosted chat for Android, Windows and Linux: friends (added by username),
one-to-one and group conversations, rich profiles (bio, banner, animated avatar,
name font and colour), 24-hour photo and video stories with a private archive,
photo, video and audio sending, in-chat camera, voice messages, replies
(also by swiping a message left), reactions, edits, `@mentions`, typing
indicators, read receipts, online presence, one-to-one voice and video calls
with screen sharing, and notifications without any third-party push service.
Since 0.5.0: text, stickers and a song over story and chat-camera photos and
videos; a sticker library (import an image whole or cut it out, send stickers,
save other people's); 24-hour notes (100 characters plus a song, a sticker or a
short video) on top of the Messages tab; and every friend with their online
status on the home row. Since 0.6.0: un-mirrored front-camera photos, an in-app changelog modal on each update
and in Settings, 10 profile customizations (card theme, animated name effects,
animated avatar frames & shapes, live canvas particles, card & banner styles,
profile anthem, sticker scrapbook, mood status/pronouns/badges, clickable social links,
rich bio, and friend guestbook), custom `.ttf`/`.otf`/`.woff2` fonts for the app and
profile names, a 29-token custom color palette editor with 14 presets, custom `.mp3`
ringtones, and 24-hour temporary large file sharing up to 1 GB (excluded from user
storage quotas). People can block each other,
leave groups, delete their messages and delete their account. Each device can
change the theme, accent colour, bubble style and colours, message font, chat
wallpaper, text size, reduced motion and ringtone. The interface is in French.

Since 0.7.0, Goofy Chat is **end-to-end encrypted** (`docs/plan-e2ee.md`): messages,
reactions, edits, pins and media use Olm/Megolm with sealed sender; stories, notes,
private profile fields and guestbooks use per-user audience keys; stickers are encrypted
in account data; and WebRTC call SDP/ICE signalling travels over Olm. Display names and
avatars remain public so friend requests work, and the server operator still sees account
names, the friend graph, group membership, online presence, typing indicators, connection
metadata, and goofysound music activity.

## Layout

| Folder | Content |
|---|---|
| `crypto/` | End-to-end encryption library (`vodozemac` Olm/Megolm, media AEAD, audience keys, Argon2id key backup, QR & 6-word device linking, safety codes) |
| `server/` | Rust API and WebSocket server (axum, SQLite) |
| `proto/` | Types shared by the server and the app |
| `app/` | The app: Dioxus UI, `js/` thin browser glue, Tauri 2 shell (`src-tauri/`, with `desktop.rs` for the Windows/Linux tray, notifications and updates), Kotlin code for Android (`android/`) |
| `deploy/` | Docker Compose stack: chat server and coturn (call relay) |
| `build/` | Scripts that build the signed APK (Docker, Linux) and the desktop packages |

## Server

Create `deploy/.env`:

```
TURN_HOST=chat.example.org
TURN_SECRET=<long random string>
PUBLIC_IP=<public IPv4 address>
LAN_IP=<LAN address of the server>
INVITE_CODE=<optional: required to sign up; leave empty for open sign-up>
MIN_APP_VERSION=0.7.0
```

Then run `docker compose up -d --build` in `deploy/`. The server tests run
during the image build.

- A reverse proxy must terminate HTTPS, forward to `LAN_IP:8880` with WebSocket
  support, and set `X-Real-IP`.
- For calls, forward port `7880` (TCP and UDP) and UDP `10000-10100` on the router.
- `MIN_APP_VERSION` refuses older apps with `426 Upgrade Required` and makes legacy
  pre-0.7.0 plaintext tables read-only while apps migrate old data; any unmigrated
  plaintext left after 30 days is wiped automatically.
- Per-user media storage quota defaults to 15 GB (`USER_QUOTA_MB=15360`), shared
  across encrypted blobs and legacy media; all users together 100 GB
  (`TOTAL_QUOTA_MB=102400`). One file is at most 400 MB (`MAX_UPLOAD_MB=400`: files are
  encrypted whole in the app's memory, so a phone needs well over 1 GB free to send
  one that size). Temporary large files up to 5 GB expire after
  24 hours and have their own server cap (`TEMP_QUOTA_MB=30720`). Stored files are also
  copied once into the nightly backups, so plan about twice the total on disk.
- All data is in the `goofychat_data` Docker volume. It includes `secret.key`, which
  signs music, photo and story links and encrypts the stored FileBrowser passwords.
  Losing it means everyone must link their photos again. The server backs it all up
  by itself (next section).

## Backups

Since 0.6.2 the server makes an encrypted backup every night, while it keeps running.

1. Create the key once and keep a copy **away from this machine** (a password manager):
   without it the backups can't be read.
   `docker compose run --rm --no-deps server chat-server backup-key`
2. Put it in `deploy/.env` as `BACKUP_KEY=<the 64 characters>`. Optional:
   `BACKUP_HOUR` (default 4, local time), `BACKUP_KEEP_DAILY` (7),
   `BACKUP_KEEP_WEEKLY` (4), `BACKUP_HOST_DIR` (default `~/goofychat-backups/auto`).
3. Create the folder for the server's user:
   `mkdir -p ~/goofychat-backups/auto && docker run --rm -v ~/goofychat-backups/auto:/b debian:bookworm-slim chown 10001 /b`
4. `docker compose up -d server`. Check it right away with
   `docker compose exec server chat-server backup-now`.

What it writes into the folder:
- `snapshots/YYYYMMDD-HHMMSS/`: the database (a consistent copy) and `secret.key`.
- `media/`: every file, encrypted once, then only the new ones each night.
- `trash/`: files deleted from the server, kept as long as the oldest snapshot.
- `status.json`: the last run's result.

Each snapshot is decrypted again and checked before older ones are removed. Copy the
folder off-site (another disk, `rclone` to a cloud drive): it is encrypted with
XChaCha20-Poly1305, so it can safely sit on someone else's storage.

To restore, into a new or empty folder of the data volume:
`docker compose exec server chat-server backup-restore latest /data/restore`
(or a snapshot name instead of `latest`). It writes `chat.db`, `secret.key` and `media/`.
Stop the server, move them into place of the old ones, and start it again.

## SelfHost-hub (music and photos)

Goofy Chat can use the services of [SelfHost-hub](https://github.com/mBootx/SelfHost-hub):

- **goofysound** (Navidrome): share a song in a conversation as a card with a
  player, use a song as a ringtone, and see what friends are listening to
  (the Activité column on wide screens, 🎵 lines in lists and chat headers).
- **Photos** (FileBrowser Quantum): "Mes photos SelfHost-hub" in the attach
  menu lists the camera backups, filtered by date, and sends the chosen ones.

Optional settings in `deploy/.env` (an empty value turns the feature off):

```
NAVIDROME_URL=http://navidrome:4533          # default; reached through the navidrome_default network
FILEBROWSER_URL=https://files.example.org
PHOTOS_FOLDER=/backups/photos/{user}         # default; {user} is the FileBrowser account name
```

The compose file attaches the server to Navidrome's existing Docker network,
`navidrome_default`. That network must exist before `docker compose up`.

Each person links their accounts once, in Réglages › SelfHost-hub, with their
goofysound and FileBrowser usernames and passwords. The server checks them
first, then keeps:

- for goofysound, the username and a Subsonic salt and token. It never keeps
  the password. A goofysound account can be linked to one Goofy Chat account only;
- for Photos, the username and the password, encrypted with `secret.key`
  (FileBrowser has no other way to log in again).

Unlinking, or deleting the Goofy Chat account, removes them. Shared songs play
for every member of the conversation, using the sharer's account. Who is
listening is visible to friends and to people who share a conversation with that
person, and never between people who blocked each other.

## APK

Run `sh build/build-apk.sh` on a Linux machine with Docker. The result is
`dist/GoofyChat.apk`. The server address is set by `SERVER` in `app/src/api.rs`.

The signing key is created on the first build in `~/goofychat-keys`. Back it up:
Android only installs an update signed with the same key.

## Desktop (Windows)

The usual way is to cross-build on the Linux machine that builds the APK: run
`sh build/build-windows.sh`. It builds a toolchain image on top of the APK
image (NSIS, LLVM, cargo-xwin, which downloads the Windows SDK once and
accepts its licence) and writes `dist/GoofyChat-setup.exe`. Tauri calls this
cross-build experimental, and the installer is not signed.

To build on Windows instead, run `powershell -ExecutionPolicy Bypass -File build\build-desktop.ps1` on
Windows with Rust (MSVC), Visual Studio Build Tools and the WebView2 runtime.
The first run installs nothing automatically except the wasm target; install
the tools once with `cargo install trunk --locked` and
`cargo install tauri-cli --version "^2" --locked`. The result is
`dist-desktop\GoofyChat-setup.exe` (per-user install, no admin needed). Use
`-Server <url>` to build for another server.

- Same features as the phone app. A wide window shows the conversation list
  and the chat side by side.
- Closing the window keeps Goofy Chat in the system tray, so messages and calls
  still notify. Use Quitter in the tray menu to close it.
- Updates: the app checks the same latest GitHub release and installs the asset
  named exactly `GoofyChat-setup.exe`. No signing key is needed, but Windows
  SmartScreen may warn on the first install because the installer is unsigned.

## Desktop (Linux)

Since 0.7.0 Linux ships as a Flatpak. Run `sh build/build-flatpak.sh` on the
Linux build machine. The result is `dist/GoofyChat.flatpak` (x86_64, about 4 MB:
WebKitGTK, GStreamer and the rest come from the GNOME runtime on Flathub).

- Install it with `flatpak install --user GoofyChat.flatpak`; Flatpak downloads
  the GNOME runtime from Flathub the first time.
- Same shell as on Windows: tray icon, notifications through the desktop's
  notification server, start with the session (through the desktop's Background
  portal, which may ask once).
- Updates: the Flatpak does not update itself; install the newer
  `GoofyChat.flatpak` from the latest release over it.
- Calls depend on WebRTC support in the runtime's WebKitGTK; try them first.

The old AppImage (`sh build/build-linux.sh`, last released in 0.6.2) is no
longer published. AppImage users install the Flatpak once; it keeps its own
data, so they sign in again and link the device (QR code or recovery phrase).

## Live interface updates (most releases)

The apps (Android, Windows, Flatpak) serve their interface from the newest **signed
bundle** published on the server, falling back to the copy built into them
(`app/src-tauri/src/live.rs`, `proto/src/ui.rs`). A change to the interface (anything
in `app/src`, `app/js`, the CSS, fonts) therefore needs no new APK, installer or
Flatpak:

1. Raise `APP_VERSION` in `app/src/changelog.rs` and add its changelog entry.
2. If the server changed too, deploy it first.
3. On the PC: `powershell -ExecutionPolicy Bypass -File build\release-ui.ps1`.
   The interface is built once on the build machine, its manifest is signed on the
   PC with `%USERPROFILE%\.goofychat\ui-signing.key`, then published to
   `~/goofychat-ui` (mounted read-only into the server at `/ui`).

Apps check every 3 hours and at start, download only the changed files, check the
Ed25519 signature and every SHA-256, then offer "Recharger" (or switch at the next
start). The server cannot push code: only the PC's key can sign. **Back up
`ui-signing.key`**; losing it means a full app release with a new key
(`release-ui.ps1 -Keygen`, which rewrites `proto/ui-signing.pub`).

Safety nets: an interface that needs a newer shell (`proto::ui::SHELL_API`, bump it
when the interface starts to rely on new shell commands or Kotlin bridge methods) is
ignored by older apps; one that fails to start twice in a row is set aside and the
built-in interface comes back.

A full release (below) is only needed when the shell changes: `app/src-tauri`,
`app/android`, `tauri.conf.json`, permissions, or `SHELL_API`. Build the three
packages from the same interface with `release-ui.ps1 -Apps` (the UI is built once
and reused, `PREBUILT_UI=1`).

## Releasing an update

The app looks at the latest release of `mBootx/GoofyChat` when opened (at most
every six hours) and offers to install it when its version is higher. The
repository must stay public.

1. Raise `version` in `app/src-tauri/tauri.conf.json` and `APP_VERSION` in `app/src/changelog.rs`, for example to `0.7.0`.
2. Build the APK and the desktop apps (`build/build-apk.sh`,
   `build/build-windows.sh` and `build/build-flatpak.sh`, all on the Linux build
   machine).
3. On GitHub, publish a release tagged like `v0.7.0` and attach
   `GoofyChat.apk` (rename `dist/GoofyChat.apk` if needed: the phone takes the
   first asset ending in `.apk`), `GoofyChat-setup.exe` and
   `GoofyChat.flatpak`. Drafts and pre-releases are ignored.

Always sign with the same key, or Android refuses the update. Anyone who can
publish a release can offer an update, so protect the GitHub account.

## Known limits

- Blocking stops private messages, calls and new invitations. Messages from a
  blocked person stay visible in groups you share.
- 24-hour temporary large files (up to 1 GB) are not end-to-end encrypted.
- Android background notifications show `"Nouveau message"` under the conversation
  name until the app is opened.
- Android may still delay notifications on a sleeping phone, and some
  manufacturers block the restart after a reboot.
