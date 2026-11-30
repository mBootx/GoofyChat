# Handoff: E2EE 0.7.0 (Steps 1–7 done, 2026-11-30)

The plan is in `docs/plan-e2ee.md`. **Steps 1–7 are all finished and verified** (`check.ps1 all`
passes with zero warnings: `51` crypto tests + wasm32 check, `52 + 3` server tests, `5` proto
tests, `3` app `content` tests, `app` wasm32 compile check, and `node --check` on all 11 files in
`app/js/`). Step 8 (building APK / setup.exe / AppImage, deploying, committing/pushing, and
tagging `v0.7.0`) awaits the user's explicit go-ahead.

## Standing rules

- **No builds, deploys, commits or pushes unless the user asks.** Test only with
  `powershell -ExecutionPolicy Bypass -File build\check.ps1 <all|crypto|server|app>` on
  `mboot@goofyfiles.duckdns.org` with `$HOME\.ssh\chat_deploy`.
- **Never run heavy builds on the user's Windows PC.**
- **Never touch the server's other containers:** `selfhost-hub`, Nginx Proxy Manager,
  Crafty, Downtify, Dashy, FileBrowser (Podman), `navidrome`.
- **Code:** Rust first; JS is only thin glue. UI text in French, code comments and docs in
  English. Every server change needs tests in `server/src/tests.rs`.
- **Subagents:** Haiku for reading, Sonnet (high effort) for light coding, main session for
  heavy coding, never Opus subagents.

## Summary of Steps 4–7 completed in this session

- **Step 4 — Audience-key content & encrypted sticker library:**
  - `app/src/e2ee/account.rs`: sticker library sealed with `account_data_key` in
    `/api/keys/account-data` (`blob_refs` `kind = 'account'`); `put_account_data` emits
    `ServerEvent::Stickers`.
  - `app/src/stories.rs`, `app/src/stickers.rs`, `app/js/stickers.js`, `app/src/e2ee.rs`,
    `app/src/e2ee/content.rs`: sealed stories (live + archive), encrypted sticker uploads,
    encrypted sticker messages and sticker layers (`Body.files`).
- **Step 5 — Calls signalling over Olm & Android notifications:**
  - `crypto/src/keyring.rs` (`ToDevice::CallSignal`), `server/src/ws.rs` (drops plaintext
    `Offer`/`Answer`/`Ice`/`Screen`), `app/src/e2ee/calls.rs` + `app/js/bridge.js`
    (`GoofyCrypto.sendCall` with 15 ms batching), `app/android/ChatService.kt` +
    `MainActivity.kt` ("Nouveau message" under cached conversation title, cleared on
    `events_read`).
- **Step 6 — Device linking, devices page & safety codes:**
  - `crypto/src/qr.rs` (pure-Rust QR Code Model 2 SVG encoder, Versions 1–6),
    `crypto/src/link.rs` (256-word French 6-word code + QR URI, Olm + link-key transfer),
    `server/src/keys.rs` (`PUT /api/keys/devices/{id}`, `/api/keys/link*` with 5-min TTL),
    `app/js/qr.js` (`BarcodeDetector` camera scan), `app/src/e2ee/devices.rs`
    (`DevicesSettings`, `EncryptionSettings`, `ApproveDeviceModal`, `SafetyCodeModal`).
- **Step 7 — Legacy migration, plaintext cutover, 30-day wipe & forced update:**
  - `server/src/legacy.rs`: `/api/legacy/status`, `/api/legacy/conversations/{id}/{claim,messages,import,done}`,
    `/api/legacy/{note,stories/{id},guestbook/{id}}/sealed`, `wipe_expired` after 30 days,
    `410 Gone` on legacy plaintext write routes when `MIN_APP_VERSION` is set.
  - `app/src/e2ee/migrate.rs` + `app/src/e2ee/content.rs` + `app/src/chat/bubble.rs`:
    automatic background re-encryption of profile, note, stories, guestbook, conversations
    (`Content::Imported`, shown as "importé", deduplicated by `legacy_id`, preserves pin)
    and stickers; status/countdown in `EncryptionSettings`.
  - `app/src/changelog.rs` & `app/src-tauri/tauri.conf.json`: bumped to `0.7.0`;
    `OutdatedScreen` in `app/src/main.rs` + `app/src/api.rs` (`426` / `Outdated`);
    `stories` worker removed from `deploy/docker-compose.yml` (`MIN_APP_VERSION: 0.7.0`);
    `build/inside*.sh` updated to copy `/src/crypto`.

## Remaining limits to keep in mind

- **E2EE & media:**
  - A friend receives audience keys once the owner's 0.7.0 app opens and shares them; until
    then sealed profiles/notes/stories show 🔒.
  - Cosmetics (fonts, colours, frames) and the guestbook are friends-only (non-friends in
    shared groups see display name and avatar only).
  - Whole encrypted files are held in memory during encryption/decryption (100 MB cap);
    decrypted `blob:` URLs live in memory only.
  - 24h temporary large files (up to 1 GB, chunked) stay plaintext.
  - The profile "shared media" grid (`/api/users/{id}/media`) only knew legacy rows and is
    empty once legacy messages are wiped.
  - Android background notifications show `"Nouveau message"` with the cached conversation
    name (native JNI decryption is phase 2); the local keyring key lives in `localStorage`
    until moved to OS keystore in phase 2.
  - Server metadata still visible by design: accounts, display names & avatars, friend
    graph, group membership, online presence, typing indicators, send timestamps/IPs
    (no 0–2 s send jitter), call ringing (`Invite`/`Accept`/`Reject`/`Hangup`), and
    goofysound `NowPlaying` / track streams.
  - Plaintext copies inside pre-cutover nightly backups age out with backup rotation unless
    the operator purges older snapshots manually.
- **Pre-existing non-E2EE items:**
  - Front-camera videos are still not mirrored (photos were fixed in 0.6.0).
  - Group bubble colours and "Mes styles" are stored per device.
  - Downtify has no auth.
  - Group calls have no screen share and don't ring again for late joiners.
  - `crypto/Cargo.lock` exists only on the build server.
