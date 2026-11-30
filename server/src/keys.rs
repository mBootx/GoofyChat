//! E2EE key directory (docs/plan-e2ee.md): master keys, devices, one-time keys, the
//! to-device queue, the key backup and the account data. The server checks shapes,
//! sizes and who may see what; it cannot read or verify anything cryptographic (the apps
//! check every signature against the master keys they pinned).

use crate::{
    auth::{check_password, now_ms, Auth, AuthDevice},
    error::{bad, not_found, Error, Result},
    friends,
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use proto::{
    e2ee::{limits, *},
    ServerEvent,
};
use serde::Deserialize;
use sqlx::SqliteConnection;
use std::{collections::HashMap, time::Duration};

fn slow_down() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "Doucement ! Patientez un instant.".into())
}

/// Base64 (padded or not) of exactly `len` bytes.
pub fn decodes_to(text: &str, len: usize) -> bool {
    STANDARD_NO_PAD.decode(text.trim_end_matches('=')).is_ok_and(|b| b.len() == len)
}

/// A short base64 token: key ids, keys, signatures.
fn key_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

pub fn is_base64(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn valid_device_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_one_time_key(key: &OneTimeKey) -> bool {
    key_text(&key.key_id) && decodes_to(&key.key, 32) && decodes_to(&key.signature, 64)
}

fn check_device_keys(keys: &DeviceKeys, user: i64) -> Result<()> {
    let ok = keys.user_id == user
        && valid_device_id(&keys.device_id)
        && decodes_to(&keys.curve25519, 32)
        && decodes_to(&keys.ed25519, 32)
        && decodes_to(&keys.device_signature, 64)
        && decodes_to(&keys.master_signature, 64);
    if ok {
        Ok(())
    } else {
        Err(bad("Clés d'appareil invalides."))
    }
}

/// Whether `me` may read `other`'s keys and send to their devices: themselves, a friend,
/// or someone sharing a conversation (group members need each other's keys).
pub async fn key_visible(state: &AppState, me: i64, other: i64) -> Result<bool> {
    if me == other || friends::are_friends(state, me, other).await? {
        return Ok(true);
    }
    let shared = sqlx::query(
        "SELECT 1 FROM members a JOIN members b ON b.conversation_id = a.conversation_id
         WHERE a.user_id = ? AND b.user_id = ? LIMIT 1",
    )
    .bind(me)
    .bind(other)
    .fetch_optional(&state.db)
    .await?;
    Ok(shared.is_some())
}

/// Everyone who may read `user`'s keys (themselves included).
pub async fn key_audience(state: &AppState, user: i64) -> Result<Vec<i64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT ?1
         UNION SELECT CASE WHEN user_a = ?1 THEN user_b ELSE user_a END FROM friendships
               WHERE user_a = ?1 OR user_b = ?1
         UNION SELECT b.user_id FROM members a JOIN members b ON b.conversation_id = a.conversation_id
               WHERE a.user_id = ?1",
    )
    .bind(user)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

async fn announce_devices(state: &AppState, user: i64) -> Result<()> {
    let audience = key_audience(state, user).await?;
    state.send(&audience, &ServerEvent::Devices { user_id: user });
    Ok(())
}

/// `PUT /api/keys/master`.
pub async fn put_master(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<MasterKey>,
) -> Result<StatusCode> {
    if !decodes_to(&input.public_key, 32) {
        return Err(bad("Clé de chiffrement invalide."));
    }
    if !state.allow(user.id.to_string(), "master-key", 10, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let current: Option<(String,)> = sqlx::query_as("SELECT public_key FROM master_keys WHERE user_id = ?")
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?;
    match current {
        None => {
            sqlx::query("INSERT INTO master_keys (user_id, public_key, created_at) VALUES (?, ?, ?)")
                .bind(user.id)
                .bind(&input.public_key)
                .bind(now_ms())
                .execute(&state.db)
                .await?;
        }
        Some((key,)) if key == input.public_key => return Ok(StatusCode::NO_CONTENT),
        Some(_) if !input.replace => {
            return Err(Error(StatusCode::CONFLICT, "Ce compte a déjà une clé de chiffrement.".into()));
        }
        Some(_) => {
            // Starting over (lost passphrase): a stolen session alone must not do it.
            let (hash,): (String,) = sqlx::query_as("SELECT password_hash FROM users WHERE id = ?")
                .bind(user.id)
                .fetch_one(&state.db)
                .await?;
            if input.password.len() > 128 || !check_password(&state, input.password.clone(), hash).await? {
                return Err(Error(StatusCode::FORBIDDEN, "Mot de passe incorrect.".into()));
            }
            let mut tx = state.db.begin().await?;
            // Cascades to one-time keys and queued to-device messages.
            sqlx::query("DELETE FROM devices WHERE user_id = ?").bind(user.id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM key_backups WHERE user_id = ?").bind(user.id).execute(&mut *tx).await?;
            sqlx::query("UPDATE sessions SET device_id = NULL WHERE user_id = ?")
                .bind(user.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE master_keys SET public_key = ?, created_at = ? WHERE user_id = ?")
                .bind(&input.public_key)
                .bind(now_ms())
                .bind(user.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
    }
    announce_devices(&state, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/users/{id}/keys`.
pub async fn user_keys(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<i64>,
) -> Result<Json<UserKeys>> {
    if !key_visible(&state, user.id, id).await? {
        return Err(not_found());
    }
    let master: Option<(String,)> = sqlx::query_as("SELECT public_key FROM master_keys WHERE user_id = ?")
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
    let rows: Vec<(String,)> = sqlx::query_as("SELECT keys FROM devices WHERE user_id = ? ORDER BY created_at, device_id")
        .bind(id)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(UserKeys {
        user_id: id,
        master_key: master.map(|m| m.0),
        devices: rows.iter().filter_map(|(json,)| serde_json::from_str(json).ok()).collect(),
    }))
}

async fn key_count(state: &AppState, user: i64, device: &str) -> Result<KeyCount> {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM one_time_keys WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(device)
        .fetch_one(&state.db)
        .await?;
    let fallback: Option<(bool,)> =
        sqlx::query_as("SELECT fallback_key IS NOT NULL FROM devices WHERE user_id = ? AND device_id = ?")
            .bind(user)
            .bind(device)
            .fetch_optional(&state.db)
            .await?;
    Ok(KeyCount { one_time_keys: count, has_fallback: fallback.is_some_and(|f| f.0) })
}

fn check_keys(one_time_keys: &[OneTimeKey], fallback: Option<&OneTimeKey>) -> Result<()> {
    if one_time_keys.len() > limits::ONE_TIME_KEYS
        || !one_time_keys.iter().chain(fallback).all(valid_one_time_key)
    {
        return Err(bad("Clés de session invalides."));
    }
    Ok(())
}

async fn store_keys(
    conn: &mut SqliteConnection,
    user: i64,
    device: &str,
    one_time_keys: &[OneTimeKey],
    fallback: Option<&OneTimeKey>,
) -> Result<()> {
    let (stored,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM one_time_keys WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(device)
        .fetch_one(&mut *conn)
        .await?;
    if stored as usize + one_time_keys.len() > limits::ONE_TIME_KEYS {
        return Err(bad("Trop de clés de session en attente."));
    }
    for key in one_time_keys {
        sqlx::query("INSERT OR IGNORE INTO one_time_keys (user_id, device_id, key_id, key) VALUES (?, ?, ?, ?)")
            .bind(user)
            .bind(device)
            .bind(&key.key_id)
            .bind(serde_json::to_string(key).map_err(crate::error::internal)?)
            .execute(&mut *conn)
            .await?;
    }
    if let Some(fallback) = fallback {
        sqlx::query("UPDATE devices SET fallback_key = ? WHERE user_id = ? AND device_id = ?")
            .bind(serde_json::to_string(fallback).map_err(crate::error::internal)?)
            .bind(user)
            .bind(device)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn device_exists(state: &AppState, user: i64, device: &str) -> Result<bool> {
    let found = sqlx::query("SELECT 1 FROM devices WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(device)
        .fetch_optional(&state.db)
        .await?;
    Ok(found.is_some())
}

/// `POST /api/keys/devices`: publishes the session's device and binds the session to it.
pub async fn add_device(
    State(state): State<AppState>,
    auth: AuthDevice,
    Json(input): Json<NewDevice>,
) -> Result<Json<KeyCount>> {
    let user = auth.user.id;
    let keys = &input.device;
    check_device_keys(keys, user)?;
    check_keys(&input.one_time_keys, input.fallback_key.as_ref())?;
    let has_master = sqlx::query("SELECT 1 FROM master_keys WHERE user_id = ?")
        .bind(user)
        .fetch_optional(&state.db)
        .await?
        .is_some();
    if !has_master {
        return Err(bad("Créez d'abord votre clé de chiffrement."));
    }
    if !state.allow(user.to_string(), "device", 20, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    if let Some(bound) = &auth.device {
        if bound != &keys.device_id && device_exists(&state, user, bound).await? {
            return Err(Error(StatusCode::CONFLICT, "Cette session a déjà un appareil.".into()));
        }
    }
    let name: String = input.name.trim().chars().take(40).collect();
    let existing: Option<(String,)> = sqlx::query_as("SELECT keys FROM devices WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(&keys.device_id)
        .fetch_optional(&state.db)
        .await?;
    let mut tx = state.db.begin().await?;
    match existing {
        Some((json,)) => {
            // Device keys never change: a different set under the same id is refused.
            if serde_json::from_str::<DeviceKeys>(&json).ok().as_ref() != Some(keys) {
                return Err(Error(StatusCode::CONFLICT, "Cet appareil existe déjà avec d'autres clés.".into()));
            }
            if !name.is_empty() {
                sqlx::query("UPDATE devices SET name = ? WHERE user_id = ? AND device_id = ?")
                    .bind(&name)
                    .bind(user)
                    .bind(&keys.device_id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        None => {
            let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM devices WHERE user_id = ?")
                .bind(user)
                .fetch_one(&mut *tx)
                .await?;
            if count as usize >= limits::DEVICES {
                return Err(bad("Trop d'appareils : retirez-en un dans les réglages."));
            }
            let now = now_ms();
            sqlx::query(
                "INSERT INTO devices (user_id, device_id, keys, name, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(user)
            .bind(&keys.device_id)
            .bind(serde_json::to_string(keys).map_err(crate::error::internal)?)
            .bind(&name)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query("UPDATE sessions SET device_id = ? WHERE token_hash = ?")
        .bind(&keys.device_id)
        .bind(&auth.token_hash)
        .execute(&mut *tx)
        .await?;
    store_keys(&mut tx, user, &keys.device_id, &input.one_time_keys, input.fallback_key.as_ref()).await?;
    tx.commit().await?;
    announce_devices(&state, user).await?;
    Ok(Json(key_count(&state, user, &keys.device_id).await?))
}

/// `GET /api/keys/devices`.
pub async fn list_devices(State(state): State<AppState>, auth: AuthDevice) -> Result<Json<Vec<OwnDevice>>> {
    let rows: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT device_id, keys, name, created_at, last_seen FROM devices WHERE user_id = ? ORDER BY created_at",
    )
    .bind(auth.user.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|(id, json, name, created_at, last_seen)| {
                let keys = serde_json::from_str(&json).ok()?;
                Some(OwnDevice { current: auth.device.as_deref() == Some(id.as_str()), keys, name, created_at, last_seen })
            })
            .collect(),
    ))
}

/// `PUT /api/keys/devices/{device_id}`: renames one of the caller's devices.
pub async fn rename_device(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(device): Path<String>,
    Json(input): Json<RenameDevice>,
) -> Result<StatusCode> {
    let name: String = input.name.trim().chars().take(40).collect();
    if name.is_empty() {
        return Err(bad("Donnez un nom à l'appareil."));
    }
    let updated = sqlx::query("UPDATE devices SET name = ? WHERE user_id = ? AND device_id = ?")
        .bind(&name)
        .bind(user.id)
        .bind(&device)
        .execute(&state.db)
        .await?
        .rows_affected();
    if updated == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/keys/devices/{device_id}`: removes one of the caller's devices and signs
/// out its sessions.
pub async fn delete_device(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(device): Path<String>,
) -> Result<StatusCode> {
    let user = auth.user.id;
    let mut tx = state.db.begin().await?;
    let removed = sqlx::query("DELETE FROM devices WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(&device)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(not_found());
    }
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND device_id = ?")
        .bind(user)
        .bind(&device)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    announce_devices(&state, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/keys/one-time`.
pub async fn one_time_count(State(state): State<AppState>, auth: AuthDevice) -> Result<Json<KeyCount>> {
    let device = auth.require_device()?;
    Ok(Json(key_count(&state, auth.user.id, device).await?))
}

/// `POST /api/keys/one-time`.
pub async fn upload_keys(
    State(state): State<AppState>,
    auth: AuthDevice,
    Json(input): Json<UploadKeys>,
) -> Result<Json<KeyCount>> {
    let user = auth.user.id;
    let device = auth.require_device()?;
    check_keys(&input.one_time_keys, input.fallback_key.as_ref())?;
    if !device_exists(&state, user, device).await? {
        return Err(bad("Cet appareil n'existe plus : reconnectez-vous."));
    }
    if !state.allow(user.to_string(), "upload-keys", 60, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let mut tx = state.db.begin().await?;
    store_keys(&mut tx, user, device, &input.one_time_keys, input.fallback_key.as_ref()).await?;
    tx.commit().await?;
    Ok(Json(key_count(&state, user, device).await?))
}

/// Caches [`key_visible`] over one request.
struct Visibility<'a> {
    state: &'a AppState,
    me: i64,
    known: HashMap<i64, bool>,
}

impl<'a> Visibility<'a> {
    fn new(state: &'a AppState, me: i64) -> Self {
        Visibility { state, me, known: HashMap::new() }
    }

    async fn check(&mut self, other: i64) -> Result<bool> {
        if let Some(&visible) = self.known.get(&other) {
            return Ok(visible);
        }
        let visible = key_visible(self.state, self.me, other).await?;
        self.known.insert(other, visible);
        Ok(visible)
    }
}

/// `POST /api/keys/claim`: takes one one-time key per device (the fallback key when none
/// is left).
pub async fn claim(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<Claim>,
) -> Result<Json<Vec<ClaimedKey>>> {
    if input.devices.len() > limits::TO_DEVICE_BATCH {
        return Err(bad("Trop d'appareils à la fois."));
    }
    if !state.allow(user.id.to_string(), "claim", 120, Duration::from_secs(600)) {
        return Err(slow_down());
    }
    let mut visibility = Visibility::new(&state, user.id);
    let mut out = Vec::with_capacity(input.devices.len());
    for target in input.devices {
        let mut claimed = ClaimedKey { user_id: target.user_id, device_id: target.device_id, key: None, fallback: false };
        if visibility.check(claimed.user_id).await? {
            let mut tx = state.db.begin().await?;
            let one: Option<(String, String)> = sqlx::query_as(
                "SELECT key_id, key FROM one_time_keys WHERE user_id = ? AND device_id = ? ORDER BY key_id LIMIT 1",
            )
            .bind(claimed.user_id)
            .bind(&claimed.device_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((key_id, json)) = one {
                sqlx::query("DELETE FROM one_time_keys WHERE user_id = ? AND device_id = ? AND key_id = ?")
                    .bind(claimed.user_id)
                    .bind(&claimed.device_id)
                    .bind(&key_id)
                    .execute(&mut *tx)
                    .await?;
                claimed.key = serde_json::from_str(&json).ok();
            } else {
                let fallback: Option<(Option<String>,)> =
                    sqlx::query_as("SELECT fallback_key FROM devices WHERE user_id = ? AND device_id = ?")
                        .bind(claimed.user_id)
                        .bind(&claimed.device_id)
                        .fetch_optional(&mut *tx)
                        .await?;
                claimed.key = fallback.and_then(|f| f.0).and_then(|json| serde_json::from_str(&json).ok());
                claimed.fallback = claimed.key.is_some();
            }
            tx.commit().await?;
        }
        out.push(claimed);
    }
    Ok(Json(out))
}

/// `POST /api/to-device`. Messages to unknown devices (removed meanwhile) are dropped.
pub async fn send_to_device(
    State(state): State<AppState>,
    auth: AuthDevice,
    Json(input): Json<SendToDevice>,
) -> Result<StatusCode> {
    let sender = auth.user.id;
    let sender_device = auth.require_device()?.to_string();
    if input.messages.is_empty() || input.messages.len() > limits::TO_DEVICE_BATCH {
        return Err(bad("Nombre de messages invalide."));
    }
    if !state.allow(sender.to_string(), "to-device", 300, Duration::from_secs(60)) {
        return Err(slow_down());
    }
    let mut visibility = Visibility::new(&state, sender);
    let mut recipients = Vec::new();
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    for message in &input.messages {
        let envelope = serde_json::to_string(&message.envelope).map_err(crate::error::internal)?;
        if envelope.len() > limits::TO_DEVICE_BYTES || !key_text(&message.envelope.sender_key) {
            return Err(bad("Message chiffré invalide."));
        }
        if !visibility.check(message.user_id).await? {
            return Err(not_found());
        }
        let stored = sqlx::query(
            "INSERT INTO to_device (user_id, device_id, sender_user, sender_device, envelope, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM devices WHERE user_id = ?1 AND device_id = ?2)",
        )
        .bind(message.user_id)
        .bind(&message.device_id)
        .bind(sender)
        .bind(&sender_device)
        .bind(&envelope)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if stored > 0 && !recipients.contains(&message.user_id) {
            recipients.push(message.user_id);
        }
    }
    tx.commit().await?;
    state.send(&recipients, &ServerEvent::ToDevice);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct After {
    after: Option<i64>,
}

/// `GET /api/to-device?after=`.
pub async fn fetch_to_device(
    State(state): State<AppState>,
    auth: AuthDevice,
    Query(page): Query<After>,
) -> Result<Json<Vec<ToDeviceMessage>>> {
    let user = auth.user.id;
    let device = auth.require_device()?;
    let after = page.after.unwrap_or(0);
    if after > 0 {
        sqlx::query("DELETE FROM to_device WHERE user_id = ? AND device_id = ? AND id <= ?")
            .bind(user)
            .bind(device)
            .bind(after)
            .execute(&state.db)
            .await?;
    }
    sqlx::query("UPDATE devices SET last_seen = ? WHERE user_id = ? AND device_id = ?")
        .bind(now_ms())
        .bind(user)
        .bind(device)
        .execute(&state.db)
        .await?;
    let rows: Vec<(i64, i64, String, String, i64)> = sqlx::query_as(
        "SELECT id, sender_user, sender_device, envelope, created_at FROM to_device
         WHERE user_id = ? AND device_id = ? AND id > ? ORDER BY id LIMIT ?",
    )
    .bind(user)
    .bind(device)
    .bind(after)
    .bind(limits::TO_DEVICE_BATCH as i64)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|(id, sender_user, sender_device, envelope, created_at)| {
                Some(ToDeviceMessage {
                    id,
                    sender_user,
                    sender_device,
                    envelope: serde_json::from_str(&envelope).ok()?,
                    created_at,
                })
            })
            .collect(),
    ))
}

fn conflict(what: &str) -> Error {
    Error(StatusCode::CONFLICT, format!("{what} a changé sur un autre appareil : réessayez."))
}

/// `GET /api/keys/backup`.
pub async fn get_backup(State(state): State<AppState>, Auth(user): Auth) -> Result<Json<KeyBackup>> {
    let row: Option<(String, String, i64, i64)> =
        sqlx::query_as("SELECT wrapped, backup, version, updated_at FROM key_backups WHERE user_id = ?")
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
    let (wrapped, backup, version, updated_at) = row.ok_or_else(not_found)?;
    let wrapped = serde_json::from_str(&wrapped).map_err(crate::error::internal)?;
    Ok(Json(KeyBackup { wrapped, backup, version, updated_at }))
}

/// `PUT /api/keys/backup`.
pub async fn put_backup(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<PutKeyBackup>,
) -> Result<Json<Versioned>> {
    let wrapped = input.wrapped.to_string();
    if !input.wrapped.is_object()
        || wrapped.len() > 4096
        || input.backup.is_empty()
        || input.backup.len() > limits::BACKUP_BYTES
        || !is_base64(&input.backup)
    {
        return Err(bad("Sauvegarde des clés invalide."));
    }
    if !state.allow(user.id.to_string(), "key-backup", 120, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let mut tx = state.db.begin().await?;
    let current: Option<(i64,)> = sqlx::query_as("SELECT version FROM key_backups WHERE user_id = ?")
        .bind(user.id)
        .fetch_optional(&mut *tx)
        .await?;
    let current = current.map_or(0, |c| c.0);
    if current != input.expected_version {
        return Err(conflict("La sauvegarde des clés"));
    }
    let version = current + 1;
    sqlx::query(
        "INSERT INTO key_backups (user_id, wrapped, backup, version, updated_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET wrapped = excluded.wrapped, backup = excluded.backup,
           version = excluded.version, updated_at = excluded.updated_at",
    )
    .bind(user.id)
    .bind(&wrapped)
    .bind(&input.backup)
    .bind(version)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(Versioned { version }))
}

/// `GET /api/keys/account-data`.
pub async fn get_account_data(State(state): State<AppState>, Auth(user): Auth) -> Result<Json<AccountData>> {
    let row: Option<(String, i64, i64)> =
        sqlx::query_as("SELECT data, version, updated_at FROM account_data WHERE user_id = ?")
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
    let (data, version, updated_at) = row.ok_or_else(not_found)?;
    Ok(Json(AccountData { data, version, updated_at }))
}

/// `PUT /api/keys/account-data`.
pub async fn put_account_data(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<PutAccountData>,
) -> Result<Json<Versioned>> {
    let mut refs = input.refs;
    refs.sort_unstable();
    refs.dedup();
    if input.data.is_empty()
        || input.data.len() > limits::ACCOUNT_DATA_BYTES
        || !is_base64(&input.data)
        || refs.len() > limits::ACCOUNT_REFS
    {
        return Err(bad("Données du compte invalides."));
    }
    if !state.allow(user.id.to_string(), "account-data", 240, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let mut tx = state.db.begin().await?;
    for blob in &refs {
        let found = sqlx::query("SELECT 1 FROM blobs WHERE id = ?").bind(blob).fetch_optional(&mut *tx).await?;
        if found.is_none() {
            return Err(bad("Fichier introuvable."));
        }
    }
    let current: Option<(i64,)> = sqlx::query_as("SELECT version FROM account_data WHERE user_id = ?")
        .bind(user.id)
        .fetch_optional(&mut *tx)
        .await?;
    let current = current.map_or(0, |c| c.0);
    if current != input.expected_version {
        return Err(conflict("La bibliothèque"));
    }
    let version = current + 1;
    sqlx::query(
        "INSERT INTO account_data (user_id, data, version, updated_at) VALUES (?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET data = excluded.data, version = excluded.version,
           updated_at = excluded.updated_at",
    )
    .bind(user.id)
    .bind(&input.data)
    .bind(version)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM blob_refs WHERE kind = 'account' AND ref_id = ?")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    for blob in &refs {
        sqlx::query("INSERT INTO blob_refs (blob_id, kind, ref_id) VALUES (?, 'account', ?)")
            .bind(blob)
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    state.send(&[user.id], &ServerEvent::Stickers);
    Ok(Json(Versioned { version }))
}

fn valid_code_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// `POST /api/keys/link`: registers a 5-minute QR / 6-word device-linking request.
pub async fn create_link(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(input): Json<NewDeviceLink>,
) -> Result<StatusCode> {
    if !valid_code_hash(&input.code_hash)
        || input.request.is_empty()
        || input.request.len() > limits::DEVICE_LINK_REQ_BYTES
        || !is_base64(&input.request)
    {
        return Err(bad("Demande d'association invalide."));
    }
    if !state.allow(user.id.to_string(), "link-create", 20, Duration::from_secs(3600)) {
        return Err(slow_down());
    }
    let now = now_ms();
    sqlx::query("DELETE FROM device_links WHERE expires_at <= ?")
        .bind(now)
        .execute(&state.db)
        .await?;
    // Keep at most 2 previous live requests per user.
    sqlx::query(
        "DELETE FROM device_links WHERE user_id = ?1 AND code_hash NOT IN (
            SELECT code_hash FROM device_links WHERE user_id = ?1 ORDER BY expires_at DESC LIMIT 2
         )",
    )
    .bind(user.id)
    .execute(&state.db)
    .await?;
    sqlx::query(
        "INSERT OR REPLACE INTO device_links (code_hash, user_id, request, answer, expires_at)
         VALUES (?, ?, ?, NULL, ?)",
    )
    .bind(&input.code_hash)
    .bind(user.id)
    .bind(&input.request)
    .bind(now + limits::DEVICE_LINK_TTL_MS)
    .execute(&state.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/keys/link/{code_hash}`.
pub async fn get_link(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(hash): Path<String>,
) -> Result<Json<DeviceLink>> {
    if !valid_code_hash(&hash) {
        return Err(not_found());
    }
    if !state.allow(user.id.to_string(), "link-get", 120, Duration::from_secs(600)) {
        return Err(slow_down());
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT request, answer FROM device_links WHERE code_hash = ? AND user_id = ? AND expires_at > ?",
    )
    .bind(&hash)
    .bind(user.id)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?;
    let Some((request, answer)) = row else {
        if !state.allow(user.id.to_string(), "link-miss", 5, Duration::from_secs(600)) {
            return Err(slow_down());
        }
        return Err(not_found());
    };
    Ok(Json(DeviceLink { request, answer }))
}

/// `PUT /api/keys/link/{code_hash}`: an existing device approves a pending link.
pub async fn approve_link(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(hash): Path<String>,
    Json(input): Json<ApproveDeviceLink>,
) -> Result<StatusCode> {
    let user = auth.user.id;
    let device = auth.require_device()?;
    if !valid_code_hash(&hash)
        || input.answer.is_empty()
        || input.answer.len() > limits::BACKUP_BYTES
        || !is_base64(&input.answer)
    {
        return Err(bad("Réponse d'association invalide."));
    }
    if !device_exists(&state, user, device).await? {
        return Err(bad("Cet appareil n'existe plus : reconnectez-vous."));
    }
    let updated = sqlx::query(
        "UPDATE device_links SET answer = ? WHERE code_hash = ? AND user_id = ? AND expires_at > ? AND answer IS NULL",
    )
    .bind(&input.answer)
    .bind(&hash)
    .bind(user)
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(not_found());
    }
    state.send(&[user], &ServerEvent::DeviceLink);
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/keys/link/{code_hash}`.
pub async fn delete_link(
    State(state): State<AppState>,
    Auth(user): Auth,
    Path(hash): Path<String>,
) -> Result<StatusCode> {
    sqlx::query("DELETE FROM device_links WHERE code_hash = ? AND user_id = ?")
        .bind(&hash)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
