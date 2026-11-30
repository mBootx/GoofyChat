# Goofy Chat 0.7.0: end-to-end encryption plan

Asked by the user on 2026-11-30: "full end to end encryption, same for images, stories,
notes, everything untraceable from the server". Draft for review; nothing is built yet.
Do not run builds, deploys or commits until the user asks.

## Decisions (user, 2026-11-30)

- **Metadata:** all content encrypted, sender hidden from the server, file sizes padded.
  The server may still know accounts, friendships, group membership, timing and IP
  addresses (it needs them to deliver messages and keep DMs friends-only).
- **Recovery:** both QR device linking and a recovery passphrase that unlocks an encrypted
  key backup stored on the server.
- **Everything stays stored on the server, just unreadable by it** (user, 2026-11-30):
  history, media, stories, notes, archive, backups all live on the server as ciphertext.
- **Old plaintext data:** the apps re-encrypt it and upload it back, then the server wipes
  the readable copies (see "Migration").
- **Profiles:** display name and avatar stay public (readable by the server, shown to
  strangers). Everything else on the profile is encrypted for friends.
- **Cutover:** forced update. The server refuses pre-0.7.0 apps; they show "Mettez à jour".
  This release breaks the "old clients keep working" rule on purpose.

## What the server can and cannot see after 0.7.0

| Server still sees | Server no longer sees |
|---|---|
| Accounts (username, password hash), sessions, IPs | Message text, captions, edits, reactions, mentions, replies, pins |
| Friendships, friend requests, blocks | Photos, videos, voice notes, stickers, temp files (content, name, type) |
| Conversation membership, who is online, typing | Who sent a message (no sender stored or sent with the event) |
| When an encrypted blob is posted, its padded size | Stories and notes (media, text, layers, song) |
| Story/note exists, author, time, who viewed it | Profile: bio, banner, fonts, colours, customisation, guestbook |
| Display name and avatar (public by choice) | |
| Call signalling between two users (not the media) | Group names and avatars, system lines content |
| Songs streamed through goofysound (Navidrome is server side) | Which song was shared in a message, story or note |
| "Ce jour-là" and photo import (FileBrowser lives on the same server) | Imported photos once posted |

Honest limits to tell the user in the app's help text: the server operator sees who is
online, when blobs are posted and from which IP, so timing analysis can still link a post
to a sender; group sizes and membership are visible; music playback goes through the
server.

## Cryptography

All of it in one new Rust crate, `crypto/` (workspace member), used by the app (wasm) and
tested natively by `cargo test` on the build server. JS stays glue only.

- **Library: [vodozemac](https://github.com/matrix-org/vodozemac)** (Matrix's Rust
  Olm/Megolm, Apache-2.0, audited, already used in wasm by Element). Chosen over MLS
  (openmls) because Megolm needs no ordered commit log on the server and fits groups of at
  most 50 friends; Olm handles the 1:1 device channels.
- **Devices:** each app install is a device with an identity key pair (Curve25519 +
  Ed25519) and uploads one-time keys. A user has a **master signing key** (cross-signing):
  it signs each of their devices, so friends trust new devices of a verified friend.
- **To-device messages:** Olm-encrypted, queued by the server per device, deleted once
  fetched. They carry room keys, audience keys, call signals and device-link secrets.
- **Conversations:** each sending device keeps one Megolm outbound session per
  conversation and shares its key with every member device over Olm. New members and new
  devices just receive the current key (they read from that point on); a new session when
  a device it was shared with is gone (member left or removed, device removed), after 100
  messages or 7 days.
- **Audience key (friends):** each user has a symmetric "audience key" with an epoch,
  shared with all their friends' devices over Olm, rotated when a friendship ends or a
  block is set. It encrypts the profile, notes, stories metadata and guestbook.
- **Media:** a random 256-bit key per file, XChaCha20-Poly1305 in 64 KiB chunks (random
  access for video seeking and 1 GB temp files), padded to the next size bucket (powers of
  2 below 1 MiB, then 1 MiB steps). Key, mime, name, dimensions and duration travel inside
  the encrypted message, story or note. The server stores opaque blobs only.
- **Account data:** sticker library, settings that must sync, the list of a user's own
  story content keys: one blob encrypted with a key held only by the user's devices.
- **Key backup:** the user's master keys, audience keys and inbound Megolm sessions,
  encrypted with a random backup key. The backup key is wrapped by the recovery passphrase
  (Argon2id, 64 MiB, run in wasm) and also shared to the user's own devices over Olm.
- **Local storage:** keys pickled into IndexedDB (`goofychat_keys`). Hardening later:
  keep the pickle key in Android Keystore / Windows DPAPI through the native shell.

## Sealed sender

Posting a message does not use the session token:

- Each conversation has a **delivery token** (random, known to its members, distributed
  inside Megolm/Olm). The server stores only its hash per conversation.
- `POST /api/c/{id}/events` with the delivery token, no `Authorization` header: the
  server checks the hash, that the conversation is open (friends for a 1:1, not blocked),
  rate-limits per token and per IP, stores the blob with no `sender_id`.
- The token is replaced when membership changes, a friendship ends or a block is set; the
  server can refuse the old hash at once, so friends-only and blocking still hold.
- The sender's identity is inside the ciphertext (Megolm sessions are tied to a device,
  signed by the user's master key), so recipients know who wrote it; the server does not.
- **Edit and delete:** the sender keeps a random secret per message and sends its hash
  with the post. Deleting needs the secret (the server then drops the blob); an edit is a
  new encrypted event pointing at the original.
- The app sends events through a short random delay (0-2 s) to blur timing a little.
  Not a real defence against an operator watching traffic; documented as such.

## Conversations as an encrypted event log

`messages` is replaced by `events (id, conversation_id, created_at, blob, size_bucket,
delete_hash, refs)`. The decrypted event is one of:

- `message` (text, media list with keys, sticker, layers, song, note quote, temp file,
  reply id, mentions)
- `edit`, `reaction` (add/remove), `delete` notice, `pin`/`unpin`
- `group` state: name and avatar
- `imported` legacy message (see "Migration")

Moves from server to app: mentions parsing, reply quotes, reactions aggregation, pinned
state, the last-message preview in the conversation list, "Vu" marks keep using
`members.last_read` (event ids, no content). Unread counts stay server side (count of
events). Member added/left system lines are written by the server as plaintext events
(membership is visible anyway) with no other content.

`refs` lists the media blob ids an event uses, so quota accounting and cleanup keep
working without reading content.

## Media, temp files, stickers

- One upload endpoint for encrypted blobs: `POST /api/blobs` (multipart, no mime check,
  padded size counted in the uploader's 5 GB quota), `GET /api/blobs/{id}` with Range.
- The app downloads, decrypts and shows media through `blob:` URLs, with a local
  decrypted cache in IndexedDB (size-capped). Large videos and temp files are decrypted
  chunk by chunk.
- Temp files (1 GB, 24 h) keep chunked upload; chunks are encrypted client side.
- Stickers: the library is account data (ids + keys). Sending a sticker copies its key
  into the message. The server-side "visible sticker" checks go away.
- Server-side image work goes away (`imaging.rs` validation, avatar still frame): the app
  makes the still frame and checks sizes before encrypting.

## Stories

- The **stories worker is retired**: the server cannot transcode what it cannot read.
  The app checks duration and size, makes the poster (canvas), and compresses with
  WebCodecs when available (Android WebView and WebView2 support it); otherwise uploads as
  recorded within the existing 60 MB / 30 s limits.
- A story is: media blob + poster blob (per-story keys) + metadata (keys, layers, song,
  dimensions) encrypted with the author's audience key.
- Live for 24 h as today (the server stops serving it to friends after expiry), then kept
  in the author's archive. Archive compression moves to the app (optional, later).
- `story_views` stays (the server knows who viewed; needed for "Vu par").

## Notes

The whole note (text, song, sticker key, video key) is one blob encrypted with the
author's audience key. Reactions and replies to a note become normal encrypted messages
in the 1:1 conversation, quoting the note inside the ciphertext.

## Profiles and guestbook

- Plaintext on the server: user id, username, **display name and avatar (+ still frame)**
  (user's choice: strangers and friend requests keep showing them) and the public keys.
- Encrypted with the audience key: banner, bio, fonts, colours, `ProfileCustom`, status.
  Non-friends see name + photo only.
- Guestbook entries are encrypted with the profile owner's audience key, so **the
  guestbook becomes friends-only**.

## Calls

WebRTC media is already end-to-end (DTLS-SRTP). The server relays the signalling, so it
could swap the DTLS fingerprints. Fix: SDP offers/answers and ICE candidates are sent as
Olm to-device messages to the peer's devices; the server still sees that A calls B.

## Notifications

- Desktop and the open app: decrypt and notify as today.
- Android background service (`ChatService.kt`): it cannot read the keys in phase 1, so it
  shows "Nouveau message" with the conversation name cached on the device (written by the
  app through the existing `GoofyNative` bridge). Phase 2: the `crypto` crate built for
  Android (JNI), reading Megolm inbound sessions exported by the app, for real previews.
- Mentions and replies to you: decided by the app after decrypting, so the Android service
  can't tell mentions apart in phase 1.

## Devices, linking, recovery, verification

- **First run after the update:** the app creates the device and master keys, asks the
  user to choose a recovery passphrase ("Phrase de récupération", shown with a strength
  meter and a "je l'ai notée" check), uploads the key backup.
- **New device, an old one at hand:** the new device shows a QR code (and a 6-word code
  for desktops without a camera). The old device scans or types it; they open an Olm
  channel, the old device signs the new one with the master key and sends the backup key.
- **New device, nothing at hand:** log in, type the passphrase, restore from the backup.
- **Lost passphrase and every device:** new keys, old history unreadable. Said plainly.
- **Verification:** each friendship shows a safety code (from both master keys) to compare
  in person or by QR; a changed master key shows a warning in the conversation.
- Settings gain "Appareils" (list, rename, remove) and "Chiffrement" (passphrase change,
  safety codes).

## Migration of existing data

Agreed: the app **re-encrypts old data and posts it back** as `imported` events, then the
server wipes the plaintext. The history survives a lost phone and appears on every device.

1. The 0.7.0 server keeps the old tables read-only behind `GET /api/legacy/...`.
2. For each conversation, the first member whose app migrates downloads the old messages
   and media, encrypts them into the conversation's event log (original sender and time
   inside the ciphertext, marked "importé"), uploads encrypted media, then calls
   `POST /api/legacy/conversations/{id}/done`.
3. Each user's app migrates their own notes, stories archive, sticker library and
   profile (avatar, banner, fonts...).
4. The server deletes each plaintext row and media file as soon as its import is
   confirmed, and **everything left after 30 days** (announced in the app).
5. The plaintext copies inside the nightly backups age out with the backup rotation; the
   user decides whether to purge older backups at once.

## Server changes (summary)

New tables: `devices`, `one_time_keys`, `master_keys`, `to_device`, `key_backups`,
`account_data`, `events`, `blobs`, `delivery_tokens`. Removed after migration: message,
note, story, profile and guestbook content columns, `message_mentions`, `reactions`,
`layer_media`, `profile_media`, the stories worker and its jobs. Every change gets tests in
`server/src/tests.rs`; the minimum app version check is a header on every request plus the
WebSocket `Auth` frame.

## Order of work

1. **Done 2026-11-30.** `crypto` crate (vodozemac 0.11.2): Olm/Megolm wrappers, media
   chunk cipher, padding, audience keys, key backup and passphrase wrapping, safety codes.
   38 native tests + wasm32 compile check pass (`build\check.ps1 crypto`). Not yet used by
   the app or the server.
2. **Done 2026-11-30.** Server: `keys.rs` (master key, devices, one-time/fallback keys,
   claim, to-device queue, key backup, account data, all with version CAS), `blobs.rs`
   (encrypted files, shape + quota checked, refs, hourly cleanup), `events.rs` (sealed
   sender log: delivery token per epoch, delete secret, read marks; add/leave/account
   deletion revoke the token and push `Rotate`), `version.rs` (`MIN_APP_VERSION`, 426 over
   HTTP, `Outdated` over the socket; empty = off). Tests drive it with the real `crypto`
   crate (server dev-dependency only). The old message endpoints are untouched until step 7.
3. **Done 2026-11-30 (compiles; not tried on a device yet).** App: `crypto::keyring`
   (sans-I/O keyring, natively tested) and `app/src/e2ee*`: keyring sealed in IndexedDB
   (its key in localStorage), passphrase screens (create / restore / start over), device
   publish + one-time key top-up, backup with CAS merge, to-device sync, lazy epoch
   rotation on send, sealed-sender posts, events rendered as `Message`s next to the old
   plaintext ones, reactions/edits/pins/deletes as events, encrypted chat files through
   `window.GoofyCrypto.upload` (composer, drop/paste, voice, camera), key-change banner.
   Known limits: temp files (1 GB, chunked) and stickers stay plaintext until step 4;
   whole files are held in memory while encrypted (100 MB cap); the decrypted cache is
   in memory only; the profile "shared media" grid shows old media only; the 0–2 s send
   jitter is not done; typing indicators still reveal who is typing.
4. **Done 2026-11-30.** Stories, notes, profiles, guestbook, stickers on the audience key /
   account data: `server/src/sealed.rs` + `app/src/e2ee/audience.rs` + `app/src/e2ee/account.rs`;
   client-side encrypted story publishing (`stories.js` + `stories.rs`), encrypted sticker
   library in `/api/keys/account-data` (`PutAccountData` emits `ServerEvent::Stickers`),
   encrypted sticker messages and sticker layers (`Body.files`).
5. **Done 2026-11-30.** Calls signalling over Olm + Android notification fallback:
   `ToDevice::CallSignal` (`crypto/src/keyring.rs`), `ws::relay` drops plaintext
   `Offer`/`Answer`/`Ice`/`Screen`, batched 15 ms Olm queue in `app/src/e2ee/calls.rs`
   (`window.GoofyCrypto.sendCall`), cached conversation titles on Android (`ChatService.kt`
   shows "Nouveau message" on `event` and clears on `events_read`).
6. **Done 2026-11-30.** Device linking, devices page, safety codes: pure-Rust QR SVG encoder
   (`crypto/src/qr.rs`), 256-word 6-word French code + `goofychat-link:v1:` QR URI
   (`crypto/src/link.rs`), `device_links` rendezvous endpoints (`server/src/keys.rs`),
   `BarcodeDetector` scanner (`app/js/qr.js`), `DevicesSettings`, `EncryptionSettings`
   (passphrase change + 20-digit / QR safety codes with verified badges) in
   `app/src/e2ee/devices.rs`.
7. **Done 2026-11-30.** Migration endpoints and app flow; wipe; forced update; worker retired
   from `deploy/docker-compose.yml` (`MIN_APP_VERSION=0.7.0`): `server/src/legacy.rs`
   (`status`, `claim`, `messages`, `import`, `done`, in-place `seal_note`/`seal_story`/
   `seal_guestbook`, `wipe_expired` after 30 days, `410 Gone` on legacy plaintext writes
   when `MIN_APP_VERSION` is set), `app/src/e2ee/migrate.rs` (`Content::Imported` marked
   "importé"), `OutdatedScreen` on HTTP 426 / `ServerEvent::Outdated`, `APP_VERSION` and
   `tauri.conf.json` bumped to `0.7.0`. All checks pass (`51` crypto + `52 + 3` server +
   `5` proto + `3` app content tests, wasm32 check, `node --check` on all 11 JS files,
   zero warnings).
8. Release 0.7.0 when the user asks. Later: Android native decryption for previews,
   pickle key in the OS keystore, optional story archive compression.

## Open points for the user

- Android background notifications say "Nouveau message" without the text until phase 2.
- The stories worker goes away; videos are compressed by the phone when possible.
